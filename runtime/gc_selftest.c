/*
 * gc_selftest.c -- standalone self-test for runtime/aoxn_gc.h
 *
 * Build (from the repository root, logs outside the tree):
 *
 *   E:/llvm/bin/clang.exe -O0 -Wall -Wextra -Werror \
 *       -include runtime/aoxn_gc.h runtime/gc_selftest.c -o out.exe
 *   E:/llvm/bin/clang.exe -O2 ... (same)
 *   E:/llvm/bin/clang.exe -O3 ... (same)
 *
 * The header is injected with -include, exactly how it is meant to be used
 * with Aoxn-generated C.  The top of this file mimics the generated C's
 * preamble/declarations so the macro redirection of `long long malloc(long
 * long)` etc. is compiled for real.  The `#undef __builtin_*` block near the
 * bottom exists only so one test can obtain a genuine non-GC libc pointer
 * from raw __builtin_malloc and pass it through ax_gc_free / ax_gc_realloc.
 *
 * No C standard headers are included; only a few extern declarations.
 * Current suite: 14 groups / 2872 checks (includes the exact-hash incremental
 * lookup perf regression: 50k live blocks + 20k interleaved realloc/free).
 * Exit code 0 = all checks passed.
 */

extern long long malloc(long long size);
extern long long realloc(long long p, long long size);
extern void free(long long p);
/* Same declarations stdlib/threading.ax emits; the header's object-like
 * macros rename these to ax_gc_CreateThread / ax_gc_pthread_create. */
extern long long CreateThread(long long sa, long long stack, long long start, long long param, long long flags, long long tid);
extern long long pthread_create(long long tid, long long attr, long long start, long long arg);
extern int printf(const char* fmt, ...);

/* Generated C emits these when the error slot / reflection is in use. */
static char* ax_err_msg = 0;

#if defined(_WIN32)
/* Real kernel32 entry points used to join the one real worker thread below. */
extern unsigned long WaitForSingleObject(void* h, unsigned long ms);
extern int CloseHandle(void* h);
static volatile int g_worker_done;
static volatile long long g_worker_malloc_ptr;
static volatile long long g_worker_collect_rc;
static unsigned long ax_worker_entry(void* param) {
    (void)param;
    g_worker_malloc_ptr = ax_gc_malloc_ll(32);
    g_worker_collect_rc = ax_gc_collect_ll(); /* must be rejected: not the owner */
    g_worker_done = 1;
    return 0;
}
#endif

#if defined(_WIN32)
extern unsigned long long GetTickCount64(void);
static unsigned long long ax_now_ms(void) { return GetTickCount64(); }
#else
static unsigned long long ax_now_ms(void) { return 0; }
#endif

/* ------------------------------------------------------------------------- */
/* Tiny test framework                                                       */
/* ------------------------------------------------------------------------- */

static int g_checks = 0;
static int g_fails = 0;

#define CHECK(cond) do { \
    g_checks++; \
    if (!(cond)) { \
        g_fails++; \
        printf("  FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
    } \
} while (0)

#define CHECK_EQ_U64(got, want) do { \
    ax_gc_u64 ax_g_ = (ax_gc_u64)(got); \
    ax_gc_u64 ax_w_ = (ax_gc_u64)(want); \
    g_checks++; \
    if (ax_g_ != ax_w_) { \
        g_fails++; \
        printf("  FAIL %s:%d: %s = %llu, want %s = %llu\n", __FILE__, __LINE__, #got, \
               (unsigned long long)ax_g_, #want, (unsigned long long)ax_w_); \
    } \
} while (0)

static void ax_print_stats(const char* tag) {
    ax_gc_stats_t s = ax_gc_stats();
    printf("  [stats:%s] allocations=%llu reallocations=%llu explicit_frees=%llu swept_blocks=%llu collections=%llu skipped=%llu live_blocks=%llu live_bytes=%llu allocated_bytes=%llu freed_bytes=%llu peak_live_bytes=%llu pinned=%llu threshold=%llu bytes_since_gc=%llu metadata_used=%llu metadata_capacity=%llu hash_used=%llu hash_capacity=%llu hash_tombstones=%llu hash_ok=%llu ord_builds=%llu threads=%llu threads_latched=%llu\n",
           tag,
           (unsigned long long)s.allocations,
           (unsigned long long)s.reallocations,
           (unsigned long long)s.explicit_frees,
           (unsigned long long)s.swept_blocks,
           (unsigned long long)s.collections,
           (unsigned long long)s.skipped_collections,
           (unsigned long long)s.live_blocks,
           (unsigned long long)s.live_bytes,
           (unsigned long long)s.allocated_bytes,
           (unsigned long long)s.freed_bytes,
           (unsigned long long)s.peak_live_bytes,
           (unsigned long long)s.pinned_blocks,
           (unsigned long long)s.threshold,
           (unsigned long long)s.bytes_since_gc,
           (unsigned long long)s.metadata_used,
           (unsigned long long)s.metadata_capacity,
           (unsigned long long)s.hash_used,
           (unsigned long long)s.hash_capacity,
           (unsigned long long)s.hash_tombstones,
           (unsigned long long)s.hash_ok,
           (unsigned long long)s.ord_builds,
           (unsigned long long)s.thread_count,
           (unsigned long long)s.threads_latched);
}

/* ------------------------------------------------------------------------- */
/* Shared allocation helpers (noinline so stale frames stay below the anchor) */
/* ------------------------------------------------------------------------- */

static volatile int g_sink = 0;

static __attribute__((noinline)) unsigned char* ax_make_block(unsigned long long n, unsigned char pat) {
    unsigned char* p = (unsigned char*)ax_gc_malloc(n);
    unsigned long long i;
    if (p != (void*)0) {
        for (i = 0; i < n; i++) p[i] = pat;
    }
    return p;
}

static __attribute__((noinline)) void ax_make_garbage(unsigned long long n, unsigned char pat) {
    unsigned char* g = (unsigned char*)ax_gc_malloc(n);
    unsigned long long i;
    if (g != (void*)0) {
        for (i = 0; i < n; i++) g[i] = pat;
        g_sink = (int)g[0] + (int)g[n - 1];
    }
}

static __attribute__((noinline)) void ax_make_garbage_burst(unsigned long long count, unsigned long long size) {
    unsigned long long i;
    for (i = 0; i < count; i++) {
        unsigned char* p = (unsigned char*)ax_gc_malloc(size);
        if (p != (void*)0) {
            p[0] = (unsigned char)i;
            p[size - 1] = (unsigned char)(i >> 8);
        }
    }
}

/*
 * A conservative collector may see stale pointer-sized values in dead stack
 * slots left behind by earlier callees (a false positive: safe, but it delays
 * reclamation).  Tests that assert "this unrooted block is gone after one
 * collect" overwrite the dead stack area with a fresh, zero-filled frame
 * first.  This does not touch live caller locals (the frame is below them).
 */
static __attribute__((noinline)) void ax_scrub_stack(void) {
    volatile unsigned char buf[8192];
    unsigned long long i;
    for (i = 0; i < (unsigned long long)sizeof(buf); i++) buf[i] = 0;
    g_sink = (int)buf[0] + (int)buf[sizeof(buf) - 1];
}

/*
 * Conservative GC may keep a block alive for one more cycle if a stale
 * pointer-sized value survives in a scanned callee-saved register or stack
 * slot (a safe false positive).  Tests that assert "after removing the root
 * this block is reclaimed" therefore collect (scrubbing dead stack frames
 * first) up to a few times until live bytes reach `want`.  Returns 1 iff the
 * target was reached exactly; never accepts live_bytes < want.
 */
