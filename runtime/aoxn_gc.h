/*
 * aoxn_gc.h -- header-only conservative mark-sweep GC runtime for Aoxn.
 *
 * Inject into the *unchanged* C emitted by the Aoxn backend:
 *
 *     clang -O2 -include runtime/aoxn_gc.h generated.c -o program.exe
 *
 * The header needs no C standard headers and no external libraries: it uses
 * compiler builtins (__builtin_malloc / __builtin_realloc / __builtin_free /
 * __builtin_memcpy / __builtin_memmove / __builtin_memset) plus a few libc
 * symbols that the generated C already links against (malloc/realloc/free,
 * and _setjmp for the callee-saved registers).
 *
 * What it does
 * ------------
 *   - Redirects every allocation the generated C performs:
 *       __builtin_malloc / __builtin_realloc / __builtin_free
 *       malloc / realloc / free            (the stdlib extern declarations)
 *       calloc                             (provided for completeness)
 *     to the collector.  The macro block is at the END of this header so
 *     everything above it talks to the real libc allocation routines.
 *   - Every GC block has a 32-byte header immediately before a 16-byte
 *     aligned payload:
 *         [ raw ... pad ][ magic | size | meta index | flags ][ payload ... ]
 *     The returned pointer is the payload; libc only ever sees `raw`.  The
 *     raw allocation is over-allocated by up to 15 bytes so payload alignment
 *     does not depend on the libc malloc alignment.
 *   - Conservative mark-sweep over:
 *       * the current native stack (from a local in the collector up to the
 *         stack top recorded by the constructor below),
 *       * callee-saved registers captured with `_setjmp`,
 *       * the generated C's error slot (`static char* ax_err_msg = 0;` is
 *         macro-renamed to `ax_gc_err_msg`, which the collector scans),
 *       * an explicit root array (ax_gc_root_add / ax_gc_root_remove),
 *       * pinned blocks (ax_gc_pin / ax_gc_pin_ll; immortal roots).
 *   - Heap scan is iterative (a worklist, no recursion): every word of a
 *     marked payload is looked up in a sorted index of payload ranges, so an
 *     interior pointer keeps its block alive (an exact pointer is contained
 *     too).  Both the native stack/register buffers and payloads are scanned
 *     at BYTE stride: Aoxn's raw store_i64 is a memcpy at an arbitrary offset,
 *     so a pointer can sit at any byte offset.  Non-pointer words are rejected
 *     by a fast [smallest_payload, end_of_largest_payload) range check before
 *     any binary search.  The sorted index is ONLY for interior marking /
 *     interior queries; it is rebuilt at most once per collection
 *     (`ord_builds` counts actual rebuilds).
 *   - Exact-pointer lookup (ax_gc_free / ax_gc_realloc / is_managed / pin ...)
 *     uses a separate open-addressing hash table payload -> metadata slot + 1,
 *     maintained incrementally on malloc/realloc/free/sweep (deletes leave
 *     tombstones; rehash when live+tombstone load reaches ~70%; cleaned after
 *     a sweep).  ax_gc_find_exact() NEVER calls ax_gc_ord_build(): a realloc
 *     or free among tens of thousands of live blocks is a hash probe, not an
 *     O(n log n) heapsort.  Only if the hash table could not be grown (OOM)
 *     does exact lookup fall back to a linear metadata scan.
 *   - Collection is automatic at the top of ax_gc_malloc (calloc reaches it
 *     through ax_gc_malloc) when the payload bytes allocated since the last
 *     sweep reach the threshold.  ax_gc_realloc NEVER triggers a collection
 *     itself (a just-moved payload exists only in its frame; the next malloc
 *     or an explicit safe-point collect handles it) but growth is counted in
 *     bytes_since_gc.  After a sweep the threshold becomes
 *     max(2 * live_bytes, AX_GC_MIN_THRESHOLD) (1 MiB by default).
 *   - ax_gc_collect() runs a collection explicitly; ax_gc_disable()/enable()
 *     only switch the automatic trigger off/on -- an explicit collection still
 *     runs while "disabled" (useful for deterministic tests).
 *   - Pinned blocks are never swept and are scanned as roots (their children
 *     survive too).  Explicit ax_gc_free() of a pinned GC block still frees
 *     it, just like free() on a normal allocation.
 *   - Pointers that are not GC payload pointers are passed through to the
 *     real libc free/realloc, so external (libc-owned) pointers behave as
 *     before.  ax_gc_raw_malloc / ax_gc_raw_realloc / ax_gc_raw_free are the
 *     explicit escape hatch to the real libc allocator.
 *
 * Threading boundary (IMPORTANT)
 * ------------------------------
 * This is a safe *single* main thread conservative GC.  The stack scan and
 * root scan are not stop-the-world and cannot inspect another thread's stack
 * or registers.  Three mechanisms keep that boundary sound:
 *
 *   1. Sticky latch.  Creating a thread through the wrapped OS entry points
 *      (object-like macros rename generated `CreateThread` / `pthread_create`
 *      declarations and calls to ax_gc_CreateThread / ax_gc_pthread_create)
 *      sets ax_gc_threads_ever = 1 BEFORE the real API is called.  The latch
 *      never clears: automatic collection stays off for the rest of the run.
 *      ax_gc_threads_enter() and ax_gc_set_thread_count(n > 1) also set it.
 *   2. Owner-thread id.  The constructor records the thread id of the thread
 *      that ran it; ax_gc_collect() refuses to run (returns 0, bumps
 *      skipped_collections) unless the current thread is that owner.  A
 *      worker calling ax_gc_malloc therefore cannot scan main's stack base,
 *      and a worker's explicit collect is rejected.  Foreign/Rust threads are
 *      rejected by the same check.  If no thread id can be obtained the
 *      collector refuses to sweep (safe degradation).
 *   3. Cooperative count.  ax_gc_threads_enter()/leave() (or
 *      ax_gc_set_thread_count) track live workers for integrations that can
 *      bracket them; while the count is > 1 both automatic and explicit
 *      collection refuse to run.  There is no thread-start trampoline, so the
 *      CreateThread/pthread_create wrappers do NOT change the count; Aoxn
 *      code/integration must call enter/leave around a worker if it wants
 *      manual collections to be rejected while that worker is alive.
 *
 * Allocations from workers are still tracked (headers, metadata, stats)
 * exactly as usual; only marking/sweeping is skipped.  Every operation that
 * touches the allocator metadata (malloc/realloc/free, pin, roots,
 * introspection, stats, collect) is serialized by an internal atomic
 * spinlock (ax_gc_lock_word), so concurrent malloc/free from several workers
 * is safe without an external mutex -- the lock is NOT reentrant and must not
 * be taken from a signal handler.  It protects metadata only: it is not a
 * stop-the-world protocol and never makes it safe to collect while a worker
 * is live.  Once workers are joined/quiescent, the owner thread may call
 * ax_gc_collect() explicitly to reclaim the accumulated garbage (the count
 * must be 1).  Automatic collection never resumes, even after the count
 * returns to 1.  The count includes the main thread and is clamped to >= 1.
 * Fibers / user-level stack switching are not supported either.
 *
 * Other conservative-GC boundaries
 * --------------------------------
 *   - Only roots in scanned stacks, registers, the error slot, the explicit
 *     root array, and pinned blocks are seen.  Pointers kept only in raw
 *     libc memory (e.g. an OS callback structure) or in other static C
 *     variables are invisible: keep the block in an explicit root or pin it.
 *   - Scans are byte-stride, so unaligned pointer copies (raw store_i64 into a
 *     byte buffer) are found too.  Stack/register slots remain naturally
 *     aligned; byte stride only adds conservative candidates.
 *   - Conservative marking may retain a dead block if a stale pointer-sized
 *     value remains in a scanned stack slot; it never frees a reachable one.
 *     That is the usual conservative-GC tradeoff (a false positive is safe).
 *   - Double-freeing a GC block, freeing an interior pointer, or reallocating
 *     an interior pointer is undefined, exactly as with libc.  ax_gc_free()
 *     only recognises the *exact* payload pointer of a live GC block;
 *     anything else is passed to libc free().
 *   - The GC does not move live blocks; there is no compaction.
 *   - `_setjmp` is assumed to exist and to use a jmp buffer of at most 512
 *     bytes (MSVC x64: 256; glibc x86_64: 200; Darwin arm64: 200-ish).  The
 *     buffer here is 512 bytes, 16-byte aligned.  Compile with
 *     -DAX_GC_NO_SETJMP=1 to skip the register capture if a target has no
 *     usable `_setjmp` (roots held only in callee-saved registers may then be
 *     missed -- not recommended).
 *   - The stack top is obtained in a constructor from the OS (Windows x64:
 *     TEB NT_TIB.StackBase; Linux: __libc_stack_end / pthread_getattr_np;
 *     macOS: pthread_get_stackaddr_np).  If no reliable top can be obtained
 *     the collector refuses to sweep (returns 0) rather than risk missing a
 *     root.  The same applies if the owner thread id cannot be obtained.
 *     AX_GC_NO_SETJMP / exotic platforms may therefore degrade to "allocates
 *     but never collects".
 *   - ax_gc_free() consults the metadata table only (exact payload address);
 *     it never dereferences p-32 or resolves an interior pointer, so an
 *     arbitrary foreign pointer just goes to libc free().  A stale pointer to
 *     a block already reclaimed by a sweep is a use-after-free/double-free,
 *     exactly as with libc; there are no tombstones.
 *   - No C headers and no Aoxn compiler changes are required.  Compilation
 *     is C (not C++): the generated `static char* ax_err_msg = 0;` after the
 *     macro rename is a tentative-definition merge with the header's
 *     `static char* ax_gc_err_msg;`.
 *
 * Statistics / tuning
 * -------------------
 *   ax_gc_stats() returns an ax_gc_stats_t snapshot; individual getters are
 *   also provided (long long Aoxn-safe getters are named ax_gc_live_bytes,
 *   ax_gc_allocated_bytes, ax_gc_freed_bytes, ax_gc_collection_count,
 *   ax_gc_allocation_count, ax_gc_peak_live_bytes, ax_gc_threshold_bytes,
 *   ax_gc_live_blocks, ...; ax_gc_collect() and ax_gc_collect_ll() both
 *   return long long).  `allocations` counts successful GC allocations (malloc,
 *   calloc, and realloc calls that produce a GC block); `reallocations` is
 *   the subset that reallocated an existing GC block; `allocated_bytes` is
 *   the cumulative payload bytes requested (for realloc, the new size), so
 *   allocated_bytes - freed_bytes != live_bytes when reallocations happened.
 *   `explicit_frees` counts ax_gc_free() calls that hit a GC block;
 *   `swept_blocks` counts blocks reclaimed by a sweep.  `freed_bytes` sums
 *   payload bytes of both.  `metadata_used` is the metadata table's high
 *   water mark; dead slots go on a free list and are reused, so repeated
 *   allocate/free cycles do not grow the metadata table.  `hash_used`,
 *   `hash_capacity`, `hash_tombstones`, `hash_ok` and `ord_builds` expose the
 *   exact-lookup hash table and sorted-index rebuild counter (the latter is
 *   the regression check that realloc/free does not trigger O(n log n) work).
 *
 *   AX_GC_MIN_THRESHOLD     initial floor for the auto-GC threshold (1 MiB)
 *   AX_GC_MAX_ALLOC_BYTES   largest payload accepted (2^48 by default)
 *   AX_GC_MAX_ROOTS         size of the explicit root array (64)
 *   AX_GC_META_INITIAL_CAP  initial metadata slots (256)
 *   AX_GC_NO_SETJMP         define to 1 to disable _setjmp register capture
 */

