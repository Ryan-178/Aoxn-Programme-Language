# Aoxn GC runtime (`runtime/aoxn_gc.h`)

Header-only conservative mark-sweep GC for the unchanged C emitted by the Aoxn
backend.  No C standard headers, no external libraries, no compiler changes.

| file | purpose |
|---|---|
| `aoxn_gc.h` | the runtime + macro redirection block (include via `-include`) |
| `gc_selftest.c` | 14 test groups / 2872 checks, compiled at `-O0`, `-O2`, `-O3` (includes the exact-hash performance regression) |
| `gc_codegen_smoke.c` | generated-C-shaped smoke test (`extern long long malloc(long long)`, `__builtin_*`, `ax_err_msg`, reuse of both allocators) |

## Use

```powershell
# E:/llvm/bin/clang.exe (clang 23.1.2, x86_64-pc-windows-msvc)
clang -O2 -Wall -Wextra -Werror -include runtime/aoxn_gc.h source.c -o program.exe
```

`-include` puts the header before the generated C, so the macro block at its
end rewrites the generated extern prototypes and all allocation calls:

* `__builtin_malloc`, `__builtin_realloc`, `__builtin_free`, `__builtin_calloc`
* `malloc`, `realloc`, `free`, `calloc` (the stdlib's `extern def`s; `long long`
  signatures)
* `ax_err_msg` -> `ax_gc_err_msg` (the scanned error-message global root)
* `CreateThread`, `pthread_create` -> wrappers that set the sticky auto-GC latch
  before calling the real OS API

Nothing else in the emitted C has to change.  The real libc allocation APIs
used inside the runtime are the `__builtin_*` forms in code above the macro
block; `ax_gc_raw_malloc/realloc/free` are explicit raw-libc escape hatches.

## Memory model

* 32-byte header immediately before a 16-byte aligned payload; the raw libc
  allocation is over-allocated by up to 15 bytes so payload alignment does not
  depend on the libc's alignment.  Header: `magic`, `size`, `meta index`,
  reserved flags.  Metadata: payload, raw, size, free-list link, flags.
* Metadata table grows by doubling; swept/freed slots are recycled from a
  free list (`metadata_used` stays at the high-water mark, not total allocs).
* **Exact-pointer hash table.**  `ax_gc_find_exact()` (used by
  `ax_gc_realloc`, `ax_gc_free`, `ax_gc_is_managed`, pin/root-introspection and
  the `_ll` wrappers) is an open-addressing hash table `payload -> metadata
  slot + 1`, maintained incrementally on malloc (insert), realloc (delete old
  key + insert new key when the payload moves), free (delete) and sweep
  (delete).  Deletes leave tombstones; the table is rebuilt when
  `(used + tombstones + 1)` reaches ~70% load (rehash drops tombstones) and is
  cleaned/freed after a sweep (`hash_used`, `hash_capacity`,
  `hash_tombstones`, `hash_ok`).  An old version called the sorted-index build
  from `ax_gc_find_exact()`, turning every realloc/free into an O(n log n)
  heapsort -- O(n^2) for a build with tens of thousands of live blocks.
  `ax_gc_find_exact()` NEVER touches the sorted index; only OOM growth
  (`hash_ok == 0`) falls back to a linear metadata scan.
* Roots: current native stack (anchor in the collector up to the OS stack top
  recorded by an `__attribute__((used, constructor))` initializer), 512-byte
  16-byte-aligned `_setjmp` buffer, `ax_err_msg` global, explicit root array,
  pinned blocks.  Stack and payload scans are **byte-stride**; every 8-byte
  word candidate is range-filtered then looked up with binary search in the
  **sorted live-payload index**; interior pointers are resolved to their
  block.  The sorted index is only for interior marking/query and is rebuilt
  at most once per collection (`ord_builds` counts actual O(n log n) builds);
  mutations only set `ord_dirty`.
* Marking is iterative (worklist of metadata indices, no recursion); sweep
  frees unmarked non-pinned blocks via the real libc free.