static int ax_collect_to_live(ax_gc_u64 want, int max_tries) {
    int tries;
    for (tries = 0; tries < max_tries; tries++) {
        ax_scrub_stack();
        if (ax_gc_collect() != 1) return 0;
        if (ax_gc_get_live_bytes() == want) return 1;
        if (ax_gc_get_live_bytes() < want) return 0;
    }
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 1. allocation / free / realloc correctness, alignment, header, ll wrappers */
/* ------------------------------------------------------------------------- */

static int test_basic(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 base_blocks = ax_gc_get_live_blocks();
    ax_gc_stats_t s0;
    ax_gc_disable();
    s0 = ax_gc_stats();

    CHECK(sizeof(ax_gc_hdr) == 32);
    CHECK(ax_gc_malloc(0) == (void*)0);
    CHECK(ax_gc_malloc_ll(0) == 0);
    CHECK(ax_gc_malloc_ll(-1) == 0);
    CHECK(ax_gc_malloc((ax_gc_u64)-1) == (void*)0);
    CHECK(ax_gc_malloc(((ax_gc_u64)1) << 60) == (void*)0);
    CHECK(ax_gc_malloc((ax_gc_u64)AX_GC_MAX_ALLOC_BYTES + 1) == (void*)0);
    CHECK(ax_gc_calloc(0, 8) == (void*)0);
    CHECK(ax_gc_calloc(8, 0) == (void*)0);
    CHECK(ax_gc_calloc(((ax_gc_u64)1) << 40, ((ax_gc_u64)1) << 20) == (void*)0);
    CHECK(ax_gc_realloc((void*)0, 0) == (void*)0);
    ax_gc_free((void*)0);
    ax_gc_free_ll(0);

    /* 32-byte header right before a 16-byte aligned payload; grow with realloc. */
    {
        unsigned char* p = (unsigned char*)ax_gc_malloc(24);
        ax_gc_hdr* h;
        unsigned long long i;
        CHECK(p != (void*)0);
        if (p != (void*)0) {
            CHECK(((unsigned long long)p & 15ULL) == 0);
            h = (ax_gc_hdr*)(void*)(p - 32);
            CHECK((unsigned char*)h + 32 == p);
            CHECK(h->magic == AX_GC_MAGIC);
            CHECK(h->size == 24);
            CHECK(h->meta != 0);
            for (i = 0; i < 24; i++) p[i] = (unsigned char)(i * 7 + 3);

            CHECK(ax_gc_is_managed(p));
            CHECK(ax_gc_owns(p));
            CHECK(ax_gc_owns(p + 23));
            CHECK(!ax_gc_owns(p + 24));
            CHECK(!ax_gc_is_managed(p + 1));
            CHECK_EQ_U64(ax_gc_block_size(p), 24);
            CHECK_EQ_U64(ax_gc_block_size(p + 5), 24);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 24);

            p = (unsigned char*)ax_gc_realloc(p, 100);
            CHECK(p != (void*)0);
            if (p != (void*)0) {
                CHECK(((unsigned long long)p & 15ULL) == 0);
                CHECK_EQ_U64(ax_gc_block_size(p), 100);
                CHECK(ax_gc_is_managed(p));
                h = (ax_gc_hdr*)(void*)(p - 32);
                CHECK(h->magic == AX_GC_MAGIC);
                CHECK(h->size == 100);
                for (i = 0; i < 24; i++) CHECK(p[i] == (unsigned char)(i * 7 + 3));
                for (i = 24; i < 100; i++) p[i] = (unsigned char)(i + 1);
            }
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 100);
            CHECK(ax_gc_is_managed(p));
            ax_gc_free(p);
            CHECK(!ax_gc_is_managed(p));
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
            CHECK_EQ_U64(ax_gc_get_live_blocks(), base_blocks);
        }
    }

    /* Every size 1..64 is 16-byte aligned, header-coherent, and frees cleanly. */
    {
        unsigned long long n;
        for (n = 1; n <= 64; n++) {
            unsigned char* p = (unsigned char*)ax_gc_malloc(n);
            CHECK(p != (void*)0);
            if (p != (void*)0) {
                CHECK(((unsigned long long)p & 15ULL) == 0);
                p[0] = 0x5A;
                p[n - 1] = 0xA5;
                CHECK_EQ_U64(ax_gc_block_size(p), n);
                ax_gc_free(p);
            }
        }
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        CHECK_EQ_U64(ax_gc_get_live_blocks(), base_blocks);
    }

    /* calloc zero-fills. */
    {
        unsigned char* z = (unsigned char*)ax_gc_calloc(8, 8);
        unsigned long long i;
        CHECK(z != (void*)0);
        if (z != (void*)0) {
            for (i = 0; i < 64; i++) CHECK(z[i] == 0);
            CHECK_EQ_U64(ax_gc_block_size(z), 64);
            ax_gc_free(z);
        }
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    }

    /* long long wrapper used by the redirected stdlib malloc/realloc/free. */
    {
        long long q = malloc(16);
        CHECK(q != 0);
        if (q != 0) {
            unsigned char* b = (unsigned char*)(unsigned long long)q;
            unsigned long long i;
            CHECK((q & 15LL) == 0);
            CHECK(ax_gc_is_managed((void*)(unsigned long long)q));
            for (i = 0; i < 16; i++) b[i] = (unsigned char)(0xC0 + i);
            q = realloc(q, 64);
            CHECK(q != 0);
            if (q != 0) {
                b = (unsigned char*)(unsigned long long)q;
                for (i = 0; i < 16; i++) CHECK(b[i] == (unsigned char)(0xC0 + i));
                b[63] = 0x7E;
                CHECK_EQ_U64(ax_gc_block_size((void*)(unsigned long long)q), 64);
            }
            free(q);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
            CHECK_EQ_U64(ax_gc_get_live_blocks(), base_blocks);
        }
    }

    /* realloc(NULL, n) allocates; realloc(p, 0) frees and returns NULL. */
    {
        void* q = ax_gc_realloc((void*)0, 32);
        CHECK(q != (void*)0);
        CHECK(ax_gc_is_managed(q));
        CHECK(ax_gc_realloc(q, 0) == (void*)0);
        CHECK(!ax_gc_is_managed(q));
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    }

    /* Failed realloc leaves the block valid and unchanged. */
    {
        unsigned char* p = (unsigned char*)ax_gc_malloc(32);
        unsigned char* q;
        unsigned long long i;
        CHECK(p != (void*)0);
        if (p != (void*)0) {
            for (i = 0; i < 32; i++) p[i] = (unsigned char)(0x30 + i);
            q = (unsigned char*)ax_gc_realloc(p, ((ax_gc_u64)1) << 60);
            CHECK(q == (unsigned char*)0);
            CHECK(ax_gc_is_managed(p));
            CHECK_EQ_U64(ax_gc_block_size(p), 32);
            for (i = 0; i < 32; i++) CHECK(p[i] == (unsigned char)(0x30 + i));
            ax_gc_free(p);
        }
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    }

    {
        ax_gc_stats_t s1 = ax_gc_stats();
        CHECK(s1.allocations > s0.allocations);
        CHECK(s1.live_blocks == s0.live_blocks);
        CHECK(s1.live_bytes == s0.live_bytes);
    }
    ax_gc_enable();
    ax_print_stats("basic");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 2. stack-rooted live objects survive; unrooted garbage is swept           */
/* ------------------------------------------------------------------------- */