#ifndef AOXN_GC_H
#define AOXN_GC_H

/* ------------------------------------------------------------------------- */
/* Tunables                                                                  */
/* ------------------------------------------------------------------------- */

#ifndef AX_GC_MIN_THRESHOLD
#define AX_GC_MIN_THRESHOLD (1024ULL * 1024ULL)
#endif
#ifndef AX_GC_MAX_ALLOC_BYTES
#define AX_GC_MAX_ALLOC_BYTES (1ULL << 48)
#endif
#ifndef AX_GC_MAX_ROOTS
#define AX_GC_MAX_ROOTS 64
#endif
#ifndef AX_GC_META_INITIAL_CAP
#define AX_GC_META_INITIAL_CAP 256
#endif
#ifndef AX_GC_NO_SETJMP
#define AX_GC_NO_SETJMP 0
#endif
#if AX_GC_NO_SETJMP
#define AX_GC_HAVE_SETJMP 0
#else
#define AX_GC_HAVE_SETJMP 1
#endif

#if AX_GC_MAX_ROOTS < 1
#error "AX_GC_MAX_ROOTS must be at least 1"
#endif
#if AX_GC_META_INITIAL_CAP < 1
#error "AX_GC_META_INITIAL_CAP must be at least 1"
#endif

/* ------------------------------------------------------------------------- */
/* Types and state                                                           */
/* ------------------------------------------------------------------------- */

typedef unsigned long long ax_gc_u64;

#define AX_GC_MAGIC ((ax_gc_u64)0x414F584E47434B21ULL) /* "AOXNGCK!" */
#define AX_GC_FLAG_LIVE   ((ax_gc_u64)1)
#define AX_GC_FLAG_PINNED ((ax_gc_u64)2)
#define AX_GC_FLAG_MARKED ((ax_gc_u64)4)

/* 32 bytes, immediately before the payload.  `meta` is metadata index + 1. */
typedef struct ax_gc_hdr {
    ax_gc_u64 magic;
    ax_gc_u64 size;   /* payload bytes requested by the program */
    ax_gc_u64 meta;   /* metadata slot index + 1 (0 = not a GC header) */
    ax_gc_u64 flags;  /* reserved; metadata is authoritative for pin/mark */
} ax_gc_hdr;

/* Metadata table entry.  Dead entries are linked by next_free (index + 1). */
typedef struct ax_gc_meta {
    void* payload;
    void* raw;          /* exact pointer returned by the real libc */
    ax_gc_u64 size;     /* payload bytes */
    ax_gc_u64 next_free;
    ax_gc_u64 flags;
} ax_gc_meta;

typedef struct ax_gc_stats_s {
    ax_gc_u64 allocations;       /* successful malloc/calloc/realloc calls */
    ax_gc_u64 reallocations;     /* subset reallocating an existing GC block */
    ax_gc_u64 explicit_frees;    /* ax_gc_free() calls that freed a GC block */
    ax_gc_u64 swept_blocks;      /* blocks reclaimed by sweeps */
    ax_gc_u64 collections;       /* completed sweeps */
    ax_gc_u64 skipped_collections; /* collect attempts skipped (threads/OOM) */
    ax_gc_u64 live_blocks;
    ax_gc_u64 live_bytes;
    ax_gc_u64 allocated_bytes;   /* cumulative requested payload bytes */
    ax_gc_u64 freed_bytes;       /* payload bytes freed (explicit + sweep) */
    ax_gc_u64 peak_live_bytes;
    ax_gc_u64 pinned_blocks;
    ax_gc_u64 threshold;
    ax_gc_u64 bytes_since_gc;
    ax_gc_u64 metadata_used;     /* metadata table high-water mark */
    ax_gc_u64 metadata_capacity;
    ax_gc_u64 hash_used;         /* live entries in the exact-lookup hash table */
    ax_gc_u64 hash_capacity;     /* hash buckets (power of two) */
    ax_gc_u64 hash_tombstones;   /* deleted buckets awaiting rehash */
    ax_gc_u64 hash_ok;           /* 1 iff hash exactly represents all live blocks */
    ax_gc_u64 ord_builds;        /* actual sorted-index (O(n log n)) rebuilds */
    ax_gc_u64 thread_count;
    ax_gc_u64 threads_latched;   /* 1 once any thread was created/entered */
} ax_gc_stats_t;

/* Runtime state.  Everything is file-local to the one generated C TU. */
static ax_gc_meta* ax_gc_meta_tab;
static ax_gc_u64 ax_gc_meta_cap;
static ax_gc_u64 ax_gc_meta_used;
static ax_gc_u64 ax_gc_free_head;    /* index + 1, 0 = empty */

/*
 * Exact-pointer lookup: open-addressing hash table (payload address -> metadata
 * index + 1), maintained incrementally on malloc/realloc/free/sweep.  Deletes
 * leave tombstones; the table is rehashed when the (live + tombstone) load
 * reaches ~70%, and cleaned up after a sweep.  ax_gc_find_exact() NEVER builds
 * the sorted index.  The sorted index below is only for interior-pointer
 * marking/querying and is rebuilt at most once per collection.
 *
 * Values: 0 = empty, AX_GC_HT_TOMB = deleted, otherwise metadata slot + 1.
 * ax_gc_ht_ok == 0 means the table is incomplete (OOM while growing): exact
 * lookup then falls back to a linear metadata scan and a later insert/sweep
 * attempts a full rebuild.  All access is under ax_gc_lock_word.
 */
#define AX_GC_HT_TOMB (~(ax_gc_u64)0)
static ax_gc_u64* ax_gc_ht;
static ax_gc_u64 ax_gc_ht_cap;        /* power of two, 0 = no table yet */
static ax_gc_u64 ax_gc_ht_used;       /* live entries in the table */
static ax_gc_u64 ax_gc_ht_tombs;      /* tombstone buckets */
static int ax_gc_ht_ok = 1;

static ax_gc_u64* ax_gc_ord;         /* sorted metadata indices (live only) */
static ax_gc_u64 ax_gc_ord_cap;
static ax_gc_u64 ax_gc_ord_n;
static int ax_gc_ord_dirty = 1;
static ax_gc_u64 ax_gc_addr_lo;      /* smallest live payload address */
static ax_gc_u64 ax_gc_addr_hi;      /* one past the largest live payload end */

static ax_gc_u64* ax_gc_work;        /* mark worklist: metadata indices */
static ax_gc_u64 ax_gc_work_cap;
static ax_gc_u64 ax_gc_work_n;
static int ax_gc_work_abort;

static ax_gc_u64 ax_gc_stack_base;
static int ax_gc_stack_base_ok;
static int ax_gc_enabled = 1;
static int ax_gc_collecting;
static ax_gc_u64 ax_gc_threads = 1;
static ax_gc_u64 ax_gc_threads_ever;  /* sticky: an OS thread exists/existed */
static ax_gc_u64 ax_gc_owner_thread;  /* thread that ran the constructor */
static int ax_gc_owner_known;
static ax_gc_u64 ax_gc_min_threshold = AX_GC_MIN_THRESHOLD;
static ax_gc_u64 ax_gc_threshold = AX_GC_MIN_THRESHOLD;
static ax_gc_u64 ax_gc_since_gc;
static void* ax_gc_roots[AX_GC_MAX_ROOTS];

static ax_gc_u64 ax_gc_stat_allocations;
static ax_gc_u64 ax_gc_stat_reallocations;
static ax_gc_u64 ax_gc_stat_explicit_frees;
static ax_gc_u64 ax_gc_stat_swept_blocks;
static ax_gc_u64 ax_gc_stat_collections;
static ax_gc_u64 ax_gc_stat_skipped;
static ax_gc_u64 ax_gc_stat_live_blocks;
static ax_gc_u64 ax_gc_stat_live_bytes;
static ax_gc_u64 ax_gc_stat_allocated_bytes;
static ax_gc_u64 ax_gc_stat_freed_bytes;
static ax_gc_u64 ax_gc_stat_peak_live_bytes;
static ax_gc_u64 ax_gc_stat_pinned_blocks;
static ax_gc_u64 ax_gc_stat_ord_builds;

/*
 * The generated C's error slot.  `#define ax_err_msg ax_gc_err_msg` below
 * turns the emitted `static char* ax_err_msg = 0;` into a second (tentative +
 * initialised) declaration of this variable, so an error message allocated by
 * the runtime is a scanned global root.
 */
static char* ax_gc_err_msg;

/* ------------------------------------------------------------------------- */
/* Small helpers                                                             */
/* ------------------------------------------------------------------------- */

static ax_gc_u64 ax_gc_addr(const volatile void* p) {
    return (ax_gc_u64)(unsigned long long)p;
}

static void* ax_gc_from_addr(ax_gc_u64 v) {
    return (void*)(unsigned long long)v;
}

static ax_gc_u64 ax_gc_align16(ax_gc_u64 v) {
    return (v + 15ULL) & ~(ax_gc_u64)15ULL;
}

/*
 * Allocator metadata lock: a tiny atomic spinlock around every operation that
 * touches the metadata table, free list, sorted index, worklist, counters or
 * root array.  It is needed because Aoxn OS threads may still malloc/free
 * while automatic collection is latched off.  The critical sections only do
 * bookkeeping plus one libc malloc/free/realloc; explicit collection happens
 * under the lock as well (so a worker's malloc/free waits for a safe-point
 * collect on the owner thread).  This is NOT a stop-the-world protocol: it
 * only protects the allocator metadata, not the program's heap objects.
 */
static volatile int ax_gc_lock_word;

static void ax_gc_lock_acquire(void) {
    while (__atomic_exchange_n(&ax_gc_lock_word, 1, __ATOMIC_ACQUIRE) != 0) {
#if defined(__x86_64__) || defined(_M_X64) || defined(__i386__) || defined(_M_IX86)
        __builtin_ia32_pause();
#endif
    }
}

static void ax_gc_lock_release(void) {
    __atomic_store_n(&ax_gc_lock_word, 0, __ATOMIC_RELEASE);
}