* Auto collection runs at the top of `ax_gc_malloc` (and `ax_gc_calloc` through
  it) when `bytes_since_gc >= threshold`; after a sweep the threshold is
  `max(2 * live_bytes, AX_GC_MIN_THRESHOLD)` (1 MiB by default).  Realloc never
  triggers a collection itself.  `ax_gc_collect()` is the explicit safe-point
  collection; `ax_gc_disable()/enable()` only toggles the automatic trigger.
* Pinning: `ax_gc_pin` / `ax_gc_pin_ll` (exact or interior) makes a block an
  immortal root; pinned payloads are scanned, so children survive too.  Explicit
  `ax_gc_free` of a pinned block still frees it.
* `ax_gc_free(p)` uses exact payload membership in the metadata table only
  (never reads `p-32`, never resolves interior -> base); anything else goes to
  real libc `free`.  `realloc(NULL, n)` allocates, `realloc(p, 0)` frees and
  returns NULL, failure leaves `p` untouched; `malloc(0)` returns NULL.

## Threading boundary

This is a **single-owner conservative GC**, not a stop-the-world collector.

1. **Sticky latch.** `CreateThread` / `pthread_create` calls (macro-renamed to
   `ax_gc_CreateThread` / `ax_gc_pthread_create`) set `ax_gc_threads_ever = 1`
   before the real API is called.  The latch never clears: automatic
   collection stays off for the rest of the run.  `ax_gc_threads_enter()` and
   `ax_gc_set_thread_count(n > 1)` also set it.
2. **Owner-thread id.**  The constructor records the thread id of the thread
   that ran it (Windows `GetCurrentThreadId`; Linux/macOS `pthread_self`).
   `ax_gc_collect()` returns 0 and bumps `skipped_collections` unless the
   current thread is the owner.  If no thread id can be obtained the collector
   refuses to sweep (safe degradation).
3. **Cooperative count.**  `ax_gc_threads_enter/leave` (or
   `ax_gc_set_thread_count`) track live workers; while the count is > 1 both
   automatic and explicit collection refuse to run.  The creation wrappers do
   NOT change the count (no thread-start trampoline); the integration must
   call enter/leave around a worker, or ensure all workers are joined before
   the owner calls `ax_gc_collect()` at a quiescent safe point.
4. **Allocator metadata spinlock.**  `ax_gc_lock_word` (`__atomic_exchange_n`
   / `__atomic_store_n`) serializes malloc/realloc/free, pin/root operations,
   introspection, stats snapshots, toggles and collection.  Concurrent
   worker `malloc`/`free` is therefore safe while auto-GC is latched off.  It
   is not reentrant, not usable from signal handlers, and does not make it
   safe to *collect* while a worker is live.  Worker stacks/registers are never
   scanned; the lock only protects metadata.

Allocations/frees from workers are tracked normally.  After joining, the owner
may call `ax_gc_collect()` explicitly to reclaim accumulated garbage; automatic
collection does not resume.  Fibers / user-level stack switching are not
supported.  Threads created without the wrapped entry points (or foreign/Rust
threads) are not counted; the owner-id check still refuses their collections,
and auto collection is not latched off unless enter() or a wrapper was used.

## Aoxn-callable API (`long long` / `void` signatures)

Aoxn `int` is C `long long`, so anything an Aoxn `extern def` declares must
have `long long` parameters/return (or `void`).  These are all non-static:

```
ax_gc_malloc_ll(n), ax_gc_realloc_ll(p,n), ax_gc_free_ll(p)
ax_gc_collect() / ax_gc_collect_ll()        -> 1 swept, 0 skipped
ax_gc_live_bytes(), ax_gc_live_blocks()
ax_gc_allocated_bytes(), ax_gc_freed_bytes(), ax_gc_peak_live_bytes()
ax_gc_allocation_count(), ax_gc_collection_count(), ax_gc_skipped_collections()
ax_gc_threshold_bytes(), ax_gc_min_threshold_bytes(), ax_gc_bytes_since_gc()
ax_gc_pinned_blocks(), ax_gc_metadata_used(), ax_gc_metadata_capacity()
ax_gc_hash_used(), ax_gc_hash_capacity(), ax_gc_hash_tombstones(), ax_gc_hash_ok()
ax_gc_ord_build_count()
ax_gc_disable(), ax_gc_enable(), ax_gc_is_enabled()
ax_gc_threads_enter(), ax_gc_threads_leave(), ax_gc_set_thread_count(n)
ax_gc_thread_count(), ax_gc_threads_latched(), ax_gc_owner_thread_id()
ax_gc_pin_ll(p), ax_gc_unpin_ll(p), ax_gc_is_pinned_ll(p)
ax_gc_root_add_ll(p), ax_gc_root_remove_ll(p)
ax_gc_is_managed_ll(p), ax_gc_owns_ll(p), ax_gc_block_size_ll(p)
ax_gc_set_min_threshold(n), ax_gc_set_threshold(n), ax_gc_set_threads(n)
ax_gc_stack_base_address(), ax_gc_stack_base_reliable()
```

The C-facing API additionally has `void*` / `ax_gc_u64` allocators
(`ax_gc_malloc/realloc/calloc/free`, `ax_gc_pin/unpin/is_pinned`,
`ax_gc_root_add/remove`, `ax_gc_is_managed/owns/block_size`), getters
`ax_gc_get_*`, and `ax_gc_stats_t ax_gc_stats(void)`.  Do not declare these
`unsigned long long`/`int`-returning C names from Aoxn `extern def`s.

## Known limitations

* Conservative retention: a stale pointer-sized value in a scanned stack slot
  or callee-saved register may keep a dead block alive longer (observed in the
  interior-chain test at -O3: one 64 KiB block stayed live after the root was
  removed).  Tests scrub dead stack frames from the caller frame (the
  `ax_collect_to_live` helper retries a few collections) and, where a stale
  value can persist across retries, assert the live set is bounded and then
  clean up explicitly.  The selftest uses distinct block sizes so stale
  register values cannot alias new allocations.  This is a safety property,
  not a bug.  The collector is `noinline` so its own payload-walk registers
  cannot leak into a caller's callee-saved state, and the `_setjmp` capture
  runs before any payload walk inside the collector.
* No GC-block tombstones: a stale pointer to a block already reclaimed by a
  sweep is a use-after-free/double-free (same as libc).  `ax_gc_free` only
  matches live exact payloads; an interior pointer passed to `free`/`realloc`
  is undefined.  (The hash table's tombstones are metadata buckets, not freed
  payloads.)
* Raw libc memory (OS callbacks, foreign structs) is not scanned.  Keep a
  pointer in an explicit root or pin the block.  Pointers in other static C
  variables are invisible too (only `ax_err_msg` + the root array are scanned;
  C unrelated static data are not).
* `_setjmp` must exist and its jmp buffer must fit 512 bytes (MSVC x64: 256;
  glibc x86_64: 200; Darwin arm64: 200-ish).  `-DAX_GC_NO_SETJMP=1` skips
  register capture (roots held only in callee-saved registers may be missed).
* Stack top is OS-queried in the constructor: Windows x64 TEB
  `NT_TIB.StackBase` (no import); Windows ARM64 `GetCurrentThreadStackLimits`;
  Linux `__libc_stack_end` (weak) then weak `pthread_getattr_np` (on pre-2.34
  glibc without `-lpthread` it may be unavailable -> no sweeps); macOS
  `pthread_get_stackaddr_np`.  Owner id is `GetCurrentThreadId` on Windows and
  weak `pthread_self` on Linux/macOS.  Unsupported/exotic targets degrade to
  "allocates but never collects" rather than risking a missed root.