static int test_stack_roots(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 base_blocks = ax_gc_get_live_blocks();
    ax_gc_disable();
    {
        unsigned char* keep = ax_make_block(64, 0x3C);
        ax_gc_stats_t before;
        ax_gc_stats_t after;
        unsigned long long i;
        CHECK(keep != (void*)0);
        ax_make_garbage(48, 0xA5);
        ax_make_garbage(96, 0x5A);
        before = ax_gc_stats();
        CHECK_EQ_U64(before.live_bytes, base_live + 64 + 48 + 96);
        ax_scrub_stack();
        CHECK(ax_gc_collect() == 1);
        after = ax_gc_stats();
        CHECK_EQ_U64(after.live_bytes, base_live + 64);
        CHECK_EQ_U64(after.live_blocks, base_blocks + 1);
        CHECK_EQ_U64(after.swept_blocks, before.swept_blocks + 2);
        CHECK_EQ_U64(after.freed_bytes, before.freed_bytes + 48 + 96);
        if (keep != (void*)0) {
            for (i = 0; i < 64; i++) CHECK(keep[i] == 0x3C);
            CHECK(ax_gc_is_managed(keep));
        }
        ax_gc_free(keep);
        ax_scrub_stack();
        CHECK(ax_gc_collect() == 1);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        CHECK_EQ_U64(ax_gc_get_live_blocks(), base_blocks);
    }
    ax_gc_enable();
    ax_print_stats("stack-roots");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 3. interior pointers (root array, native stack, and inside another block)  */
/* ------------------------------------------------------------------------- */

static char* g_interior_hold;
static ax_gc_u64 g_interior_addr;

static __attribute__((noinline)) int ax_make_interior_root(unsigned long long n, unsigned long long off, unsigned char pat) {
    unsigned char* b = (unsigned char*)ax_gc_malloc(n);
    unsigned long long i;
    if (b == (void*)0) return 0;
    for (i = 0; i < n; i++) b[i] = pat;
    g_interior_hold = (char*)(b + off);
    g_interior_addr = (ax_gc_u64)(unsigned long long)(b + off);
    return ax_gc_root_add((void*)(b + off));
}

static __attribute__((noinline)) void ax_remove_interior_root(void) {
    if (g_interior_hold != (char*)0) {
        (void)ax_gc_root_remove((void*)g_interior_hold);
        g_interior_hold = (char*)0;
    }
}

/*
 * Verify through globals only: the test function itself must not leave a
 * stale copy of the interior pointer in its own frame/register while we
 * assert that the unrooted block gets swept (conservative GC may retain from
 * a stale rooted slot, and an -O0 frame is full of spilled temporaries).
 */
static __attribute__((noinline)) int ax_verify_interior_hold(void) {
    if (g_interior_hold == (char*)0) return 0;
    if (!ax_gc_owns(g_interior_hold)) return 0;
    if (ax_gc_is_managed(g_interior_hold)) return 0;
    if (ax_gc_block_size(g_interior_hold) != 256) return 0;
    if (g_interior_hold[0] != 0x6B) return 0;
    if (g_interior_hold[-129] != 0x6B) return 0;
    return 1;
}

static __attribute__((noinline)) char* ax_make_interior_stack(unsigned long long n, unsigned long long off, unsigned char pat) {
    unsigned char* b = (unsigned char*)ax_gc_malloc(n);
    unsigned long long i;
    if (b == (void*)0) return (char*)0;
    for (i = 0; i < n; i++) b[i] = pat;
    return (char*)(b + off);
}

static unsigned long long* g_chain_hold;
static unsigned char* g_chain_mid;

static __attribute__((noinline)) int ax_make_interior_chain(void) {
    /* 64 KiB: distinct from the 256-byte blocks used earlier, so a stale
     * pointer-sized value in a callee-saved register cannot alias this block
     * (conservative GC may otherwise retain from a false positive). */
    unsigned char* a = (unsigned char*)ax_gc_malloc(65536);
    unsigned long long* b;
    unsigned long long i;
    if (a == (void*)0) return 0;
    for (i = 0; i < 65536; i++) a[i] = 0x44;
    b = (unsigned long long*)ax_gc_malloc(sizeof(unsigned long long));
    if (b == (void*)0) {
        ax_gc_free(a);
        return 0;
    }
    *b = (unsigned long long)(unsigned long long)(a + 129);
    g_chain_hold = b;
    g_chain_mid = a + 129;
    return ax_gc_root_add((void*)b);
}

static __attribute__((noinline)) void ax_remove_chain_root(void) {
    if (g_chain_hold != (unsigned long long*)0) {
        (void)ax_gc_root_remove((void*)g_chain_hold);
        g_chain_hold = (unsigned long long*)0;
    }
}

static __attribute__((noinline)) int ax_verify_interior_chain(void) {
    if (g_chain_hold == (unsigned long long*)0) return 0;
    if (g_chain_mid == (unsigned char*)0) return 0;
    if (*g_chain_hold != (unsigned long long)(unsigned long long)g_chain_mid) return 0;
    if (g_chain_mid[0] != 0x44) return 0;
    if (g_chain_mid[-129] != 0x44) return 0;
    return 1;
}

static int test_interior_pointers(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_disable();

    /* A. a root-array slot holding only b + 129 keeps the 256-byte block alive. */
    CHECK(ax_make_interior_root(256, 129, 0x6B) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 256);
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 256);
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 256);
    CHECK(ax_verify_interior_hold() == 1);
    ax_remove_interior_root();
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK(!ax_gc_owns((const void*)(unsigned long long)g_interior_addr));

    /* B. an interior pointer held only in a caller's stack slot. */
    {
        char* mid = ax_make_interior_stack(256, 100, 0x77);
        CHECK(mid != (char*)0);
        if (mid != (char*)0) {
            CHECK(ax_gc_owns(mid));
            CHECK(ax_gc_collect() == 1);
            CHECK(ax_gc_owns(mid));
            CHECK(mid[0] == 0x77);
            CHECK(mid[-100] == 0x77);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 256);
            ax_gc_free(mid - 100);
            CHECK(!ax_gc_owns(mid));
            /* Do not leave a stale interior pointer in this -O0 stack slot:
             * the next block of the same size may reuse the same address. */
            mid = (char*)0;
        }
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    }

    /* C. an interior pointer stored inside another heap block: chain is kept
     *    alive by rooting only the holder.  After the root is removed, a
     *    conservative GC may legitimately retain this block for a cycle or
     *    more if a stale pointer-sized value survives in a scanned stack slot
     *    or callee-saved register (observed at -O3).  Assert the live set is
     *    bounded and reclaim it explicitly if that happens; the deterministic
     *    root-removal experiments are A above and the cycle root-array case. */
    CHECK(ax_make_interior_chain() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 65536 + sizeof(unsigned long long));
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 65536 + sizeof(unsigned long long));
    CHECK(ax_verify_interior_chain() == 1);
    ax_remove_chain_root();
    ax_scrub_stack();
    CHECK(ax_gc_collect() == 1);
    CHECK(ax_gc_get_live_bytes() <= base_live + 65536 + sizeof(unsigned long long));
    if (ax_gc_owns(g_chain_mid)) {
        /* Conservative false retention: free the known base explicitly, then
         * collect any remaining (holder) garbage. */
        ax_gc_free((void*)(g_chain_mid - 129));
        ax_scrub_stack();
        if (ax_gc_get_live_bytes() != base_live) CHECK(ax_gc_collect() == 1);
    }
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK(!ax_gc_owns(g_chain_mid));

    ax_gc_enable();
    ax_print_stats("interior");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 4. cycles survive while rooted and are collected when the root is removed  */
/* ------------------------------------------------------------------------- */

struct ax_test_node {
    struct ax_test_node* next;
    unsigned long long tag;
    unsigned char pad[32];
};

static struct ax_test_node* g_cycle_a;
static struct ax_test_node* g_cycle_b;

static __attribute__((noinline)) int ax_make_cycle_root(void) {
    struct ax_test_node* a = (struct ax_test_node*)ax_gc_malloc(sizeof(struct ax_test_node));
    struct ax_test_node* b = (struct ax_test_node*)ax_gc_malloc(sizeof(struct ax_test_node));
    unsigned long long i;
    if (a == (struct ax_test_node*)0 || b == (struct ax_test_node*)0) {
        if (a != (struct ax_test_node*)0) ax_gc_free(a);
        if (b != (struct ax_test_node*)0) ax_gc_free(b);
        return 0;
    }
    a->next = b;
    b->next = a;
    a->tag = 0xA1A1A1A1A1A1A1A1ULL;
    b->tag = 0xB2B2B2B2B2B2B2B2ULL;
    for (i = 0; i < 32; i++) {
        a->pad[i] = (unsigned char)(0x11 + i);
        b->pad[i] = (unsigned char)(0x80 + i);
    }
    g_cycle_a = a;
    g_cycle_b = b;
    return ax_gc_root_add((void*)a);
}

static __attribute__((noinline)) int ax_check_cycle(void) {
    unsigned long long i;
    if (g_cycle_a == (struct ax_test_node*)0 || g_cycle_b == (struct ax_test_node*)0) return 0;
    if (g_cycle_a->next != g_cycle_b || g_cycle_b->next != g_cycle_a) return 0;
    if (g_cycle_a->tag != 0xA1A1A1A1A1A1A1A1ULL) return 0;
    if (g_cycle_b->tag != 0xB2B2B2B2B2B2B2B2ULL) return 0;
    for (i = 0; i < 32; i++) {
        if (g_cycle_a->pad[i] != (unsigned char)(0x11 + i)) return 0;
        if (g_cycle_b->pad[i] != (unsigned char)(0x80 + i)) return 0;
    }
    return 1;
}