/* ------------------------------------------------------------------------- */
/* OS stack top (called from the constructor and lazily if needed)           */
/* ------------------------------------------------------------------------- */

#if defined(__linux__)
/*
 * glibc exports __libc_stack_end (the initial stack pointer, near the top of
 * the main thread's stack).  It is a weak reference so musl / old glibc
 * without it do not fail to link; we then fall back to pthread_getattr_np,
 * also weak (on pre-2.34 glibc it lives in libpthread, which a single-threaded
 * Aoxn program may not link -- then the collector safely declines to sweep).
 */
extern void* __libc_stack_end __attribute__((weak));
extern unsigned long pthread_self(void) __attribute__((weak));
extern int pthread_getattr_np(unsigned long, void*) __attribute__((weak));
extern int pthread_attr_getstack(const void*, void**, unsigned long*) __attribute__((weak));
extern int pthread_attr_destroy(void*) __attribute__((weak));
#endif

#if defined(__APPLE__)
extern void* pthread_self(void) __attribute__((weak));
extern void* pthread_get_stackaddr_np(void*) __attribute__((weak));
#endif

#if defined(_WIN32) && (defined(_M_ARM64) || defined(__aarch64__))
extern void GetCurrentThreadStackLimits(unsigned long long*, unsigned long long*);
#endif

/*
 * Real OS thread entry points, declared BEFORE the macro redirection block.
 * The wrappers below set the sticky auto-GC latch before creating a thread;
 * object-like macros at the end rename the generated `CreateThread` /
 * `pthread_create` extern declarations and calls to those wrappers.
 * CreateThread's 2nd parameter is a 64-bit SIZE_T on x64; DWORD flags/tid are
 * 32-bit; pthread_create takes a pointer to pthread_t storage first.
 */
#if defined(_WIN32)
extern void* CreateThread(void* sa, unsigned long long stack_size, void* start, void* param, unsigned long flags, unsigned long* tid);
extern unsigned long GetCurrentThreadId(void);
#else
extern int pthread_create(void* tid_out, const void* attr, void* start, void* arg) __attribute__((weak));
#endif

/* Current thread identity: nonzero on every supported target when available. */
static ax_gc_u64 ax_gc_current_thread_id(void) {
#if defined(_WIN32)
    return (ax_gc_u64)(unsigned long long)GetCurrentThreadId();
#elif defined(__APPLE__)
    if (!pthread_self) return 0;
    return ax_gc_addr(pthread_self());
#elif defined(__linux__) && !defined(AX_GC_NO_PTHREAD)
    if (!pthread_self) return 0;
    return (ax_gc_u64)(unsigned long long)pthread_self();
#else
    return 0;
#endif
}

/*
 * Return a high address that is known to be inside (or at the exclusive top
 * of) the current thread's stack, or 0 if this platform has no reliable way
 * to obtain it.  For the main thread this is the true stack top, not just an
 * address in an arbitrary constructor frame (the latter can be below main's
 * locals at -O0, as measured on Windows x64).
 */
static ax_gc_u64 ax_gc_os_stack_base(void) {
#if defined(_WIN32)
#  if defined(_M_X64) || defined(__x86_64__)
    /* TEB->NT_TIB.StackBase at gs:[0x08] (no kernel32 import needed). */
    ax_gc_u64 base = 0;
    __asm__ volatile("movq %%gs:0x08, %0" : "=r"(base));
    return base;
#  elif defined(_M_ARM64) || defined(__aarch64__)
    ax_gc_u64 lo = 0;
    ax_gc_u64 hi = 0;
    GetCurrentThreadStackLimits(&lo, &hi);
    return hi;
#  else
    return 0;
#  endif
#elif defined(__APPLE__)
    void* top;
    if (!pthread_self || !pthread_get_stackaddr_np) return 0;
    top = pthread_get_stackaddr_np(pthread_self());
    return ax_gc_addr(top);
#elif defined(__linux__) && !defined(AX_GC_NO_PTHREAD)
    {
        void* end = __libc_stack_end;
        if (end != (void*)0) return ax_gc_addr(end);
    }
    if (pthread_self && pthread_getattr_np && pthread_attr_getstack) {
        unsigned long long attr[32] __attribute__((aligned(16)));
        void* low = (void*)0;
        unsigned long size = 0;
        unsigned long tid;
        __builtin_memset(attr, 0, sizeof(attr));
        tid = pthread_self();
        if (pthread_getattr_np((unsigned long)tid, (void*)attr) == 0) {
            if (pthread_attr_getstack((const void*)attr, &low, &size) == 0 && low != (void*)0 && size != 0) {
                if (pthread_attr_destroy) (void)pthread_attr_destroy((void*)attr);
                return ax_gc_addr(low) + (ax_gc_u64)size;
            }
            if (pthread_attr_destroy) (void)pthread_attr_destroy((void*)attr);
        }
    }
    return 0;
#else
    return 0;
#endif
}

/*
 * Constructor: record the stack top before main runs.  `used` keeps the
 * function at -O0..-O3 (clang's COFF .CRT$XCU / ELF .init_array / Mach-O
 * initializer); verified in runtime/gc_selftest.c by checking
 * ax_gc_stack_base_reliable() and comparing against a main() local.
 *
 * If the OS top is unavailable we remember the constructor's own anchor only
 * as a last resort and mark the base unreliable; the collector then refuses
 * to sweep (see ax_gc_mark_stack) rather than risk missing a root.
 */
__attribute__((used, constructor)) static void ax_gc_init_runtime(void) {
    volatile ax_gc_u64 anchor = 0;
    ax_gc_u64 local = ax_gc_addr((const volatile void*)&anchor);
    ax_gc_u64 top = ax_gc_os_stack_base();
    ax_gc_u64 owner = ax_gc_current_thread_id();
    ax_gc_owner_thread = owner;
    ax_gc_owner_known = (owner != 0) ? 1 : 0;
    if (top > local) {
        ax_gc_stack_base = top;
        ax_gc_stack_base_ok = 1;
    } else {
        ax_gc_stack_base = local;
        ax_gc_stack_base_ok = 0;
    }
    if (ax_gc_min_threshold == 0) ax_gc_min_threshold = 1;
    if (ax_gc_threshold < ax_gc_min_threshold) ax_gc_threshold = ax_gc_min_threshold;
}

/* ------------------------------------------------------------------------- */
/* Metadata table: grow by doubling, dead slots recycled through a free list */
/* ------------------------------------------------------------------------- */

static ax_gc_u64 ax_gc_next_cap(ax_gc_u64 cur, ax_gc_u64 need, ax_gc_u64 initial) {
    ax_gc_u64 c = cur ? cur : initial;
    while (c < need) {
        if (c > ((ax_gc_u64)1 << 40)) return 0;
        c *= 2;
    }
    return c;
}

/* Returns metadata index + 1, or 0 on allocation failure. */
static ax_gc_u64 ax_gc_meta_alloc_slot(void) {
    ax_gc_u64 slot;
    if (ax_gc_free_head != 0) {
        slot = ax_gc_free_head - 1;
        ax_gc_free_head = ax_gc_meta_tab[slot].next_free;
        return slot + 1;
    }
    if (ax_gc_meta_used >= ax_gc_meta_cap) {
        ax_gc_u64 newcap = ax_gc_next_cap(ax_gc_meta_cap, ax_gc_meta_used + 1, (ax_gc_u64)AX_GC_META_INITIAL_CAP);
        void* nt;
        if (newcap == 0 || newcap > ((ax_gc_u64)1 << 40)) return 0;
        nt = __builtin_realloc((void*)ax_gc_meta_tab, (unsigned long long)(newcap * (ax_gc_u64)sizeof(ax_gc_meta)));
        if (nt == (void*)0) return 0;
        ax_gc_meta_tab = (ax_gc_meta*)nt;
        ax_gc_meta_cap = newcap;
    }
    slot = ax_gc_meta_used++;
    return slot + 1;
}

/* Push a dead metadata slot onto the free list (index + 1 links). */
static void ax_gc_meta_release_slot(ax_gc_u64 slot) {
    ax_gc_meta* e = &ax_gc_meta_tab[slot];
    e->payload = (void*)0;
    e->raw = (void*)0;
    e->size = 0;
    e->flags = 0;
    e->next_free = ax_gc_free_head;
    ax_gc_free_head = slot + 1;
    ax_gc_ord_dirty = 1;
}

/* ------------------------------------------------------------------------- */
/* Sorted live-block index: interior pointer marking/querying only           */
/* (ax_gc_find_exact never uses it; see the hash table below)                */
/* ------------------------------------------------------------------------- */

static int ax_gc_idx_less(ax_gc_u64 a, ax_gc_u64 b) {
    ax_gc_u64 pa = ax_gc_addr(ax_gc_meta_tab[a].payload);
    ax_gc_u64 pb = ax_gc_addr(ax_gc_meta_tab[b].payload);
    if (pa != pb) return pa < pb;
    return a < b;
}

static void ax_gc_sift_down(ax_gc_u64* a, ax_gc_u64 root, ax_gc_u64 n) {
    for (;;) {
        ax_gc_u64 left = root * 2 + 1;
        ax_gc_u64 best = root;
        ax_gc_u64 t;
        if (left < n && ax_gc_idx_less(a[best], a[left])) best = left;
        if (left + 1 < n && ax_gc_idx_less(a[best], a[left + 1])) best = left + 1;
        if (best == root) break;
        t = a[root];
        a[root] = a[best];
        a[best] = t;
        root = best;
    }
}

/* Iterative heapsort; deterministic, O(n log n), no recursion. */
static void ax_gc_ord_sort(ax_gc_u64* a, ax_gc_u64 n) {
    ax_gc_u64 start;
    ax_gc_u64 end;
    if (n < 2) return;
    for (start = n / 2; start-- > 0;) ax_gc_sift_down(a, start, n);
    for (end = n; end-- > 1;) {
        ax_gc_u64 t = a[0];
        a[0] = a[end];
        a[end] = t;
        ax_gc_sift_down(a, 0, end);
    }
}

/*
 * Rebuild the sorted array of live metadata indices (sorted by payload
 * address) if dirty.  Returns 1 on success, 0 if the scratch array cannot be
 * allocated -- callers must then not scan/mark (the collector aborts safely).
 * Exact lookups do not use or call this function (they use the hash table).
 */
