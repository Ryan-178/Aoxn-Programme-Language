/*
 * gc_codegen_smoke.c -- generated-C-shaped smoke test for runtime/aoxn_gc.h
 *
 * Compiled with -include, exactly like Aoxn's unchanged emitted C:
 *
 *   E:/llvm/bin/clang.exe -O2 -Wall -Wextra -Werror \
 *       -include runtime/aoxn_gc.h runtime/gc_codegen_smoke.c -o smoke.exe
 *
 * The preamble below mirrors the order the Aoxn backend emits: extern
 * prototypes first (`long long malloc(long long)` etc.), then the error slot,
 * then helpers using __builtin_malloc/realloc/free and stdlib-style calls
 * through `long long` addresses.  No C headers.  Exit 0 = pass.
 */

extern long long malloc(long long size);
extern long long realloc(long long p, long long size);
extern void free(long long p);
extern long long CreateThread(long long sa, long long stack, long long start, long long param, long long flags, long long tid);
extern long long pthread_create(long long tid, long long attr, long long start, long long arg);
extern int printf(const char* fmt, ...);

/* emitted when the error slot / reflection is in use */
static long long ax_err_pending = 0;
static char* ax_err_msg = 0;

static int g_checks = 0;
static int g_fails = 0;
#define CHECK(cond) do { \
    g_checks++; \
    if (!(cond)) { g_fails++; printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); } \
} while (0)

static volatile int g_sink = 0;

/* A generated-C-style helper using the stdlib extern shape. */
static long long mk_string(long long n) {
    long long p = malloc(n);
    char* s = (char*)(unsigned long long)p;
    long long i;
    if (p == 0) return 0;
    for (i = 0; i < n; i++) s[i] = (char)('a' + (i % 26));
    s[n - 1] = 0;
    return p;
}

static long long grow_string(long long p, long long n) {
    return realloc(p, n);
}

/* __builtin_* forms the backend emits for its own runtime helpers. */
static long long builtin_alloc(long long n) {
    return (long long)(unsigned long long)__builtin_malloc((unsigned long long)n);
}

static long long builtin_resize(long long p, long long n) {
    return (long long)(unsigned long long)__builtin_realloc((void*)(unsigned long long)p, (unsigned long long)n);
}

static void builtin_release(long long p) {
    __builtin_free((void*)(unsigned long long)p);
}

/*
 * Error message lives only behind the ax_err_msg global.  The helpers keep
 * the pointer out of main's frame (at -O0 an inline fill loop would spill
 * its temporary pointer into main's stack slot); the scrub wipes dead helper
 * frames before the "root removed" collection.
 */
static long long g_err_addr = 0;

static __attribute__((noinline)) long long gen_error_message(long long n) {
    long long p = malloc(n);
    char* s = (char*)(unsigned long long)p;
    long long i;
    if (p == 0) return 0;
    for (i = 0; i < n - 1; i++) s[i] = (char)('A' + (i % 26));
    s[n - 1] = 0;
    g_err_addr = p;
    ax_err_msg = s;
    ax_err_pending = 1;
    return 1;
}

static __attribute__((noinline)) void clear_error_message(void) {
    ax_err_msg = 0;
    ax_err_pending = 0;
}

static __attribute__((noinline)) int err_addr_is_managed(void) {
    return ax_gc_is_managed_ll(g_err_addr) == 1 ? 1 : 0;
}

static __attribute__((noinline)) int err_addr_is_nonzero(void) {
    return g_err_addr != 0 ? 1 : 0;
}

static __attribute__((noinline)) int err_addr_is_unmanaged(void) {
    return ax_gc_is_managed_ll(g_err_addr) == 0 ? 1 : 0;
}

static __attribute__((noinline)) int err_msg_is_present(void) {
    if (ax_err_msg == 0) return 0;
    if (ax_err_msg[0] != 'A') return 0;
    if (ax_err_msg[31] != 'F') return 0;
    if (ax_err_msg[8191] != 0) return 0;
    return 1;
}

static __attribute__((noinline)) void scrub_dead_stack(void) {
    volatile unsigned char buf[8192];
    unsigned long long i;
    for (i = 0; i < (unsigned long long)sizeof(buf); i++) buf[i] = 0;
    g_sink = (int)buf[0] + (int)buf[sizeof(buf) - 1];
}