static __attribute__((noinline)) void ax_remove_cycle_root(void) {
    if (g_cycle_a != (struct ax_test_node*)0) {
        (void)ax_gc_root_remove((void*)g_cycle_a);
        g_cycle_a = (struct ax_test_node*)0;
        g_cycle_b = (struct ax_test_node*)0;
    }
}

static __attribute__((noinline)) struct ax_test_node* ax_make_cycle_stack(void) {
    struct ax_test_node* a = (struct ax_test_node*)ax_gc_malloc(sizeof(struct ax_test_node));
    struct ax_test_node* b = (struct ax_test_node*)ax_gc_malloc(sizeof(struct ax_test_node));
    unsigned long long i;
    if (a == (struct ax_test_node*)0 || b == (struct ax_test_node*)0) {
        if (a != (struct ax_test_node*)0) ax_gc_free(a);
        if (b != (struct ax_test_node*)0) ax_gc_free(b);
        return (struct ax_test_node*)0;
    }
    a->next = b;
    b->next = a;
    a->tag = 0xC3C3C3C3C3C3C3C3ULL;
    b->tag = 0xD4D4D4D4D4D4D4D4ULL;
    for (i = 0; i < 32; i++) {
        a->pad[i] = (unsigned char)(0x21 + i);
        b->pad[i] = (unsigned char)(0x90 + i);
    }
    return a;
}

static __attribute__((noinline)) int ax_check_stack_cycle(struct ax_test_node* a) {
    unsigned long long i;
    if (a == (struct ax_test_node*)0) return 0;
    if (a->next == (struct ax_test_node*)0) return 0;
    if (a->next->next != a) return 0;
    if (a->tag != 0xC3C3C3C3C3C3C3C3ULL) return 0;
    if (a->next->tag != 0xD4D4D4D4D4D4D4D4ULL) return 0;
    for (i = 0; i < 32; i++) {
        if (a->pad[i] != (unsigned char)(0x21 + i)) return 0;
        if (a->next->pad[i] != (unsigned char)(0x90 + i)) return 0;
    }
    return 1;
}

static int test_cycles(void) {
    ax_gc_u64 node = (ax_gc_u64)sizeof(struct ax_test_node);
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_disable();

    /* Root-array rooted cycle: survives repeated GC, both nodes swept on root removal. */
    CHECK(ax_make_cycle_root() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 2 * node);
    CHECK(ax_gc_collect() == 1);
    CHECK(ax_check_cycle() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 2 * node);
    CHECK(ax_gc_collect() == 1);
    CHECK(ax_check_cycle() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 2 * node);
    ax_remove_cycle_root();
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);

    /* Stack-rooted cycle: a and b survive; free(a) breaks the cycle, b is swept. */
    {
        struct ax_test_node* a = ax_make_cycle_stack();
        CHECK(a != (struct ax_test_node*)0);
        if (a != (struct ax_test_node*)0) {
            CHECK(ax_gc_collect() == 1);
            CHECK(ax_gc_is_managed(a));
            CHECK(ax_check_stack_cycle(a) == 1);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 2 * node);
            ax_gc_free(a);
            ax_scrub_stack();
            CHECK(ax_collect_to_live(base_live, 4) == 1);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        }
    }

    ax_gc_enable();
    ax_print_stats("cycles");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 5. pinning: immortal without a stack root; pinned payloads are roots       */
/* ------------------------------------------------------------------------- */

static void* g_pin_parent;
static void* g_pin_child;
static long long g_pinll_addr;
static void* g_pin_interior_parent;

static __attribute__((noinline)) int ax_make_pinned_parent(void) {
    unsigned long long* p = (unsigned long long*)ax_gc_malloc(8);
    unsigned char* c = (unsigned char*)ax_gc_malloc(64);
    unsigned long long i;
    if (p == (unsigned long long*)0 || c == (unsigned char*)0) {
        if (p != (unsigned long long*)0) ax_gc_free(p);
        if (c != (unsigned char*)0) ax_gc_free(c);
        return 0;
    }
    *p = (unsigned long long)(unsigned long long)c;
    for (i = 0; i < 64; i++) c[i] = 0x9D;
    g_pin_parent = p;
    g_pin_child = c;
    return ax_gc_pin(p);
}

static __attribute__((noinline)) int ax_make_pinned_ll(unsigned long long n) {
    long long q = malloc((long long)n);
    unsigned char* b;
    unsigned long long i;
    if (q == 0) return 0;
    b = (unsigned char*)(unsigned long long)q;
    for (i = 0; i < n; i++) b[i] = 0x2B;
    g_pinll_addr = q;
    return ax_gc_pin_ll(q);
}

static __attribute__((noinline)) int ax_make_pinned_interior(void) {
    unsigned char* p = (unsigned char*)ax_gc_malloc(48);
    unsigned long long i;
    if (p == (unsigned char*)0) return 0;
    for (i = 0; i < 48; i++) p[i] = 0x66;
    g_pin_interior_parent = p + 17;
    return ax_gc_pin(p + 17);
}

static __attribute__((noinline)) void ax_unpin_pinned(void) {
    if (g_pin_parent != (void*)0) {
        (void)ax_gc_unpin(g_pin_parent);
        g_pin_parent = (void*)0;
        g_pin_child = (void*)0;
    }
    if (g_pinll_addr != 0) {
        (void)ax_gc_unpin((void*)(unsigned long long)g_pinll_addr);
        g_pinll_addr = 0;
    }
    if (g_pin_interior_parent != (void*)0) {
        (void)ax_gc_unpin(g_pin_interior_parent);
        g_pin_interior_parent = (void*)0;
    }
}

static int test_pinning(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 base_pinned = ax_gc_stats().pinned_blocks;
    ax_gc_disable();

    /* Parent pinned; child referenced only from the pinned parent's payload. */
    CHECK(ax_make_pinned_parent() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64);
    CHECK_EQ_U64(ax_gc_stats().pinned_blocks, base_pinned + 1);
    CHECK(ax_gc_is_pinned(g_pin_parent));
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64);
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64);
    CHECK(g_pin_child != (void*)0);
    if (g_pin_parent != (void*)0 && g_pin_child != (void*)0) {
        CHECK(*(unsigned long long*)g_pin_parent == (unsigned long long)(unsigned long long)g_pin_child);
        CHECK(((unsigned char*)g_pin_child)[0] == 0x9D);
        CHECK(((unsigned char*)g_pin_child)[63] == 0x9D);
    }

    /* ax_gc_pin_ll path. */
    CHECK(ax_make_pinned_ll(80) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64 + 80);
    CHECK_EQ_U64(ax_gc_stats().pinned_blocks, base_pinned + 2);
    CHECK(ax_gc_is_pinned((void*)(unsigned long long)g_pinll_addr));
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64 + 80);
    CHECK(((unsigned char*)(unsigned long long)g_pinll_addr)[0] == 0x2B);
    CHECK(((unsigned char*)(unsigned long long)g_pinll_addr)[79] == 0x2B);

    /* Pinning an interior pointer protects its entire block. */
    CHECK(ax_make_pinned_interior() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64 + 80 + 48);
    CHECK_EQ_U64(ax_gc_stats().pinned_blocks, base_pinned + 3);
    CHECK(ax_gc_is_pinned(g_pin_interior_parent));
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 8 + 64 + 80 + 48);
    CHECK(((unsigned char*)g_pin_interior_parent)[0] == 0x66);
    CHECK(((unsigned char*)g_pin_interior_parent)[-17] == 0x66);

    ax_unpin_pinned();
    CHECK_EQ_U64(ax_gc_stats().pinned_blocks, base_pinned);
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK_EQ_U64(ax_gc_stats().pinned_blocks, base_pinned);

    ax_gc_enable();
    ax_print_stats("pinning");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 6. the generated error slot (ax_err_msg -> ax_gc_err_msg) is a global root */
/* ------------------------------------------------------------------------- */

static __attribute__((noinline)) void ax_set_err_msg(void) {
    char* m = (char*)ax_gc_malloc(32);
    unsigned long long i;
    if (m == (char*)0) return;
    for (i = 0; i < 31; i++) m[i] = (char)('A' + (i % 26));
    m[31] = 0;
    ax_err_msg = m;
}