static __attribute__((noinline)) int ax_gc_ord_build(void) {
    ax_gc_u64 i;
    ax_gc_u64 n = 0;
    ax_gc_u64 k = 0;
    if (!ax_gc_ord_dirty) return 1;
    ax_gc_stat_ord_builds++;
    for (i = 0; i < ax_gc_meta_used; i++) {
        if (ax_gc_meta_tab[i].flags & AX_GC_FLAG_LIVE) n++;
    }
    if (n > ax_gc_ord_cap) {
        ax_gc_u64 newcap = ax_gc_next_cap(ax_gc_ord_cap, n, 64);
        void* np;
        if (newcap == 0 || newcap > ((ax_gc_u64)1 << 40)) return 0;
        np = __builtin_realloc((void*)ax_gc_ord, (unsigned long long)(newcap * (ax_gc_u64)sizeof(ax_gc_u64)));
        if (np == (void*)0) return 0;
        ax_gc_ord = (ax_gc_u64*)np;
        ax_gc_ord_cap = newcap;
    }
    ax_gc_addr_lo = ~(ax_gc_u64)0;
    ax_gc_addr_hi = 0;
    for (i = 0; i < ax_gc_meta_used; i++) {
        ax_gc_meta* e = &ax_gc_meta_tab[i];
        if (e->flags & AX_GC_FLAG_LIVE) {
            ax_gc_u64 base = ax_gc_addr(e->payload);
            ax_gc_u64 end = base + e->size;
            ax_gc_ord[k++] = i;
            if (base < ax_gc_addr_lo) ax_gc_addr_lo = base;
            if (end > ax_gc_addr_hi) ax_gc_addr_hi = end;
        }
    }
    ax_gc_ord_n = k;
    ax_gc_ord_sort(ax_gc_ord, k);
    ax_gc_ord_dirty = 0;
    return 1;
}

/* ------------------------------------------------------------------------- */
/* Exact-pointer lookup: open-addressing hash table payload -> slot + 1      */
/*                                                                           */
/* Maintained incrementally on malloc (insert), realloc (delete old key +    */
/* insert new key when the payload moves), ax_gc_free (delete) and sweep     */
/* (delete).  Deletes leave a tombstone; insert reuses the first tombstone;  */
/* the table is rebuilt when (used + tombstones + 1) reaches ~70% load and   */
/* is cleaned/rebuilt after a sweep.  O(1) amortized, so a realloc/free of   */
/* one block among tens of thousands costs a hash probe, not a full sort.    */
/* All operations run under ax_gc_lock_word (their callers hold the lock).   */
/* ------------------------------------------------------------------------- */

static ax_gc_u64 ax_gc_ht_hash(ax_gc_u64 addr, ax_gc_u64 cap) {
    /* Payloads are 16-byte aligned; mix the address before masking. */
    ax_gc_u64 h = (addr >> 4) * 0x9E3779B97F4A7C15ULL;
    h ^= h >> 32;
    return h & (cap - 1);
}

/*
 * Rebuild the whole hash table from the metadata table (drops tombstones).
 * Sizes for `need` live entries at <= 70% load.  On allocation failure sets
 * ax_gc_ht_ok = 0 (exact lookups then use the linear fallback) and keeps the
 * old table for a later rebuild.
 */
static int ax_gc_ht_rebuild(ax_gc_u64 need) {
    ax_gc_u64 newcap;
    ax_gc_u64* nt;
    ax_gc_u64 i;
    ax_gc_u64 count = 0;
    if (need < 1) need = 1;
    newcap = ax_gc_ht_cap ? ax_gc_ht_cap : 256;
    while (newcap * 7 < need * 10) {
        if (newcap > ((ax_gc_u64)1 << 36)) {
            ax_gc_ht_ok = 0;
            return 0;
        }
        newcap *= 2;
    }
    nt = (ax_gc_u64*)__builtin_malloc((unsigned long long)(newcap * (ax_gc_u64)sizeof(ax_gc_u64)));
    if (nt == (void*)0) {
        ax_gc_ht_ok = 0;
        return 0;
    }
    __builtin_memset(nt, 0, (unsigned long long)(newcap * (ax_gc_u64)sizeof(ax_gc_u64)));
    for (i = 0; i < ax_gc_meta_used; i++) {
        ax_gc_meta* e = &ax_gc_meta_tab[i];
        ax_gc_u64 addr;
        ax_gc_u64 pos;
        if (!(e->flags & AX_GC_FLAG_LIVE)) continue;
        addr = ax_gc_addr(e->payload);
        pos = ax_gc_ht_hash(addr, newcap);
        while (nt[pos] != 0) pos = (pos + 1) & (newcap - 1);
        nt[pos] = i + 1;
        count++;
    }
    if (ax_gc_ht != (ax_gc_u64*)0) __builtin_free(ax_gc_ht);
    ax_gc_ht = nt;
    ax_gc_ht_cap = newcap;
    ax_gc_ht_used = count;
    ax_gc_ht_tombs = 0;
    ax_gc_ht_ok = 1;
    return 1;
}

/* Return metadata index + 1 for an exact live payload address, else 0. */
static ax_gc_u64 ax_gc_ht_lookup(ax_gc_u64 addr) {
    ax_gc_u64 mask;
    ax_gc_u64 pos;
    ax_gc_u64 step;
    if (!ax_gc_ht_ok || ax_gc_ht_cap == 0) return 0;
    mask = ax_gc_ht_cap - 1;
    pos = ax_gc_ht_hash(addr, ax_gc_ht_cap);
    for (step = 0; step < ax_gc_ht_cap; step++) {
        ax_gc_u64 v = ax_gc_ht[pos];
        if (v == 0) return 0;
        if (v != AX_GC_HT_TOMB) {
            ax_gc_u64 slot = v - 1;
            if (slot < ax_gc_meta_used && (ax_gc_meta_tab[slot].flags & AX_GC_FLAG_LIVE) &&
                ax_gc_addr(ax_gc_meta_tab[slot].payload) == addr) {
                return v;
            }
        }
        pos = (pos + 1) & mask;
    }
    return 0;
}

/* Insert the already-LIVE metadata slot into the hash table.  Returns 1 ok. */
static int ax_gc_ht_insert(ax_gc_u64 slot) {
    ax_gc_u64 addr = ax_gc_addr(ax_gc_meta_tab[slot].payload);
    int attempt;
    for (attempt = 0; attempt < 2; attempt++) {
        ax_gc_u64 mask;
        ax_gc_u64 pos;
        ax_gc_u64 step;
        ax_gc_u64 first_tomb;
        if (ax_gc_ht_cap == 0 || !ax_gc_ht_ok ||
            (ax_gc_ht_used + ax_gc_ht_tombs + 1) * 10 >= ax_gc_ht_cap * 7) {
            ax_gc_u64 need = ax_gc_stat_live_blocks > 0 ? ax_gc_stat_live_blocks : 1;
            if (!ax_gc_ht_rebuild(need)) return 0;
        }
        if (ax_gc_ht_cap == 0) return 0;
        mask = ax_gc_ht_cap - 1;
        pos = ax_gc_ht_hash(addr, ax_gc_ht_cap);
        first_tomb = AX_GC_HT_TOMB;
        for (step = 0; step < ax_gc_ht_cap; step++) {
            ax_gc_u64 v = ax_gc_ht[pos];
            if (v == 0) {
                ax_gc_u64 at = (first_tomb != AX_GC_HT_TOMB) ? first_tomb : pos;
                if (first_tomb != AX_GC_HT_TOMB) ax_gc_ht_tombs--;
                ax_gc_ht[at] = slot + 1;
                ax_gc_ht_used++;
                return 1;
            }
            if (v == AX_GC_HT_TOMB) {
                if (first_tomb == AX_GC_HT_TOMB) first_tomb = pos;
            } else if (v == slot + 1) {
                return 1; /* already present after a defensive rebuild */
            }
            pos = (pos + 1) & mask;
        }
        /* No empty bucket (should not happen at <=70% load): force rebuild. */
        ax_gc_ht_ok = 0;
    }
    ax_gc_ht_ok = 0;
    return 0;
}

/*
 * Remove an exact live payload address.  Marks the bucket as a tombstone.
 * If the table was separated from the metadata (should not happen) it marks
 * the table untrusted so subsequent exact lookups use the linear fallback and
 * the next insert/sweep rebuilds it.
 */
static int ax_gc_ht_delete(ax_gc_u64 addr) {
    ax_gc_u64 mask;
    ax_gc_u64 pos;
    ax_gc_u64 step;
    if (!ax_gc_ht_ok || ax_gc_ht_cap == 0) return 0;
    mask = ax_gc_ht_cap - 1;
    pos = ax_gc_ht_hash(addr, ax_gc_ht_cap);
    for (step = 0; step < ax_gc_ht_cap; step++) {
        ax_gc_u64 v = ax_gc_ht[pos];
        if (v == 0) {
            ax_gc_ht_ok = 0;
            return 0;
        }
        if (v != AX_GC_HT_TOMB) {
            ax_gc_u64 slot = v - 1;
            if (slot < ax_gc_meta_used && (ax_gc_meta_tab[slot].flags & AX_GC_FLAG_LIVE) &&
                ax_gc_addr(ax_gc_meta_tab[slot].payload) == addr) {
                ax_gc_ht[pos] = AX_GC_HT_TOMB;
                if (ax_gc_ht_used > 0) ax_gc_ht_used--;
                ax_gc_ht_tombs++;
                return 1;
            }
        }
        pos = (pos + 1) & mask;
    }
    ax_gc_ht_ok = 0;
    return 0;
}

/* After a sweep: drop tombstones / rebuild, or free the table when empty. */
static void ax_gc_ht_after_sweep(void) {
    if (ax_gc_stat_live_blocks == 0) {
        if (ax_gc_ht != (ax_gc_u64*)0) __builtin_free(ax_gc_ht);
        ax_gc_ht = (ax_gc_u64*)0;
        ax_gc_ht_cap = 0;
        ax_gc_ht_used = 0;
        ax_gc_ht_tombs = 0;
        ax_gc_ht_ok = 1;
        return;
    }
    if (!ax_gc_ht_ok || ax_gc_ht_cap == 0 ||
        ax_gc_ht_tombs * 4 >= ax_gc_ht_cap ||
        (ax_gc_ht_used + ax_gc_ht_tombs) * 10 >= ax_gc_ht_cap * 7) {
        (void)ax_gc_ht_rebuild(ax_gc_stat_live_blocks);
    }
}

/*
 * Exact payload pointer -> metadata index + 1, or 0.
 *
 * O(1) amortized through the incremental hash table.  This function NEVER
 * calls ax_gc_ord_build(): an O(n log n) sorted-index rebuild on every
 * realloc/free is exactly the quadratic regression the hash table prevents.
 * Only if the hash table could not be grown (OOM -> ax_gc_ht_ok == 0) do we
 * fall back to a linear scan of the metadata table.
 */
static ax_gc_u64 ax_gc_find_exact(const void* p) {
    ax_gc_u64 addr = ax_gc_addr(p);
    ax_gc_u64 i;
    if (addr == 0) return 0;
    if (ax_gc_ht_ok) {
        if (ax_gc_ht_cap != 0) return ax_gc_ht_lookup(addr);
        if (ax_gc_stat_live_blocks == 0) return 0;
        /* cap == 0 with live blocks should not happen; fall through. */
    }
    for (i = 0; i < ax_gc_meta_used; i++) {
        if ((ax_gc_meta_tab[i].flags & AX_GC_FLAG_LIVE) && ax_gc_addr(ax_gc_meta_tab[i].payload) == addr) {
            return i + 1;
        }
    }
    return 0;
}