* `CreateThread` / `pthread_create` are object-like macros, like
  `malloc/free/realloc`; a user Aoxn function with exactly those C names would
  also be renamed (stdlib's extern declarations use these names).  Aoxn's
  `RUNTIME_NAMES` now reserves `malloc`/`free`/`realloc`/`calloc` and
  `CreateThread`/`pthread_create`; user identifiers with those names get the
  `_ax` suffix, while extern declarations keep the C names the macros wrap.
* No compaction (non-moving), no finalizers, no weak references.
* `AX_GC_MAX_ALLOC_BYTES` default 2^48; n==0 -> NULL; `long long` negative ->
  NULL/0; `calloc` overflow rejected; `ax_gc_malloc_ll`/`free_ll` take signed
  64-bit addresses (negative/large fail cleanly or go to libc as an ordinary
  invalid free).

## Self-test evidence (Windows x64, clang 23.1.2, 2026-12-27)

Commands used from the repo root, logs in `E:/ailanguage-bench/gc-runtime-logs`:

```
E:/llvm/bin/clang.exe -O0 -std=gnu11 -Wall -Wextra -Werror -include runtime/aoxn_gc.h runtime/gc_selftest.c -o gc_selftest_0.exe
E:/llvm/bin/clang.exe -O2 ... (same)   E:/llvm/bin/clang.exe -O3 ... (same)
E:/llvm/bin/clang.exe -O{0,2,3} ... runtime/gc_codegen_smoke.c
clang --target={x86_64-unknown-linux-gnu,aarch64-unknown-linux-gnu,x86_64-apple-macos11,arm64-apple-macos11,aarch64-pc-windows-msvc} -O2 -std=gnu11 -Wall -Wextra -Werror -include runtime/aoxn_gc.h -c runtime/gc_selftest.c -o probe.o
```

* selftest: **PASS 14/14 groups, 2872 checks, 0 failures at -O0, -O2 and -O3**
  (final-run elapsed ~7.7s / 5.0s / 4.1s; run-to-run variance is a few seconds).
* smoke: **PASS 42 checks at -O0/-O2/-O3**.
* cross-target: all five target triples compile the header+selftest with
  `-Wall -Wextra -Werror` (syntax/object only; no Linux/macOS runtime execution
  was possible on this Windows host).
* **exact-hash performance regression** (new group): 50,000 live blocks
  (32..47 bytes) + 20,000 interleaved mutations (10k reallocs, 5k free+malloc,
  5k malloc+free): **elapsed 32 ms / 63 ms / 47 ms at -O0 / -O2 / -O3** in the
  final run (roughly 30-110 ms across runs);
  `allocations_delta=20,000`, `reallocations_delta=10,000`,
  **`ord_builds_delta=0`** (no sorted-index rebuild from any exact lookup),
  `hash_used=50,000`, `hash_capacity=131,072`, ~10.7k-11.9k tombstones at the end;
  all 50,000 blocks verified by `ax_gc_is_managed`/`ax_gc_block_size`/contents,
  then freed through `ax_gc_free` (still `ord_builds_delta=0`), and the one
  final collect rebuilds the sorted index exactly once.
* `-O3` auto-loop: 2,000,000 x 24-byte allocations => 48,000,000 bytes
  allocated, 45 collections, end `live_bytes=813,720` (bounded near 1 MiB),
  metadata high-water `50,001` slots (65,536 capacity; already raised by the
  preceding 50k-live perf group) instead of 2,000,000 slots; after cleanup
  live bytes = 0.  (Run before the perf group existed: high-water 43,691,
  peak 1,048,584.)
* `-O3` argument-roots auto test: 70,103 allocations, 33 collections, peak
  `1,048,584`, live 0 after the join/safe-point collect.
* `-O3` final stats: allocations=2,200,120, reallocations=10,009, explicit
  frees=60,075, swept blocks=2,130,036, collections=91, skipped=2,
  live blocks/bytes=0, allocated bytes=54,246,772, freed bytes=53,854,684,
  peak=2,260,031 (perf group's 50k live included), threshold=1,048,576,
  metadata_used=60,001, capacity=65,536, ord_builds=95, threads_latched=1.
* Multi-thread stress probe (logs only, Windows): 4 workers x 50,000
  malloc/free = 200,000 allocations concurrently through the metadata lock;
  after join live=0, one explicit owner collect, no failures (~0.52s).

A generated-C-shaped test is in `gc_codegen_smoke.c`; the selftest itself also
starts with the generated declarations (`long long malloc(long long)`,
`realloc`, `free`, `CreateThread`, `pthread_create`, `static char* ax_err_msg
= 0;`) and exercises both stdlib extern calls and `__builtin_*` calls.