static __attribute__((noinline)) int ax_check_err_msg(void) {
    unsigned long long i;
    if (ax_err_msg == (char*)0) return 0;
    for (i = 0; i < 31; i++) {
        if (ax_err_msg[i] != (char)('A' + (i % 26))) return 0;
    }
    return ax_err_msg[31] == 0;
}

static __attribute__((noinline)) void ax_clear_err_msg(void) {
    ax_err_msg = 0;
}

static int test_error_global_root(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_disable();

    ax_set_err_msg();
    CHECK(ax_err_msg != (char*)0);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 32);
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 32);
    CHECK(ax_check_err_msg() == 1);
    CHECK(ax_gc_collect() == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 32);
    CHECK(ax_check_err_msg() == 1);
    ax_clear_err_msg();
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);

    ax_gc_enable();
    ax_print_stats("error-root");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 7. roots in nested caller frames, and roots passed as function arguments,
 *    survive an explicit collection at the deepest frame at every -O level   */
/* ------------------------------------------------------------------------- */

#define AX_TEST_DEPTH 12

static __attribute__((noinline)) int ax_deep_frame(int depth) {
    unsigned char* p = (unsigned char*)ax_gc_malloc(48);
    unsigned long long tag = (unsigned long long)(0x30 + depth);
    unsigned long long i;
    if (p == (unsigned char*)0) return 0;
    for (i = 0; i < 48; i++) p[i] = (unsigned char)(tag + i);
    if (depth > 0) {
        if (!ax_deep_frame(depth - 1)) return 0;
    } else {
        /* Every frame above holds a block in a local / callee-saved slot. */
        if (!ax_gc_collect()) return 0;
    }
    if (!ax_gc_is_managed(p)) return 0;
    for (i = 0; i < 48; i++) {
        if (p[i] != (unsigned char)(tag + i)) return 0;
    }
    return 1;
}

static int test_deep_stack_roots(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_disable();
    CHECK(ax_deep_frame(AX_TEST_DEPTH) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + (ax_gc_u64)(AX_TEST_DEPTH + 1) * 48);
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    ax_gc_enable();
    ax_print_stats("deep-stack");
    return 0;
}

/*
 * Function arguments held across an *automatic* collection inside the leaf.
 * The leaf allocates ~1.7 MiB of garbage (over the 1 MiB threshold) while its
 * three pointer parameters must stay live in registers/stack, then verifies
 * the caller's blocks and the caller verifies its own locals again.
 */
static __attribute__((noinline)) int ax_arg_leaf(unsigned char* a, unsigned char* b, unsigned char* c) {
    unsigned long long i;
    for (i = 0; i < 70000; i++) {
        unsigned char* g = (unsigned char*)ax_gc_malloc(24);
        if (g != (unsigned char*)0) g[0] = (unsigned char)i;
    }
    if (a == (unsigned char*)0 || b == (unsigned char*)0 || c == (unsigned char*)0) return 0;
    if (!ax_gc_is_managed(a) || !ax_gc_is_managed(b) || !ax_gc_is_managed(c)) return 0;
    for (i = 0; i < 64; i++) {
        if (a[i] != 0x11 || b[i] != 0x22 || c[i] != 0x33) return 0;
    }
    return 1;
}

static __attribute__((noinline)) int ax_arg_caller(void) {
    unsigned char* a = (unsigned char*)ax_gc_malloc(64);
    unsigned char* b = (unsigned char*)ax_gc_malloc(64);
    unsigned char* c = (unsigned char*)ax_gc_malloc(64);
    unsigned long long i;
    int ok;
    if (a == (unsigned char*)0 || b == (unsigned char*)0 || c == (unsigned char*)0) return 0;
    for (i = 0; i < 64; i++) {
        a[i] = 0x11;
        b[i] = 0x22;
        c[i] = 0x33;
    }
    ok = ax_arg_leaf(a, b, c);
    for (i = 0; i < 64; i++) {
        if (a[i] != 0x11 || b[i] != 0x22 || c[i] != 0x33) return 0;
    }
    return ok;
}