/* Any address inside a live payload -> metadata index + 1, or 0. */
static ax_gc_u64 ax_gc_find_interior(ax_gc_u64 addr) {
    ax_gc_u64 lo;
    ax_gc_u64 hi;
    ax_gc_u64 slot;
    ax_gc_u64 base;
    if (addr == 0) return 0;
    if (!ax_gc_ord_build()) return 0;
    if (ax_gc_ord_n == 0) return 0;
    if (addr < ax_gc_addr_lo || addr >= ax_gc_addr_hi) return 0;
    lo = 0;
    hi = ax_gc_ord_n;
    while (lo < hi) {
        ax_gc_u64 mid = lo + (hi - lo) / 2;
        ax_gc_u64 pa = ax_gc_addr(ax_gc_meta_tab[ax_gc_ord[mid]].payload);
        if (pa <= addr) lo = mid + 1;
        else hi = mid;
    }
    if (lo == 0) return 0;
    slot = ax_gc_ord[lo - 1];
    base = ax_gc_addr(ax_gc_meta_tab[slot].payload);
    if (addr - base < ax_gc_meta_tab[slot].size) return slot + 1;
    return 0;
}

/* ------------------------------------------------------------------------- */
/* Marking: iterative worklist, sorted-index interior lookup                 */
/* ------------------------------------------------------------------------- */

static int ax_gc_work_push(ax_gc_u64 slot) {
    if (ax_gc_work_n >= ax_gc_work_cap) {
        ax_gc_u64 newcap = ax_gc_next_cap(ax_gc_work_cap, ax_gc_work_n + 1, 256);
        void* np;
        if (newcap == 0 || newcap > ((ax_gc_u64)1 << 40)) return 0;
        np = __builtin_realloc((void*)ax_gc_work, (unsigned long long)(newcap * (ax_gc_u64)sizeof(ax_gc_u64)));
        if (np == (void*)0) return 0;
        ax_gc_work = (ax_gc_u64*)np;
        ax_gc_work_cap = newcap;
    }
    ax_gc_work[ax_gc_work_n++] = slot;
    return 1;
}

/* Mark metadata slot (0-based) and enqueue it.  Returns 0 only on OOM. */
static int ax_gc_mark_slot(ax_gc_u64 slot) {
    ax_gc_meta* e = &ax_gc_meta_tab[slot];
    if (!(e->flags & AX_GC_FLAG_LIVE)) return 1;
    if (e->flags & AX_GC_FLAG_MARKED) return 1;
    if (!ax_gc_work_push(slot)) {
        ax_gc_work_abort = 1;
        return 0;
    }
    e->flags |= AX_GC_FLAG_MARKED;
    return 1;
}

/* Mark the block containing word w (exact or interior); non-pointers ignored. */
static int ax_gc_mark_word(ax_gc_u64 w) {
    ax_gc_u64 slot1;
    if (w == 0) return 1;
    /* The register scan runs before the explicit sorted-index build (so
     * _setjmp cannot capture payload addresses loaded by that build).  Build
     * lazily on the first candidate word; afterwards ord_dirty is clear and
     * the range fast-reject applies. */
    if (ax_gc_ord_dirty) {
        if (!ax_gc_ord_build()) {
            ax_gc_work_abort = 1;
            return 0;
        }
    }
    /* Fast reject for the overwhelmingly common non-pointer stack/payload
     * word: during marking the sorted index and its [lo, hi) bounds are
     * valid. */
    if (w < ax_gc_addr_lo || w >= ax_gc_addr_hi) return 1;
    slot1 = ax_gc_find_interior(w);
    if (slot1 != 0) return ax_gc_mark_slot(slot1 - 1);
    return 1;
}

/*
 * Scan [lo, hi) at BYTE stride (every possible 8-byte word start).  Aoxn's
 * raw store_i64 is a memcpy at an arbitrary offset, so a pointer can live at
 * any byte offset of a payload or raw buffer; an 8-byte-aligned-only scan
 * would miss it and could collect a live block.  Non-pointer words are
 * rejected by the [addr_lo, addr_hi) range check in ax_gc_mark_word before
 * any binary search, so the extra stride is cheap.
 */
static int ax_gc_mark_stack_range(ax_gc_u64 lo, ax_gc_u64 hi) {
    ax_gc_u64 a;
    if (hi <= lo) return 1;
    a = lo;
    while (a + 8 <= hi) {
        ax_gc_u64 w = 0;
        __builtin_memcpy(&w, ax_gc_from_addr(a), sizeof(w));
        if (w != 0) {
            if (!ax_gc_mark_word(w)) return 0;
        }
        a += 1;
    }
    return 1;
}

#if AX_GC_HAVE_SETJMP
extern int _setjmp(void*);
#endif

/*
 * Capture callee-saved registers into a 512-byte, 16-byte-aligned buffer with
 * the system's `_setjmp` and scan the buffer as root words.  Zeroed first so
 * the tail of the (possibly smaller) real jmp_buf is defined data.
 */
static int ax_gc_mark_registers(void) {
#if AX_GC_HAVE_SETJMP
    ax_gc_u64 regs[64] __attribute__((aligned(16)));
    ax_gc_u64 base;
    __builtin_memset(regs, 0, sizeof(regs));
    (void)_setjmp((void*)regs);
    base = ax_gc_addr((const volatile void*)regs);
    return ax_gc_mark_stack_range(base, base + (ax_gc_u64)sizeof(regs));
#else
    return 1;
#endif
}

/*
 * Scan the current native stack from this function's anchor up to the OS
 * stack top recorded by the constructor.  Returns 0 if no reliable top is
 * known (the caller aborts before sweeping) or on marker OOM.
 */
static int ax_gc_mark_stack(void) {
    volatile ax_gc_u64 anchor = 0;
    ax_gc_u64 lo = ax_gc_addr((const volatile void*)&anchor);
    if (!ax_gc_stack_base_ok) {
        ax_gc_u64 top = ax_gc_os_stack_base();
        if (top > lo && top > ax_gc_stack_base) {
            ax_gc_stack_base = top;
            ax_gc_stack_base_ok = 1;
        }
    }
    if (!ax_gc_stack_base_ok || ax_gc_stack_base <= lo) return 0;
    return ax_gc_mark_stack_range(lo, ax_gc_stack_base);
}

/* ------------------------------------------------------------------------- */
/* Collection                                                                */
/* ------------------------------------------------------------------------- */

/*
 * Run one full mark-sweep cycle.  Returns 1 if a sweep ran, 0 if skipped
 * (already collecting, threads > 1, no reliable stack base, or OOM while
 * marking -- in every skipped case nothing is freed).  The return type is
 * `long long` (Aoxn `int`) so generated `extern def ax_gc_collect() -> int`
 * declarations agree with this definition; ax_gc_collect_ll() is an alias.
 */
/*
 * noinline: the collector's internal payload walks must not leave transient
 * payload addresses in callee-saved registers of the *caller* (an inlined
 * collect previously leaked such a register value across calls, so a later
 * collect saw a dead block as a register root).  Separate frames keep the
 * collector's register state private; the _setjmp capture below also happens
 * before any payload walk inside this frame.
 */
static __attribute__((noinline)) long long ax_gc_collect_locked(void) {
    ax_gc_u64 i;
    if (ax_gc_collecting) {
        ax_gc_stat_skipped++;
        return 0;
    }
    if (ax_gc_threads > 1) {
        ax_gc_stat_skipped++;
        return 0;
    }
    /* Only the thread that ran the constructor may scan that stack.  This
     * rejects foreign threads (Rust/FFI, a worker with a stale thread count)
     * as well as manual ax_gc_collect() from a worker. */
    if (!ax_gc_owner_known || ax_gc_current_thread_id() != ax_gc_owner_thread) {
        ax_gc_stat_skipped++;
        return 0;
    }
    ax_gc_collecting = 1;
    ax_gc_work_n = 0;
    ax_gc_work_abort = 0;

    /* Clear mark bits from a previous (possibly aborted) cycle. */
    for (i = 0; i < ax_gc_meta_used; i++) {
        if (ax_gc_meta_tab[i].flags & AX_GC_FLAG_LIVE) ax_gc_meta_tab[i].flags &= ~AX_GC_FLAG_MARKED;
    }

    /*
     * 1. Callee-saved registers captured with _setjmp, BEFORE any payload
     *    iteration below.  If the sorted-index build ran first, the compiler
     *    could leave a block's payload address in a callee-saved register
     *    after the build loop and _setjmp would save it -- a spurious root for
     *    (at least) the last block visited, even when the user has no root.
     *    The register scan builds the sorted index lazily on its first
     *    candidate word (ax_gc_mark_word).
     */
    if (!ax_gc_mark_registers()) ax_gc_work_abort = 1;
    if (!ax_gc_work_abort && !ax_gc_ord_build()) ax_gc_work_abort = 1;

    if (!ax_gc_work_abort) {
        /* 2. Pinned blocks are immortal roots (and their payloads get scanned). */
        for (i = 0; i < ax_gc_meta_used && !ax_gc_work_abort; i++) {
            ax_gc_meta* e = &ax_gc_meta_tab[i];
            if ((e->flags & (AX_GC_FLAG_LIVE | AX_GC_FLAG_PINNED)) == (AX_GC_FLAG_LIVE | AX_GC_FLAG_PINNED)) {
                (void)ax_gc_mark_slot(i);
            }
        }

        /* 3. Explicit global root array. */
        for (i = 0; i < (ax_gc_u64)AX_GC_MAX_ROOTS && !ax_gc_work_abort; i++) {
            if (ax_gc_roots[i] != (void*)0) (void)ax_gc_mark_word(ax_gc_addr(ax_gc_roots[i]));
        }

        /* 4. The generated C's error-message global. */
        if (!ax_gc_work_abort && ax_gc_err_msg != (char*)0) {
            (void)ax_gc_mark_word(ax_gc_addr(ax_gc_err_msg));
        }

        /* 5. Current native stack up to the recorded stack top. */
        if (!ax_gc_work_abort) {
            if (!ax_gc_mark_stack()) ax_gc_work_abort = 1;
        }
    }

    /* 6. Drain the worklist: scan each marked payload at byte stride so even
     *    pointers written at arbitrary (store_i64) offsets are found. */
    while (!ax_gc_work_abort && ax_gc_work_n > 0) {
        ax_gc_u64 slot = ax_gc_work[--ax_gc_work_n];
        ax_gc_meta* e = &ax_gc_meta_tab[slot];
        ax_gc_u64 base = ax_gc_addr(e->payload);
        ax_gc_u64 size = e->size;
        ax_gc_u64 off;
        for (off = 0; off + 8 <= size; off += 1) {
            ax_gc_u64 w = 0;
            __builtin_memcpy(&w, ax_gc_from_addr(base + off), sizeof(w));
            if (w != 0) {
                if (!ax_gc_mark_word(w)) break;
            }
        }
    }

    if (ax_gc_work_abort) {
        ax_gc_stat_skipped++;
        ax_gc_collecting = 0;
        return 0;
    }

    /* 7. Sweep: free unmarked, non-pinned blocks; recycle metadata slots. */
    for (i = 0; i < ax_gc_meta_used; i++) {
        ax_gc_meta* e = &ax_gc_meta_tab[i];
        if (!(e->flags & AX_GC_FLAG_LIVE)) continue;
        if (e->flags & (AX_GC_FLAG_MARKED | AX_GC_FLAG_PINNED)) {
            e->flags &= ~AX_GC_FLAG_MARKED;
            continue;
        }
        {
            ax_gc_u64 size = e->size;
            (void)ax_gc_ht_delete(ax_gc_addr(e->payload));
            __builtin_free(e->raw);
            ax_gc_stat_live_blocks--;
            ax_gc_stat_live_bytes -= size;
            ax_gc_stat_freed_bytes += size;
            ax_gc_stat_swept_blocks++;
            ax_gc_meta_release_slot(i);
        }
    }

    ax_gc_ht_after_sweep();
    ax_gc_ord_dirty = 1;
    ax_gc_stat_collections++;

    /* Adjust the auto-GC trigger: max(2 * live, floor). */
    {
        ax_gc_u64 t;
        if (ax_gc_stat_live_bytes > ((~(ax_gc_u64)0) >> 1)) t = ~(ax_gc_u64)0;
        else t = ax_gc_stat_live_bytes * 2;
        if (t < ax_gc_min_threshold) t = ax_gc_min_threshold;
        ax_gc_threshold = t;
    }
    ax_gc_since_gc = 0;
    ax_gc_collecting = 0;
    return 1;
}