int main(void) {
    long long a0 = ax_gc_allocation_count();
    long long f0 = ax_gc_freed_bytes();
    long long p;
    long long q;
    long long r;

    /* stdlib-style long long malloc/realloc/free route into the GC. */
    p = mk_string(40);
    CHECK(p != 0);
    CHECK((p & 15LL) == 0);
    CHECK(ax_gc_is_managed_ll(p) == 1);
    CHECK(ax_gc_allocation_count() == a0 + 1);
    CHECK(ax_gc_live_bytes() == 40);

    q = grow_string(p, 80);
    p = 0; /* the old pointer is dead after realloc */
    CHECK(q != 0);
    CHECK(ax_gc_is_managed_ll(q) == 1);
    CHECK(ax_gc_allocation_count() == a0 + 2);
    CHECK(ax_gc_live_bytes() == 80);
    CHECK(((char*)(unsigned long long)q)[0] == 'a');
    CHECK(((char*)(unsigned long long)q)[39] == 0);
    CHECK(ax_gc_block_size_ll(q) == 80);

    /* Backend __builtin_malloc / __builtin_realloc / __builtin_free route too. */
    r = builtin_alloc(24);
    CHECK(r != 0);
    CHECK(ax_gc_is_managed_ll(r) == 1);
    CHECK(ax_gc_allocation_count() == a0 + 3);
    r = builtin_resize(r, 48);
    CHECK(r != 0);
    CHECK(ax_gc_is_managed_ll(r) == 1);
    CHECK(ax_gc_block_size_ll(r) == 48);
    CHECK(ax_gc_allocation_count() == a0 + 4);
    builtin_release(r);
    CHECK(ax_gc_is_managed_ll(r) == 0);
    r = 0;
    free(q);
    CHECK(ax_gc_is_managed_ll(q) == 0);
    q = 0;
    CHECK(ax_gc_live_bytes() == 0);

    /* The generated `static char* ax_err_msg = 0;` is the scanned global root.
     * 8 KiB is larger than any freed chunk above, so this block cannot reuse
     * an address that a stale callee-saved register still happens to hold
     * (conservative GC may retain such a false positive); the test is about
     * the global root, not allocator address reuse. */
    CHECK(gen_error_message(8192) == 1);
    CHECK(err_addr_is_nonzero() == 1);
    CHECK(err_addr_is_managed() == 1);
    CHECK(ax_err_pending == 1);
    CHECK(ax_gc_live_bytes() == 8192);
    CHECK(ax_gc_collect_ll() == 1);
    CHECK(ax_gc_live_bytes() == 8192);
    CHECK(err_msg_is_present() == 1);
    clear_error_message();
    scrub_dead_stack();
    CHECK(ax_err_pending == 0);
    CHECK(ax_gc_collect_ll() == 1);
    CHECK(ax_gc_live_bytes() == 0);
    CHECK(err_addr_is_unmanaged() == 1);

    /* Aoxn-safe getters return long long and agree with the counters. */
    CHECK(ax_gc_allocation_count() == a0 + 5);
    CHECK(ax_gc_collection_count() >= 2);
    CHECK(ax_gc_freed_bytes() - f0 >= 80 + 48 + 8192);
    CHECK(ax_gc_peak_live_bytes() >= 8192);
    CHECK(ax_gc_threshold_bytes() >= 0);
    CHECK(ax_gc_live_blocks() == 0);
    CHECK(ax_gc_metadata_used() >= 1);
    CHECK(ax_gc_threads_latched() == 0);

    printf("RESULT: %s (%d checks, %d failures)\n", g_fails == 0 ? "PASS" : "FAIL", g_checks, g_fails);
    printf("  smoke stats: allocations=%lld collections=%lld live_bytes=%lld allocated_bytes=%lld freed_bytes=%lld peak_live_bytes=%lld threshold=%lld\n",
           ax_gc_allocation_count(), ax_gc_collection_count(), ax_gc_live_bytes(),
           ax_gc_allocated_bytes(), ax_gc_freed_bytes(), ax_gc_peak_live_bytes(), ax_gc_threshold_bytes());
    return g_fails == 0 ? 0 : 1;
}