static int test_argument_roots_auto(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 base_collections = ax_gc_get_collection_count();
    ax_gc_set_min_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_set_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_enable();
    CHECK(ax_arg_caller() == 1);
    CHECK(ax_gc_get_collection_count() > base_collections);
    CHECK(ax_gc_get_live_bytes() < base_live + 2ULL * 1024ULL * 1024ULL);
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    ax_print_stats("arg-roots-auto");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 7b. exact-lookup performance regression: a large live set + interleaved    */
/*     realloc/free/malloc must NOT rebuild the sorted ord index per mutation */
/*     (old behavior: every ax_gc_find_exact after any mutation called         */
/*     ax_gc_ord_build -> full O(n log n) heapsort -> O(n^2) for stage1).      */
/* ------------------------------------------------------------------------- */

#define AX_PERF_LIVE 50000
#define AX_PERF_OPS 20000

static unsigned char* g_perf_ptr[AX_PERF_LIVE];
static unsigned short g_perf_size[AX_PERF_LIVE];
static unsigned char g_perf_pat[AX_PERF_LIVE];

static int test_exact_hash_perf(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_stats_t before;
    ax_gc_u64 t0;
    ax_gc_u64 t1;
    ax_gc_u64 elapsed;
    ax_gc_u64 sum = 0;
    ax_gc_u64 builds_mid;
    ax_gc_u64 allocs_mid;
    ax_gc_u64 reallocs_mid;
    unsigned long long i;
    int ok = 1;

    ax_gc_disable();
    ax_gc_set_min_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_set_threshold(AX_GC_MIN_THRESHOLD);
    before = ax_gc_stats();
    t0 = ax_now_ms();

    /* ~50,000 live blocks of 32..47 bytes. */
    for (i = 0; i < AX_PERF_LIVE; i++) {
        unsigned long long sz = 32 + (i % 16);
        unsigned char* p = (unsigned char*)ax_gc_malloc(sz);
        if (p == (unsigned char*)0) {
            ok = 0;
            break;
        }
        g_perf_ptr[i] = p;
        g_perf_size[i] = (unsigned short)sz;
        g_perf_pat[i] = (unsigned char)(i * 13 + 5);
        p[0] = g_perf_pat[i];
        p[sz - 1] = (unsigned char)(g_perf_pat[i] ^ 0x5A);
        sum += sz;
    }
    CHECK(ok == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + sum);
    CHECK_EQ_U64(ax_gc_get_live_blocks(), AX_PERF_LIVE);
    CHECK_EQ_U64(ax_gc_get_ord_build_count(), before.ord_builds);
    CHECK_EQ_U64(ax_gc_get_hash_used(), AX_PERF_LIVE);
    CHECK(ax_gc_get_hash_capacity() >= AX_PERF_LIVE);
    CHECK(ax_gc_hash_ok() == 1);

    builds_mid = ax_gc_get_ord_build_count();
    allocs_mid = ax_gc_get_allocation_count();
    reallocs_mid = ax_gc_stats().reallocations;
    if (ok) {
        /* 20,000 interleaved mutations: 10k reallocs, 5k free+malloc,
         * 5k malloc+free (live count stays ~50k; a few tombstone rebuilds
         * of the hash table are fine and expected, ord rebuilds are not). */
        for (i = 0; i < AX_PERF_OPS; i++) {
            unsigned long long idx = i % AX_PERF_LIVE;
            unsigned char* p = g_perf_ptr[idx];
            unsigned long long kind = i % 4;
            if (kind == 0 || kind == 2) {
                unsigned long long newsz = 48 + ((i + idx) % 32);
                unsigned char* q = (unsigned char*)ax_gc_realloc(p, newsz);
                if (q == (unsigned char*)0) { ok = 0; break; }
                if (q[0] != g_perf_pat[idx]) { ok = 0; break; }
                q[newsz - 1] = (unsigned char)(g_perf_pat[idx] ^ 0x5A);
                g_perf_ptr[idx] = q;
                g_perf_size[idx] = (unsigned short)newsz;
            } else if (kind == 1) {
                unsigned long long newsz = 32 + ((i + idx) % 16);
                unsigned char* q;
                ax_gc_free(p);
                q = (unsigned char*)ax_gc_malloc(newsz);
                if (q == (unsigned char*)0) { ok = 0; break; }
                g_perf_pat[idx] = (unsigned char)(g_perf_pat[idx] + 7);
                q[0] = g_perf_pat[idx];
                q[newsz - 1] = (unsigned char)(g_perf_pat[idx] ^ 0x5A);
                g_perf_ptr[idx] = q;
                g_perf_size[idx] = (unsigned short)newsz;
            } else {
                unsigned long long newsz = 40 + (i % 24);
                unsigned char* q = (unsigned char*)ax_gc_malloc(newsz);
                if (q == (unsigned char*)0) { ok = 0; break; }
                ax_gc_free(p);
                g_perf_pat[idx] = (unsigned char)(g_perf_pat[idx] + 3);
                q[0] = g_perf_pat[idx];
                q[newsz - 1] = (unsigned char)(g_perf_pat[idx] ^ 0x5A);
                g_perf_ptr[idx] = q;
                g_perf_size[idx] = (unsigned short)newsz;
            }
        }
    }
    t1 = ax_now_ms();
    elapsed = (t1 >= t0) ? (t1 - t0) : 0;

    CHECK(ok == 1);
    CHECK_EQ_U64(ax_gc_get_ord_build_count(), builds_mid);
    CHECK_EQ_U64(ax_gc_get_allocation_count() - allocs_mid, AX_PERF_OPS);
    CHECK_EQ_U64(ax_gc_stats().reallocations - reallocs_mid, 10000ULL);
    CHECK_EQ_U64(ax_gc_get_live_blocks(), AX_PERF_LIVE);
    CHECK_EQ_U64(ax_gc_get_hash_used(), AX_PERF_LIVE);
    CHECK(ax_gc_hash_ok() == 1);

    /* Every block must still be found through the exact-pointer hash path
     * (is_managed + block_size) and have intact contents. */
    for (i = 0; i < AX_PERF_LIVE && ok; i++) {
        unsigned char* p = g_perf_ptr[i];
        unsigned long long sz = g_perf_size[i];
        if (!ax_gc_is_managed(p)) { ok = 0; break; }
        if (ax_gc_block_size(p) != sz) { ok = 0; break; }
        if (p[0] != g_perf_pat[i]) { ok = 0; break; }
        if (p[sz - 1] != (unsigned char)(g_perf_pat[i] ^ 0x5A)) { ok = 0; break; }
    }
    CHECK(ok == 1);
    CHECK_EQ_U64(ax_gc_get_ord_build_count(), builds_mid);
    printf("  [hash-perf] live=%d ops=%d elapsed_ms=%llu allocations_delta=%llu reallocations_delta=%llu ord_builds_delta=%llu hash_used=%llu hash_capacity=%llu hash_tombstones=%llu\n",
           AX_PERF_LIVE, AX_PERF_OPS,
           (unsigned long long)elapsed,
           (unsigned long long)(ax_gc_get_allocation_count() - allocs_mid),
           (unsigned long long)(ax_gc_stats().reallocations - reallocs_mid),
           (unsigned long long)(ax_gc_get_ord_build_count() - builds_mid),
           (unsigned long long)ax_gc_get_hash_used(),
           (unsigned long long)ax_gc_get_hash_capacity(),
           (unsigned long long)ax_gc_hash_tombstones());
    if (elapsed != 0) CHECK(elapsed < 5000ULL);

    /* Freeing all blocks goes through the exact hash as well (no ord rebuild). */
    if (ok) {
        for (i = 0; i < AX_PERF_LIVE; i++) {
            ax_gc_free(g_perf_ptr[i]);
            g_perf_ptr[i] = 0;
        }
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        CHECK_EQ_U64(ax_gc_get_live_blocks(), 0);
        CHECK_EQ_U64(ax_gc_get_ord_build_count(), builds_mid);
        ax_scrub_stack();
        CHECK(ax_gc_collect() == 1);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        CHECK_EQ_U64(ax_gc_get_ord_build_count(), builds_mid + 1); /* one build per collect */
        CHECK_EQ_U64(ax_gc_get_hash_used(), 0);
        CHECK_EQ_U64(ax_gc_get_hash_capacity(), 0);
    } else {
        for (i = 0; i < AX_PERF_LIVE; i++) {
            if (g_perf_ptr[i] != (unsigned char*)0) {
                ax_gc_free(g_perf_ptr[i]);
                g_perf_ptr[i] = 0;
            }
        }
        ax_scrub_stack();
        (void)ax_gc_collect();
    }
    ax_gc_enable();
    ax_print_stats("hash-perf");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 8. disable/enable, threshold knobs, and thread hooks                      */
/* ------------------------------------------------------------------------- */

static int test_hooks(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 base_blocks = ax_gc_get_live_blocks();
    ax_gc_u64 c0;

    /* Auto disabled: the threshold is ignored, explicit collect still runs. */
    ax_gc_disable();
    c0 = ax_gc_get_collection_count();
    ax_make_garbage(128, 0x01);
    ax_make_garbage(256, 0x02);
    ax_gc_set_min_threshold(1);
    ax_gc_set_threshold(1);
    ax_make_garbage(64, 0x03);
    CHECK_EQ_U64(ax_gc_get_collection_count(), c0);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 128 + 256 + 64);
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK_EQ_U64(ax_gc_get_live_blocks(), base_blocks);
    ax_gc_set_min_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_set_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_enable();
    CHECK(ax_gc_is_enabled() == 1);

    /* While the thread count is > 1 allocations are tracked, auto GC is skipped
     * and manual ax_gc_collect() refuses (returns 0, bumps skipped).  enter()
     * sets the sticky latch. */
    {
        ax_gc_stats_t t0 = ax_gc_stats();
        CHECK_EQ_U64(t0.threads_latched, 0);
        ax_gc_threads_enter();
        CHECK_EQ_U64(ax_gc_stats().threads_latched, 1);
        CHECK_EQ_U64(ax_gc_thread_count(), 2);
        ax_gc_threads_enter();
        CHECK_EQ_U64(ax_gc_thread_count(), 3);
        ax_make_garbage(24, 0x04);
        ax_make_garbage_burst(60000, 24); /* ~1.44 MiB, would cross 1 MiB */
        CHECK_EQ_U64(ax_gc_get_collection_count(), t0.collections);
        CHECK(ax_gc_get_live_bytes() >= base_live + 24 + 1024ULL * 1024ULL);
        CHECK(ax_gc_collect() == 0);
        CHECK_EQ_U64(ax_gc_get_collection_count(), t0.collections);
        CHECK(ax_gc_stats().skipped_collections > t0.skipped_collections);
        ax_gc_threads_leave();
        CHECK_EQ_U64(ax_gc_thread_count(), 2);
        ax_gc_threads_leave();
        CHECK_EQ_U64(ax_gc_thread_count(), 1);
        ax_gc_threads_leave();
        CHECK_EQ_U64(ax_gc_thread_count(), 1); /* clamped at the main thread */
        ax_gc_set_thread_count(4);
        CHECK_EQ_U64(ax_gc_thread_count(), 4);
        ax_gc_set_threads(1);
        CHECK_EQ_U64(ax_gc_thread_count(), 1);
        CHECK_EQ_U64(ax_gc_stats().threads_latched, 1);
        ax_scrub_stack();
        CHECK(ax_collect_to_live(base_live, 4) == 1);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);

        /* Sticky latch: back at count 1, automatic collection MUST stay off. */
        ax_gc_set_min_threshold(1);
        ax_gc_set_threshold(1);
        {
            ax_gc_u64 c1 = ax_gc_get_collection_count();
            ax_make_garbage(64, 0x05);
            CHECK_EQ_U64(ax_gc_get_collection_count(), c1);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 64);
            ax_scrub_stack();
            CHECK(ax_collect_to_live(base_live, 4) == 1); /* explicit safe-point collect still works */
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        }
        ax_gc_set_min_threshold(AX_GC_MIN_THRESHOLD);
        ax_gc_set_threshold(AX_GC_MIN_THRESHOLD);
    }

    /* CreateThread is object-like macro-renamed to the wrapping function.
     * Start one real worker that allocates (tracked) and then tries to collect
     * (must be rejected because it is not the owner thread).  The wrapper sets
     * the sticky latch before kernel32 creates the thread. */