/*
 * Public explicit collection.  Takes the allocator metadata lock for the
 * whole mark-sweep cycle; automatic collection from ax_gc_malloc calls
 * ax_gc_collect_locked() directly while already holding that lock.
 */
long long ax_gc_collect(void) {
    long long r;
    ax_gc_lock_acquire();
    r = ax_gc_collect_locked();
    ax_gc_lock_release();
    return r;
}

long long ax_gc_collect_ll(void) {
    return ax_gc_collect();
}

/* Auto-GC trigger used at the top of every allocation entry point. */
static void ax_gc_maybe_collect(void) {
    if (!ax_gc_enabled || ax_gc_collecting) return;
    /* Sticky thread latch: once any OS thread was created/entered, automatic
     * collection stays off for the rest of the program.  The integration
     * must call ax_gc_collect() explicitly at a quiescent safe point. */
    if (ax_gc_threads_ever || ax_gc_threads > 1) return;
    if (ax_gc_since_gc < ax_gc_threshold) return;
    if (!ax_gc_owner_known || ax_gc_current_thread_id() != ax_gc_owner_thread) return;
    (void)ax_gc_collect_locked();
}

/* ------------------------------------------------------------------------- */
/* Allocation API                                                            */
/* ------------------------------------------------------------------------- */

/*
 * Allocate n payload bytes, 16-byte aligned, with a 32-byte header directly
 * before the payload.  n == 0 and n > AX_GC_MAX_ALLOC_BYTES return NULL.
 */
void* ax_gc_malloc(ax_gc_u64 n) {
    void* raw;
    void* payload;
    ax_gc_hdr* hdr;
    ax_gc_meta* e;
    ax_gc_u64 slot1;
    ax_gc_u64 total;
    ax_gc_u64 raw_addr;

    if (n == 0 || n > AX_GC_MAX_ALLOC_BYTES) return (void*)0;

    ax_gc_lock_acquire();
    ax_gc_maybe_collect();

    total = n + (ax_gc_u64)sizeof(ax_gc_hdr) + 15ULL;
    raw = __builtin_malloc((unsigned long long)total);
    if (raw == (void*)0) {
        /* Out of memory: reclaim garbage once, then retry. */
        if (ax_gc_enabled && !ax_gc_collecting && ax_gc_threads <= 1) {
            (void)ax_gc_collect_locked();
            raw = __builtin_malloc((unsigned long long)total);
        }
        if (raw == (void*)0) {
            ax_gc_lock_release();
            return (void*)0;
        }
    }
    slot1 = ax_gc_meta_alloc_slot();
    if (slot1 == 0) {
        __builtin_free(raw);
        ax_gc_lock_release();
        return (void*)0;
    }
    raw_addr = ax_gc_addr(raw);
    payload = ax_gc_from_addr(ax_gc_align16(raw_addr + (ax_gc_u64)sizeof(ax_gc_hdr)));
    hdr = (ax_gc_hdr*)ax_gc_from_addr(ax_gc_addr(payload) - (ax_gc_u64)sizeof(ax_gc_hdr));
    hdr->magic = AX_GC_MAGIC;
    hdr->size = n;
    hdr->meta = slot1;
    hdr->flags = 0;

    e = &ax_gc_meta_tab[slot1 - 1];
    e->payload = payload;
    e->raw = raw;
    e->size = n;
    e->next_free = 0;
    e->flags = AX_GC_FLAG_LIVE;

    ax_gc_stat_allocations++;
    ax_gc_stat_allocated_bytes += n;
    ax_gc_stat_live_blocks++;
    ax_gc_stat_live_bytes += n;
    if (ax_gc_stat_live_bytes > ax_gc_stat_peak_live_bytes) ax_gc_stat_peak_live_bytes = ax_gc_stat_live_bytes;
    if (ax_gc_since_gc > (~(ax_gc_u64)0) - n) ax_gc_since_gc = ~(ax_gc_u64)0;
    else ax_gc_since_gc += n;
    (void)ax_gc_ht_insert(slot1 - 1);
    ax_gc_ord_dirty = 1;
    ax_gc_lock_release();
    return payload;
}

/* `long long` twin used by redirected stdlib malloc(long long) calls. */
long long ax_gc_malloc_ll(long long n) {
    if (n <= 0) return 0;
    return (long long)ax_gc_addr(ax_gc_malloc((ax_gc_u64)(unsigned long long)n));
}

/* calloc: zero-filled; count*size overflow is rejected. */
void* ax_gc_calloc(ax_gc_u64 count, ax_gc_u64 size) {
    ax_gc_u64 total;
    void* p;
    if (count == 0 || size == 0) return (void*)0;
    if (count > AX_GC_MAX_ALLOC_BYTES / size) return (void*)0;
    total = count * size;
    if (total > AX_GC_MAX_ALLOC_BYTES) return (void*)0;
    p = ax_gc_malloc(total);
    if (p != (void*)0) __builtin_memset(p, 0, (unsigned long long)total);
    return p;
}

long long ax_gc_calloc_ll(long long count, long long size) {
    if (count <= 0 || size <= 0) return 0;
    return (long long)ax_gc_addr(ax_gc_calloc((ax_gc_u64)(unsigned long long)count, (ax_gc_u64)(unsigned long long)size));
}

/*
 * Explicit free.  If p is the exact payload of a live GC block: free its raw
 * allocation, mark the metadata slot dead and push it on the free list.
 * Otherwise p is handed to the real libc free, so raw libc allocations keep
 * working (free(NULL) is a no-op).
 */
void ax_gc_free(void* p) {
    ax_gc_u64 slot1;
    ax_gc_meta* e;
    ax_gc_u64 n;
    if (p == (void*)0) return;
    ax_gc_lock_acquire();
    slot1 = ax_gc_find_exact(p);
    if (slot1 != 0) {
        e = &ax_gc_meta_tab[slot1 - 1];
        n = e->size;
        if (e->flags & AX_GC_FLAG_PINNED) {
            if (ax_gc_stat_pinned_blocks > 0) ax_gc_stat_pinned_blocks--;
        }
        (void)ax_gc_ht_delete(ax_gc_addr(e->payload));
        __builtin_free(e->raw);
        ax_gc_stat_live_blocks--;
        ax_gc_stat_live_bytes -= n;
        ax_gc_stat_freed_bytes += n;
        ax_gc_stat_explicit_frees++;
        ax_gc_meta_release_slot(slot1 - 1);
        ax_gc_lock_release();
        return;
    }
    ax_gc_lock_release();
    __builtin_free(p);
}