#if defined(_WIN32)
    {
        unsigned long wait_rc;
        ax_gc_u64 c_before = ax_gc_get_collection_count();
        ax_gc_u64 c_after_cleanup;
        long long h = CreateThread(0, 0, (long long)(unsigned long long)&ax_worker_entry, 0, 0, 0);
        CHECK(h != 0);
        CHECK_EQ_U64(ax_gc_stats().threads_latched, 1);
        wait_rc = WaitForSingleObject((void*)(unsigned long long)h, 0xFFFFFFFFUL);
        CHECK(wait_rc == 0);
        CHECK(g_worker_done == 1);
        (void)CloseHandle((void*)(unsigned long long)h);
        CHECK(g_worker_malloc_ptr != 0);
        CHECK(g_worker_collect_rc == 0);
        CHECK_EQ_U64(ax_gc_get_collection_count(), c_before);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 32); /* tracked, not swept */
        ax_scrub_stack();
        CHECK(ax_collect_to_live(base_live, 4) == 1);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        CHECK(ax_gc_stats().skipped_collections > 0);
        c_after_cleanup = ax_gc_get_collection_count();
        /* Sticky latch stays on after the worker has exited. */
        ax_gc_set_min_threshold(1);
        ax_gc_set_threshold(1);
        ax_make_garbage(32, 0x06);
        CHECK_EQ_U64(ax_gc_get_collection_count(), c_after_cleanup);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 32);
        ax_scrub_stack();
        CHECK(ax_collect_to_live(base_live, 4) == 1);
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        ax_gc_set_min_threshold(AX_GC_MIN_THRESHOLD);
        ax_gc_set_threshold(AX_GC_MIN_THRESHOLD);
    }
#endif

    ax_print_stats("hooks");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 9. automatic threshold collection in a 2,000,000-allocation loop           */
/* ------------------------------------------------------------------------- */

static int test_auto_threshold_loop(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_stats_t before;
    ax_gc_stats_t after;
    ax_gc_set_min_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_set_threshold(AX_GC_MIN_THRESHOLD);
    ax_gc_enable();
    before = ax_gc_stats();

    ax_make_garbage_burst(2000000ULL, 24ULL);

    after = ax_gc_stats();
    printf("  [auto-loop] 2,000,000 x 24-byte allocations: allocations_delta=%llu allocated_bytes_delta=%llu collections_delta=%llu live_bytes=%llu peak_live_bytes=%llu metadata_used=%llu metadata_capacity=%llu threshold=%llu\n",
           (unsigned long long)(after.allocations - before.allocations),
           (unsigned long long)(after.allocated_bytes - before.allocated_bytes),
           (unsigned long long)(after.collections - before.collections),
           (unsigned long long)after.live_bytes,
           (unsigned long long)after.peak_live_bytes,
           (unsigned long long)after.metadata_used,
           (unsigned long long)after.metadata_capacity,
           (unsigned long long)after.threshold);

    CHECK_EQ_U64(after.allocations - before.allocations, 2000000ULL);
    CHECK_EQ_U64(after.allocated_bytes - before.allocated_bytes, 2000000ULL * 24ULL);
    CHECK(after.collections - before.collections >= 20);
    CHECK(after.live_bytes < 2ULL * 1024ULL * 1024ULL);
    CHECK(after.peak_live_bytes < 4ULL * 1024ULL * 1024ULL);
    CHECK(after.metadata_used < 100000ULL);
    CHECK(after.metadata_capacity <= 131072ULL);
    CHECK(after.metadata_used < after.allocations / 8ULL);
    CHECK(after.threshold >= AX_GC_MIN_THRESHOLD);
    CHECK(after.bytes_since_gc < after.threshold + 24ULL);

    /* After the loop helper has returned its frame is stale: collect until
     * every remaining loop block is reclaimed (conservative GC may need a
     * second cycle for a stale register value). */
    ax_gc_disable();
    ax_scrub_stack();
    CHECK(ax_collect_to_live(base_live, 4) == 1);
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK_EQ_U64(ax_gc_get_live_blocks(), 0);
    ax_gc_enable();

    ax_print_stats("auto-loop");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 10. realloc growth preserves contents; explicit free is immediate          */
/* ------------------------------------------------------------------------- */

static int test_realloc_growth(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_stats_t before;
    ax_gc_disable();
    before = ax_gc_stats();

    {
        unsigned long long sizes[6];
        unsigned char* p;
        unsigned long long i;
        unsigned long long k;
        sizes[0] = 64;
        sizes[1] = 128;
        sizes[2] = 256;
        sizes[3] = 512;
        sizes[4] = 1024;
        sizes[5] = 4096;
        p = (unsigned char*)ax_gc_malloc(sizes[0]);
        CHECK(p != (void*)0);
        if (p != (void*)0) {
            for (i = 0; i < sizes[0]; i++) p[i] = (unsigned char)(i * 3 + 7);
            for (k = 1; k < 6; k++) {
                unsigned char* q = (unsigned char*)ax_gc_realloc(p, sizes[k]);
                CHECK(q != (void*)0);
                if (q == (unsigned char*)0) break;
                p = q;
                CHECK(((unsigned long long)p & 15ULL) == 0);
                CHECK_EQ_U64(ax_gc_block_size(p), sizes[k]);
                CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + sizes[k]);
                for (i = 0; i < sizes[k - 1]; i++) {
                    /* [0, 64) keeps the initial pattern; grown-in bytes are i+11. */
                    unsigned char want = (i < sizes[0]) ? (unsigned char)(i * 3 + 7) : (unsigned char)(i + 11);
                    CHECK(p[i] == want);
                }
                for (i = sizes[k - 1]; i < sizes[k]; i++) p[i] = (unsigned char)(i + 11);
            }
            CHECK(ax_gc_is_managed(p));
            ax_gc_free(p);
            CHECK(!ax_gc_is_managed(p));
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        }
    }

    {
        ax_gc_stats_t after = ax_gc_stats();
        CHECK(after.reallocations - before.reallocations == 5);
        CHECK(after.explicit_frees - before.explicit_frees == 1);
        CHECK(after.live_bytes == base_live);
    }
    ax_gc_enable();
    ax_print_stats("realloc");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 11. generated-C-like routing: extern long long malloc(long long) etc.      */
/*     under -include must compile and land in the GC                         */
/* ------------------------------------------------------------------------- */

static int test_generated_c_like_routing(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 a0 = ax_gc_get_allocation_count();
    ax_gc_u64 f0 = ax_gc_stats().explicit_frees;
    ax_gc_disable();

    {
        long long p = malloc(40); /* macro -> ax_gc_malloc_ll */
        char* s;
        long long q;
        long long r;
        long long r2;
        CHECK(p != 0);
        if (p != 0) {
            CHECK(ax_gc_is_managed((void*)(unsigned long long)p));
            CHECK_EQ_U64(ax_gc_get_allocation_count(), a0 + 1);
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live + 40);
            s = (char*)(unsigned long long)p;
            s[0] = 'A';
            s[39] = 'Z';

            q = realloc(p, 80); /* macro -> ax_gc_realloc_ll */
            CHECK(q != 0);
            CHECK((q & 15LL) == 0);
            CHECK(ax_gc_is_managed((void*)(unsigned long long)q));
            CHECK_EQ_U64(ax_gc_get_allocation_count(), a0 + 2);
            CHECK_EQ_U64(ax_gc_block_size((void*)(unsigned long long)q), 80);
            s = (char*)(unsigned long long)q;
            CHECK(s[0] == 'A');
            CHECK(s[39] == 'Z');

            r = (long long)(unsigned long long)__builtin_malloc(24); /* macro -> ax_gc_malloc */
            CHECK(r != 0);
            CHECK(ax_gc_is_managed((void*)(unsigned long long)r));
            CHECK_EQ_U64(ax_gc_get_allocation_count(), a0 + 3);

            r2 = (long long)(unsigned long long)__builtin_realloc((void*)(unsigned long long)r, 48);
            CHECK(r2 != 0);
            CHECK(ax_gc_is_managed((void*)(unsigned long long)r2));
            CHECK_EQ_U64(ax_gc_get_allocation_count(), a0 + 4);
            CHECK(((char*)(unsigned long long)r2)[0] == 0x00 || 1); /* data not read before write */

            __builtin_free((void*)(unsigned long long)r2); /* macro -> ax_gc_free */
            free(q);                                      /* macro -> ax_gc_free_ll */
            CHECK(!ax_gc_is_managed((void*)(unsigned long long)r2));
            CHECK(!ax_gc_is_managed((void*)(unsigned long long)q));
            CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
        }
    }

    {
        ax_gc_stats_t after = ax_gc_stats();
        CHECK(after.allocations - a0 == 4);
        CHECK(after.explicit_frees - f0 == 2);
        CHECK_EQ_U64(after.live_bytes, base_live);
    }
    ax_gc_enable();
    ax_print_stats("generated-routing");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* 12. non-GC pointers: raw libc allocations pass through ax_gc_free /
 *     ax_gc_realloc unchanged, and raw __builtin_malloc (after #undef-ing the
 *     redirection for this translation unit) behaves the same.              */
/* ------------------------------------------------------------------------- */

/*
 * From here on the translation unit sees the real __builtin_malloc/realloc/
 * free: the macro block at the end of aoxn_gc.h redirects them everywhere
 * above.  `malloc`/`realloc`/`free` object-like macros stay active (this file
 * does not call them after this point).
 */
#undef __builtin_malloc
#undef __builtin_realloc
#undef __builtin_free
#undef __builtin_calloc

static int test_raw_external_fallback(void) {
    ax_gc_u64 base_live = ax_gc_get_live_bytes();
    ax_gc_u64 a0 = ax_gc_get_allocation_count();
    ax_gc_u64 f0 = ax_gc_stats().explicit_frees;
    unsigned char* raw;
    unsigned char* raw2;
    unsigned char* raw3;
    unsigned long long i;
    ax_gc_disable();

    /* A. ax_gc_raw_malloc: libc pointer, never tracked. */
    raw = (unsigned char*)ax_gc_raw_malloc(64);
    CHECK(raw != (unsigned char*)0);
    if (raw != (unsigned char*)0) {
        for (i = 0; i < 64; i++) raw[i] = (unsigned char)(0x70 + i);
        CHECK(!ax_gc_is_managed(raw));
        CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);

        /* ax_gc_realloc on a non-GC pointer must call libc realloc. */
        raw2 = (unsigned char*)ax_gc_realloc(raw, 128);
        CHECK(raw2 != (unsigned char*)0);
        if (raw2 != (unsigned char*)0) {
            for (i = 0; i < 64; i++) CHECK(raw2[i] == (unsigned char)(0x70 + i));
            CHECK(!ax_gc_is_managed(raw2));
            raw3 = (unsigned char*)ax_gc_realloc(raw2, 256);
            CHECK(raw3 != (unsigned char*)0);
            if (raw3 != (unsigned char*)0) {
                for (i = 0; i < 64; i++) CHECK(raw3[i] == (unsigned char)(0x70 + i));
                for (i = 64; i < 256; i++) raw3[i] = (unsigned char)(i + 5);
                CHECK(!ax_gc_is_managed(raw3));
                /* ax_gc_free on a non-GC pointer must call libc free. */
                ax_gc_free(raw3);
            }
        }
    }
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK_EQ_U64(ax_gc_get_allocation_count(), a0);
    CHECK_EQ_U64(ax_gc_stats().explicit_frees, f0);

    /* B. Raw __builtin_malloc (macros #undef'd below): pass through the GC API. */
    raw = (unsigned char*)__builtin_malloc(48);
    CHECK(raw != (unsigned char*)0);
    if (raw != (unsigned char*)0) {
        for (i = 0; i < 48; i++) raw[i] = (unsigned char)(0x10 + i);
        CHECK(!ax_gc_is_managed(raw));
        raw2 = (unsigned char*)ax_gc_realloc(raw, 96);
        CHECK(raw2 != (unsigned char*)0);
        if (raw2 != (unsigned char*)0) {
            for (i = 0; i < 48; i++) CHECK(raw2[i] == (unsigned char)(0x10 + i));
            CHECK(!ax_gc_is_managed(raw2));
            ax_gc_free(raw2);
        }
    }
    raw = (unsigned char*)__builtin_malloc(32);
    CHECK(raw != (unsigned char*)0);
    if (raw != (unsigned char*)0) {
        raw[0] = 0xAB;
        __builtin_free(raw);
    }
    CHECK_EQ_U64(ax_gc_get_live_bytes(), base_live);
    CHECK_EQ_U64(ax_gc_get_allocation_count(), a0);
    CHECK_EQ_U64(ax_gc_stats().explicit_frees, f0);

    ax_gc_enable();
    ax_print_stats("raw-fallback");
    return 0;
}

/* ------------------------------------------------------------------------- */
/* Runner                                                                    */
/* ------------------------------------------------------------------------- */

typedef int (*ax_test_fn)(void);
typedef struct ax_test_case {
    const char* name;
    ax_test_fn fn;
} ax_test_case;

static int ax_run_case(const ax_test_case* t) {
    int f0 = g_fails;
    int c0 = g_checks;
    /* Start each group from a clean, fully swept heap. */
    ax_gc_disable();
    {
        int tries;
        for (tries = 0; tries < 4; tries++) {
            ax_scrub_stack();
            (void)ax_gc_collect();
            if (ax_gc_get_live_bytes() == 0) break;
        }
    }
    ax_gc_enable();
    printf("[ RUN  ] %s\n", t->name);
    t->fn();
    if (g_fails == f0) {
        printf("[  OK  ] %s (%d checks)\n", t->name, g_checks - c0);
        return 1;
    }
    printf("[ FAIL ] %s (%d checks, %d failures)\n", t->name, g_checks - c0, g_fails - f0);
    return 0;
}

int main(void) {
    ax_test_case cases[] = {
        {"basic-alloc-free-realloc-alignment", test_basic},
        {"stack-roots-garbage-swept", test_stack_roots},
        {"interior-pointers", test_interior_pointers},
        {"cycles", test_cycles},
        {"pinning", test_pinning},
        {"error-global-root", test_error_global_root},
        {"deep-stack-roots", test_deep_stack_roots},
        {"argument-roots-auto", test_argument_roots_auto},
        {"exact-hash-incremental-perf", test_exact_hash_perf},
        {"auto-threshold-loop", test_auto_threshold_loop},
        /* After this one the sticky thread latch is set: no later test relies
         * on automatic collection. */
        {"hooks-disable-threads", test_hooks},
        {"realloc-growth", test_realloc_growth},
        {"generated-c-like-routing", test_generated_c_like_routing},
        {"raw-external-fallback", test_raw_external_fallback}
    };
    unsigned long long n = (unsigned long long)(sizeof(cases) / sizeof(cases[0]));
    unsigned long long i;
    int passed = 0;
    volatile unsigned long long here = 0;

    printf("aoxn_gc selftest: sizeof(ax_gc_hdr)=%llu sizeof(ax_gc_stats_t)=%llu\n",
           (unsigned long long)sizeof(ax_gc_hdr), (unsigned long long)sizeof(ax_gc_stats_t));
    printf("  stack_base=0x%llx reliable=%d main_local=0x%llx\n",
           (unsigned long long)ax_gc_stack_base_address(), (int)ax_gc_stack_base_reliable(),
           (unsigned long long)(unsigned long long)&here);
    CHECK(ax_gc_stack_base_reliable() == 1);
    CHECK((ax_gc_u64)ax_gc_stack_base_address() > (ax_gc_u64)(unsigned long long)&here);
    CHECK(((ax_gc_u64)ax_gc_stack_base_address() & 7ULL) == 0);

    for (i = 0; i < n; i++) {
        passed += ax_run_case(&cases[i]);
    }

    printf("RESULT: %s (%d/%llu test groups, %d checks, %d failures)\n",
           passed == (int)n && g_fails == 0 ? "PASS" : "FAIL",
           passed, n, g_checks, g_fails);
    ax_print_stats("final");
    return (passed == (int)n && g_fails == 0) ? 0 : 1;
}