void ax_gc_free_ll(long long p) {
    if (p == 0) return;
    ax_gc_free(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

/*
 * Realloc.  A GC block is reallocated with the real libc realloc on its raw
 * allocation; metadata/header are updated, the payload re-aligned if the raw
 * allocation moved, and min(old_size, n) bytes are preserved.  A non-GC
 * pointer is passed to libc realloc unchanged.  n == 0 frees p and returns
 * NULL; p == NULL behaves like malloc(n); failure returns NULL and leaves p
 * valid (libc realloc semantics).
 *
 * Realloc never triggers a collection itself: a just-moved payload may exist
 * only in this frame, and the caller still holds the old pointer.  Growth is
 * counted in bytes_since_gc, so the next ax_gc_malloc (or an explicit
 * ax_gc_collect at a safe point) reclaims garbage.
 */
void* ax_gc_realloc(void* p, ax_gc_u64 n) {
    ax_gc_u64 slot1;
    ax_gc_meta* e;
    ax_gc_u64 old_size;
    ax_gc_u64 old_raw;
    ax_gc_u64 old_off;
    ax_gc_u64 total;
    ax_gc_u64 new_raw;
    ax_gc_u64 new_payload;
    ax_gc_u64 new_off;
    ax_gc_u64 copy;
    void* raw2;
    ax_gc_hdr* hdr;

    if (p == (void*)0) return ax_gc_malloc(n);
    if (n == 0) {
        ax_gc_free(p);
        return (void*)0;
    }
    if (n > AX_GC_MAX_ALLOC_BYTES) return (void*)0;

    ax_gc_lock_acquire();
    slot1 = ax_gc_find_exact(p);
    if (slot1 == 0) {
        void* rr = __builtin_realloc(p, (unsigned long long)n);
        ax_gc_lock_release();
        return rr;
    }

    e = &ax_gc_meta_tab[slot1 - 1];
    old_size = e->size;
    old_raw = ax_gc_addr(e->raw);
    old_off = ax_gc_addr(e->payload) - old_raw;
    total = n + (ax_gc_u64)sizeof(ax_gc_hdr) + 15ULL;

    raw2 = __builtin_realloc(e->raw, (unsigned long long)total);
    if (raw2 == (void*)0) {
        ax_gc_lock_release();
        return (void*)0;
    }

    new_raw = ax_gc_addr(raw2);
    new_payload = ax_gc_align16(new_raw + (ax_gc_u64)sizeof(ax_gc_hdr));
    new_off = new_payload - new_raw;
    copy = old_size < n ? old_size : n;

    if (new_raw != old_raw) {
        /*
         * libc copied the old raw block to new_raw; the old payload now lives
         * at new_raw + old_off.  Move it to the newly aligned payload if the
         * alignment offset changed.  (Reading the new block, never the freed
         * old one.)
         */
        if (new_off != old_off && copy != 0) {
            __builtin_memmove(ax_gc_from_addr(new_payload), ax_gc_from_addr(new_raw + old_off), (unsigned long long)copy);
        }
    }
    /* If raw did not move, the payload did not move either: data is in place. */

    hdr = (ax_gc_hdr*)ax_gc_from_addr(new_payload - (ax_gc_u64)sizeof(ax_gc_hdr));
    hdr->magic = AX_GC_MAGIC;
    hdr->size = n;
    hdr->meta = slot1;
    hdr->flags = 0;

    if (new_payload != ax_gc_addr(p)) {
        /* Delete the old key while metadata still names the old payload. */
        (void)ax_gc_ht_delete(ax_gc_addr(p));
    }
    e = &ax_gc_meta_tab[slot1 - 1];
    e->payload = ax_gc_from_addr(new_payload);
    e->raw = raw2;
    e->size = n;
    /* e->flags keeps LIVE and PINNED; no mark bits exist outside a collection. */

    ax_gc_stat_live_bytes = ax_gc_stat_live_bytes - old_size + n;
    if (ax_gc_stat_live_bytes > ax_gc_stat_peak_live_bytes) ax_gc_stat_peak_live_bytes = ax_gc_stat_live_bytes;
    ax_gc_stat_allocations++;
    ax_gc_stat_reallocations++;
    ax_gc_stat_allocated_bytes += n;
    if (n > old_size) {
        ax_gc_u64 grew = n - old_size;
        if (ax_gc_since_gc > (~(ax_gc_u64)0) - grew) ax_gc_since_gc = ~(ax_gc_u64)0;
        else ax_gc_since_gc += grew;
    }
    if (new_payload != ax_gc_addr(p)) {
        (void)ax_gc_ht_insert(slot1 - 1);
        ax_gc_ord_dirty = 1;
    }

    ax_gc_lock_release();
    return ax_gc_from_addr(new_payload);
}

long long ax_gc_realloc_ll(long long p, long long n) {
    if (p == 0) return ax_gc_malloc_ll(n);
    if (n <= 0) {
        ax_gc_free_ll(p);
        return 0;
    }
    return (long long)ax_gc_addr(ax_gc_realloc(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p), (ax_gc_u64)(unsigned long long)n));
}

/* ------------------------------------------------------------------------- */
/* Pinning, explicit roots, introspection                                    */
/* ------------------------------------------------------------------------- */

/* Pin a GC block (exact or interior pointer) as an immortal root. */
int ax_gc_pin(void* p) {
    ax_gc_u64 slot1;
    ax_gc_meta* e;
    int ret = 0;
    if (p == (void*)0) return 0;
    ax_gc_lock_acquire();
    slot1 = ax_gc_find_exact(p);
    if (slot1 == 0) slot1 = ax_gc_find_interior(ax_gc_addr(p));
    if (slot1 != 0) {
        e = &ax_gc_meta_tab[slot1 - 1];
        if (!(e->flags & AX_GC_FLAG_PINNED)) {
            e->flags |= AX_GC_FLAG_PINNED;
            ax_gc_stat_pinned_blocks++;
        }
        ret = 1;
    }
    ax_gc_lock_release();
    return ret;
}

/* Aoxn-safe entry points: Aoxn `int` is C `long long`, so every result and
 * scalar argument of an Aoxn-callable function is `long long`. */
long long ax_gc_pin_ll(long long p) {
    if (p == 0) return 0;
    return (long long)ax_gc_pin(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

/* Unpin a block.  Returns 1 if it was pinned, 0 otherwise. */
int ax_gc_unpin(void* p) {
    ax_gc_u64 slot1;
    ax_gc_meta* e;
    int ret = 0;
    if (p == (void*)0) return 0;
    ax_gc_lock_acquire();
    slot1 = ax_gc_find_exact(p);
    if (slot1 == 0) slot1 = ax_gc_find_interior(ax_gc_addr(p));
    if (slot1 != 0) {
        e = &ax_gc_meta_tab[slot1 - 1];
        if (e->flags & AX_GC_FLAG_PINNED) {
            e->flags &= ~AX_GC_FLAG_PINNED;
            if (ax_gc_stat_pinned_blocks > 0) ax_gc_stat_pinned_blocks--;
            ret = 1;
        }
    }
    ax_gc_lock_release();
    return ret;
}

int ax_gc_is_pinned(const void* p) {
    ax_gc_u64 slot1;
    int ret = 0;
    if (p == (const void*)0) return 0;
    ax_gc_lock_acquire();
    slot1 = ax_gc_find_exact(p);
    if (slot1 == 0) slot1 = ax_gc_find_interior(ax_gc_addr(p));
    if (slot1 != 0) ret = (ax_gc_meta_tab[slot1 - 1].flags & AX_GC_FLAG_PINNED) ? 1 : 0;
    ax_gc_lock_release();
    return ret;
}

long long ax_gc_unpin_ll(long long p) {
    if (p == 0) return 0;
    return (long long)ax_gc_unpin(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

long long ax_gc_is_pinned_ll(long long p) {
    if (p == 0) return 0;
    return (long long)ax_gc_is_pinned(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

/* Add/remove a pointer (exact or interior) to/from the explicit root array. */
int ax_gc_root_add(void* p) {
    ax_gc_u64 i;
    int ret = 0;
    if (p == (void*)0) return 0;
    ax_gc_lock_acquire();
    for (i = 0; i < (ax_gc_u64)AX_GC_MAX_ROOTS; i++) {
        if (ax_gc_roots[i] == p) {
            ret = 1;
            break;
        }
    }
    if (ret == 0) {
        for (i = 0; i < (ax_gc_u64)AX_GC_MAX_ROOTS; i++) {
            if (ax_gc_roots[i] == (void*)0) {
                ax_gc_roots[i] = p;
                ret = 1;
                break;
            }
        }
    }
    ax_gc_lock_release();
    return ret;
}

int ax_gc_root_remove(void* p) {
    ax_gc_u64 i;
    int ret = 0;
    ax_gc_lock_acquire();
    for (i = 0; i < (ax_gc_u64)AX_GC_MAX_ROOTS; i++) {
        if (ax_gc_roots[i] == p) {
            ax_gc_roots[i] = (void*)0;
            ret = 1;
            break;
        }
    }
    ax_gc_lock_release();
    return ret;
}

long long ax_gc_root_add_ll(long long p) {
    if (p == 0) return 0;
    return (long long)ax_gc_root_add(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

long long ax_gc_root_remove_ll(long long p) {
    if (p == 0) return 0;
    return (long long)ax_gc_root_remove(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

/* 1 if p is exactly the payload of a live GC block. */
int ax_gc_is_managed(const void* p) {
    int ret;
    ax_gc_lock_acquire();
    ret = ax_gc_find_exact(p) != 0 ? 1 : 0;
    ax_gc_lock_release();
    return ret;
}

/* 1 if p is anywhere inside a live GC payload (exact or interior). */
int ax_gc_owns(const void* p) {
    int ret;
    ax_gc_lock_acquire();
    ret = ax_gc_find_interior(ax_gc_addr(p)) != 0 ? 1 : 0;
    ax_gc_lock_release();
    return ret;
}

/* Payload size of the live block containing p (exact or interior), else 0. */
ax_gc_u64 ax_gc_block_size(const void* p) {
    ax_gc_u64 slot1;
    ax_gc_u64 ret = 0;
    ax_gc_lock_acquire();
    slot1 = ax_gc_find_exact(p);
    if (slot1 == 0) slot1 = ax_gc_find_interior(ax_gc_addr(p));
    if (slot1 != 0) ret = ax_gc_meta_tab[slot1 - 1].size;
    ax_gc_lock_release();
    return ret;
}

long long ax_gc_is_managed_ll(long long p) {
    return ax_gc_is_managed(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p)) ? 1 : 0;
}

long long ax_gc_owns_ll(long long p) {
    return ax_gc_owns(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p)) ? 1 : 0;
}

long long ax_gc_block_size_ll(long long p) {
    return (long long)ax_gc_block_size(ax_gc_from_addr((ax_gc_u64)(unsigned long long)p));
}

/* ------------------------------------------------------------------------- */
/* Statistics                                                                */
/* ------------------------------------------------------------------------- */

ax_gc_stats_t ax_gc_stats(void) {
    ax_gc_stats_t s;
    ax_gc_lock_acquire();
    s.allocations = ax_gc_stat_allocations;
    s.reallocations = ax_gc_stat_reallocations;
    s.explicit_frees = ax_gc_stat_explicit_frees;
    s.swept_blocks = ax_gc_stat_swept_blocks;
    s.collections = ax_gc_stat_collections;
    s.skipped_collections = ax_gc_stat_skipped;
    s.live_blocks = ax_gc_stat_live_blocks;
    s.live_bytes = ax_gc_stat_live_bytes;
    s.allocated_bytes = ax_gc_stat_allocated_bytes;
    s.freed_bytes = ax_gc_stat_freed_bytes;
    s.peak_live_bytes = ax_gc_stat_peak_live_bytes;
    s.pinned_blocks = ax_gc_stat_pinned_blocks;
    s.threshold = ax_gc_threshold;
    s.bytes_since_gc = ax_gc_since_gc;
    s.metadata_used = ax_gc_meta_used;
    s.metadata_capacity = ax_gc_meta_cap;
    s.hash_used = ax_gc_ht_used;
    s.hash_capacity = ax_gc_ht_cap;
    s.hash_tombstones = ax_gc_ht_tombs;
    s.hash_ok = ax_gc_ht_ok ? 1 : 0;
    s.ord_builds = ax_gc_stat_ord_builds;
    s.thread_count = ax_gc_threads;
    s.threads_latched = ax_gc_threads_ever;
    ax_gc_lock_release();
    return s;
}

ax_gc_u64 ax_gc_get_live_bytes(void) { return ax_gc_stat_live_bytes; }
ax_gc_u64 ax_gc_get_live_blocks(void) { return ax_gc_stat_live_blocks; }
ax_gc_u64 ax_gc_get_allocated_bytes(void) { return ax_gc_stat_allocated_bytes; }
ax_gc_u64 ax_gc_get_freed_bytes(void) { return ax_gc_stat_freed_bytes; }
ax_gc_u64 ax_gc_get_allocation_count(void) { return ax_gc_stat_allocations; }
ax_gc_u64 ax_gc_get_collection_count(void) { return ax_gc_stat_collections; }
ax_gc_u64 ax_gc_get_skipped_collection_count(void) { return ax_gc_stat_skipped; }
ax_gc_u64 ax_gc_get_threshold(void) { return ax_gc_threshold; }
ax_gc_u64 ax_gc_get_min_threshold(void) { return ax_gc_min_threshold; }
ax_gc_u64 ax_gc_get_bytes_since_gc(void) { return ax_gc_since_gc; }
ax_gc_u64 ax_gc_get_ord_build_count(void) { return ax_gc_stat_ord_builds; }
ax_gc_u64 ax_gc_get_hash_used(void) { return ax_gc_ht_used; }
ax_gc_u64 ax_gc_get_hash_capacity(void) { return ax_gc_ht_cap; }

/*
 * Aoxn-safe statistics getters.  Aoxn's only integer type is signed 64-bit
 * `int`, emitted as C `long long`, so these return `long long` (and thus
 * agree with generated `extern def ... -> int` declarations).  The values
 * are all well below 2^63.  The ax_gc_get_* getters above and ax_gc_stats()
 * remain the C-facing unsigned/struct API.
 */
long long ax_gc_live_bytes(void) { return (long long)ax_gc_stat_live_bytes; }
long long ax_gc_live_blocks(void) { return (long long)ax_gc_stat_live_blocks; }
long long ax_gc_allocated_bytes(void) { return (long long)ax_gc_stat_allocated_bytes; }
long long ax_gc_freed_bytes(void) { return (long long)ax_gc_stat_freed_bytes; }
long long ax_gc_collection_count(void) { return (long long)ax_gc_stat_collections; }
long long ax_gc_allocation_count(void) { return (long long)ax_gc_stat_allocations; }
long long ax_gc_peak_live_bytes(void) { return (long long)ax_gc_stat_peak_live_bytes; }
long long ax_gc_threshold_bytes(void) { return (long long)ax_gc_threshold; }
long long ax_gc_min_threshold_bytes(void) { return (long long)ax_gc_min_threshold; }
long long ax_gc_bytes_since_gc(void) { return (long long)ax_gc_since_gc; }
long long ax_gc_pinned_blocks(void) { return (long long)ax_gc_stat_pinned_blocks; }
long long ax_gc_skipped_collections(void) { return (long long)ax_gc_stat_skipped; }
long long ax_gc_metadata_used(void) { return (long long)ax_gc_meta_used; }
long long ax_gc_metadata_capacity(void) { return (long long)ax_gc_meta_cap; }
long long ax_gc_hash_used(void) { return (long long)ax_gc_ht_used; }
long long ax_gc_hash_capacity(void) { return (long long)ax_gc_ht_cap; }
long long ax_gc_hash_tombstones(void) { return (long long)ax_gc_ht_tombs; }
long long ax_gc_hash_ok(void) { return (long long)ax_gc_ht_ok; }
long long ax_gc_ord_build_count(void) { return (long long)ax_gc_stat_ord_builds; }
long long ax_gc_thread_count(void) { return (long long)ax_gc_threads; }
long long ax_gc_threads_latched(void) { return (long long)ax_gc_threads_ever; }
long long ax_gc_owner_thread_id(void) { return (long long)ax_gc_owner_thread; }
long long ax_gc_stack_base_address(void) { return (long long)ax_gc_stack_base; }
long long ax_gc_stack_base_reliable(void) { return (long long)ax_gc_stack_base_ok; }

/* Runtime knobs.  min threshold is the floor used after every sweep. */
void ax_gc_set_min_threshold(long long bytes) {
    ax_gc_u64 v = bytes > 0 ? (ax_gc_u64)(unsigned long long)bytes : 1;
    ax_gc_lock_acquire();
    ax_gc_min_threshold = v;
    if (ax_gc_threshold < ax_gc_min_threshold) ax_gc_threshold = ax_gc_min_threshold;
    ax_gc_lock_release();
}

/* Force the current trigger (it is next recomputed by the next sweep). */
void ax_gc_set_threshold(long long bytes) {
    ax_gc_lock_acquire();
    ax_gc_threshold = bytes > 0 ? (ax_gc_u64)(unsigned long long)bytes : 1;
    ax_gc_lock_release();
}

/* Auto-GC switch.  ax_gc_collect() remains callable while disabled. */
void ax_gc_disable(void) {
    ax_gc_lock_acquire();
    ax_gc_enabled = 0;
    ax_gc_lock_release();
}
void ax_gc_enable(void) {
    ax_gc_lock_acquire();
    ax_gc_enabled = 1;
    ax_gc_lock_release();
}
long long ax_gc_is_enabled(void) {
    long long r;
    ax_gc_lock_acquire();
    r = (long long)ax_gc_enabled;
    ax_gc_lock_release();
    return r;
}

/* ------------------------------------------------------------------------- */
/* Thread hooks (see the threading boundary at the top of this file)         */
/* ------------------------------------------------------------------------- */

/*
 * ax_gc_threads_enter/leave are a cooperative count for integrations that
 * bracket worker lifetimes (or set it explicitly via ax_gc_set_thread_count).
 * enter() also sets the sticky latch: once an OS thread exists, automatic
 * collection stays off forever; use ax_gc_collect() at a safe point.
 */
void ax_gc_threads_enter(void) {
    ax_gc_lock_acquire();
    ax_gc_threads++;
    ax_gc_threads_ever = 1;
    ax_gc_lock_release();
}

/* Clamped at 1: the main thread is always counted.  Does NOT clear the latch. */
void ax_gc_threads_leave(void) {
    ax_gc_lock_acquire();
    if (ax_gc_threads > 1) ax_gc_threads--;
    ax_gc_lock_release();
}

void ax_gc_set_thread_count(long long n) {
    ax_gc_lock_acquire();
    if (n <= 1) {
        ax_gc_threads = 1;
    } else {
        ax_gc_threads = (ax_gc_u64)(unsigned long long)n;
        ax_gc_threads_ever = 1;
    }
    ax_gc_lock_release();
}

/* Alias used by some integrations. */
void ax_gc_set_threads(long long n) { ax_gc_set_thread_count(n); }

/*
 * Thread-creation wrappers.  Generated code's `CreateThread` / `pthread_create`
 * extern declarations and calls are macro-renamed to these (see the end of
 * this header) BEFORE the real OS API is called.  The only thing the wrapper
 * adds is the sticky auto-GC-off latch: ax_gc_collect() from the owner thread
 * remains available at a quiescent safe point, but automatic collection never
 * runs again, and a manual collect from a worker is rejected by the owner-id
 * check.  The count is NOT changed here (there is no trampoline for the
 * worker's start/exit to call enter/leave): integrations that want the count
 * to reflect live workers must call ax_gc_threads_enter/leave themselves.
 *
 * Signatures match the emitted Aoxn extern declarations exactly:
 *   long long CreateThread(long long,long long,long long,long long,long long,long long)
 *   long long pthread_create(long long,long long,long long,long long)
 */
long long ax_gc_CreateThread(long long sa, long long stack, long long start, long long param, long long flags, long long tid) {
    ax_gc_lock_acquire();
    ax_gc_threads_ever = 1;
    ax_gc_lock_release();
#if defined(_WIN32)
    return (long long)(unsigned long long)CreateThread((void*)(unsigned long long)sa,
                                                       (unsigned long long)stack,
                                                       (void*)(unsigned long long)start,
                                                       (void*)(unsigned long long)param,
                                                       (unsigned long)flags,
                                                       (unsigned long*)(unsigned long long)tid);
#else
    (void)sa; (void)stack; (void)start; (void)param; (void)flags; (void)tid;
    return 0;
#endif
}

long long ax_gc_pthread_create(long long tid, long long attr, long long start, long long arg) {
    ax_gc_lock_acquire();
    ax_gc_threads_ever = 1;
    ax_gc_lock_release();
#if !defined(_WIN32) && (defined(__linux__) || defined(__APPLE__))
    if (!pthread_create) return -1;
    return (long long)pthread_create((void*)(unsigned long long)tid,
                                     (const void*)(unsigned long long)attr,
                                     (void*)(unsigned long long)start,
                                     (void*)(unsigned long long)arg);
#else
    (void)tid; (void)attr; (void)start; (void)arg;
    return -1;
#endif
}

/* ------------------------------------------------------------------------- */
/* Raw libc escape hatch (never redirected; for tests / foreign pointers)    */
/* ------------------------------------------------------------------------- */

void* ax_gc_raw_malloc(unsigned long long n) { return __builtin_malloc(n); }
void* ax_gc_raw_realloc(void* p, unsigned long long n) { return __builtin_realloc(p, n); }
void ax_gc_raw_free(void* p) { __builtin_free(p); }

/* ------------------------------------------------------------------------- */
/* Macro redirection block -- MUST be last: everything above uses libc.      */
/* ------------------------------------------------------------------------- */

#define __builtin_malloc(n) ((void*)ax_gc_malloc((unsigned long long)(n)))
#define __builtin_realloc(p, n) ((void*)ax_gc_realloc((void*)(p), (unsigned long long)(n)))
#define __builtin_free(p) ((void)ax_gc_free((void*)(p)))
#define __builtin_calloc(n, s) ((void*)ax_gc_calloc((unsigned long long)(n), (unsigned long long)(s)))

/*
 * Object-like redirection makes the generated stdlib declarations
 *
 *     extern long long malloc(long long);
 *     extern long long realloc(long long, long long);
 *     extern void free(long long);
 *     extern long long calloc(long long, long long);   (if a program adds it)
 *
 * become declarations of ax_gc_malloc_ll / ax_gc_realloc_ll / ax_gc_free_ll /
 * ax_gc_calloc_ll, whose signatures match exactly.  Aoxn reserves these
 * runtime names for user identifiers (codegen_c.rs RUNTIME_NAMES), so they
 * only occur as the extern declarations / calls intended here.
 */
#define malloc ax_gc_malloc_ll
#define realloc ax_gc_realloc_ll
#define free ax_gc_free_ll
#define calloc ax_gc_calloc_ll

/*
 * Thread creation: object-like renaming makes the generated
 *
 *     extern long long CreateThread(long long, long long, long long,
 *                                   long long, long long, long long);
 *     extern long long pthread_create(long long, long long, long long, long long);
 *
 * declarations and calls resolve to the wrapping functions defined above.
 * They set the sticky auto-GC-off latch, then forward to the real OS API
 * declared before this macro block.  These names are reserved runtime names
 * in codegen_c.rs, so Aoxn user identifiers cannot collide with them.
 */
#define CreateThread ax_gc_CreateThread
#define pthread_create ax_gc_pthread_create

/*
 * The generated `static char* ax_err_msg = 0;` becomes a second declaration
 * of the root scanned by ax_gc_collect().  `ax_err_msg` also appears in
 * generated code only when the error slot is emitted.
 */
#define ax_err_msg ax_gc_err_msg

#endif /* AOXN_GC_H */
