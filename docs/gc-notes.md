# Memory management and A3 — automatic GC + the opt-in arena

Status: **A3 is closed for ordinary single-threaded programs built by the Rust
compiler** (unreleased, 2026-12-27; boundaries in §3). `aoxn run`, `aoxn build`
and `aoxn test` now compile the byte-unchanged generated C with a header-only
conservative mark-sweep GC (`runtime/aoxn_gc.h`) injected via clang
`-include`, so unreachable strings, containers and cycles are reclaimed
automatically; `AOXN_NO_GC=1` opts out. The collector is conservative and
non-moving, scans only the owner thread's stack/registers and other declared
roots, and does not cover `aoxn c` + manual clang, selfhost-built binaries or
multi-threaded automatic collection. `stdlib/arena` remains available as an
opt-in deterministic region allocator (§4). "A3 closed" is **not** a claim that
every byte is fully managed.

Files (automatic GC): `runtime/aoxn_gc.h` (new; header-only runtime),
`runtime/README.md`, `runtime/gc_selftest.c` and `runtime/gc_codegen_smoke.c`
(runtime design and standalone evidence), `src/gc_runtime.rs` (new; embedding,
materialisation, switches), `src/codegen_c.rs` (`-include` injection in
`generate_to_object`), `src/main.rs` (cache key), `src/lib.rs` (module), and
`tests/gc_auto.rs` (automatic-GC evidence). `stdlib/arena.ax` and `tests/gc.rs`
from the arena change are unchanged.

**The emitted C text is unchanged.** The header is injected at compile time, so
`aoxn c`, `c_emitter_parity`, and the selfhost fixed-point C/object comparisons
stay byte-exact.

---

## 1. Automatic GC: how it is wired in

### Compile-time injection (Rust compiler only)

`runtime/aoxn_gc.h` is embedded in the compiler binary (`src/gc_runtime.rs`,
`include_str!`), written to a content-addressed file in the OS temp directory
(`aoxn-gc-runtime/aoxn_gc_<fnv64>.h`, written to a private temp file and
renamed), and passed to clang in `src/codegen_c.rs::generate_to_object` as
`-include <path>`. An installed compiler therefore needs no runtime sidecar
file, and a rebuilt runtime gets a new hash/path.

- `aoxn run`, `aoxn build` and `aoxn test` (everything that compiles through
  the Rust compiler's clang call) get GC by default.
- `AOXN_NO_GC=1` disables injection and restores the old malloc/free behaviour.
  `AOXN_GC_RUNTIME=<path>` uses an alternate existing header (development).
  Both raw env values are hashed into the executable cache key
  (`src/main.rs::cache_key`), so changing either misses the cache.
- `aoxn c` only prints the generated C, and a manual `clang` invocation on that
  C has no header; the selfhost CLI/driver emits and compiles its own C and
  does not inject it either. Those builds stay GC-free and fixed-point
  compatible.
- The header needs no C standard headers; it uses compiler builtins
  (`__builtin_malloc` etc.) plus libc symbols the generated C already links
  (`_setjmp`, etc.). The macro block is at the END of the header and rewrites
  the generated `extern` prototypes and calls that follow it.

### Allocation coverage

The macro block redirects `malloc`, `realloc`, `free`, `calloc` (the stdlib's
`long long` externs) and `__builtin_malloc` / `__builtin_realloc` /
`__builtin_free` / `__builtin_calloc` to the collector. That covers generated
code helpers (`+`, f-strings, `str()`, `s[i]`, slices, `dict`/`set`/enum/`Any`/
trait boxes, closure environments, generator frames, reflection boxes/error
strings) and the 283 `malloc`/`realloc`/`free` sites in the stdlib (`Vec`,
`TVec`, `StrBuf`, JSON, UI state, arena chunks, ...). `ax_err_msg` is renamed to
`ax_gc_err_msg` so the collector can scan the error slot; `CreateThread` /
`pthread_create` are renamed to wrappers (§2).

`ax_gc_raw_malloc` / `ax_gc_raw_realloc` / `ax_gc_raw_free` are explicit
raw-libc escape hatches (used inside the runtime and its tests). An allocation
that comes from real libc elsewhere (foreign libraries, the macOS HTTP Rust
bridge's `leak_bytes`, ...) is not a GC block and is not reclaimed by the
collector.

### Runtime design

- **Block layout.** A 32-byte header sits immediately before a 16-byte-aligned
  payload: `[ raw ... pad ][ magic | size | metadata index | flags ][ payload ]`.
  libc only sees the raw allocation; a metadata table records payload/raw/size/
  flags, grows by doubling and recycles swept slots through a free list.
- **Roots.** The owner thread's native stack (from a collector local to the OS
  stack top recorded by a constructor: Windows x64 TEB `NT_TIB.StackBase`,
  Linux `__libc_stack_end` then weak `pthread_getattr_np`, macOS
  `pthread_get_stackaddr_np`), callee-saved registers captured with `_setjmp`
  in a 512-byte buffer, the generated C's global error slot `ax_err_msg`
  (renamed `ax_gc_err_msg`), an explicit root array (`ax_gc_root_add/remove`),
  and pinned blocks (`ax_gc_pin/unpin`; pinned blocks are immortal roots and
  their children survive). Marked payloads are scanned too.
- **Byte-stride scanning.** Stack, register and payload buffers are scanned at
  byte stride — Aoxn's raw `store_i64` is an unaligned `memcpy`, so a pointer
  can sit at any byte offset. Each 8-byte candidate is range-filtered, then
  looked up in an index of live payload ranges. Exact and **interior** pointers
  resolve to their block, so `as_ptr` substring/interior pointers, arena and
  JSON interior strings and FFI interior addresses found in scanned memory
  keep the block alive.
- **Mark-sweep.** Marking is iterative (worklist, no recursion). Unmarked
  non-pinned blocks are returned to the real libc allocator; there is no
  moving/compaction, so live pointers never change.
- **When it runs.** Automatic collection happens at the top of `ax_gc_malloc`
  (and `ax_gc_calloc`, which reaches it) when payload bytes allocated since the
  last sweep reach the threshold; after a sweep the threshold becomes
  `max(2 * live_bytes, AX_GC_MIN_THRESHOLD)` (1 MiB default). `realloc` never
  triggers a collection itself (growth is counted; the next allocation or an
  explicit call handles it). `ax_gc_collect()` runs an explicit collection at a
  safe point; `ax_gc_disable()`/`enable()` toggle only the automatic trigger.
  `ax_gc_stats()` and getters expose live/allocated/freed/peak bytes,
  allocation/collection/skipped counts, threshold and metadata use.
- **`free` / `realloc`.** `ax_gc_free(p)` matches only the exact payload address
  of a live GC block and releases it immediately; any other pointer is passed
  to the real libc `free`. `realloc(NULL, n)` allocates, `realloc(p, 0)` frees
  and returns NULL, and failure leaves `p` untouched. Freeing/reallocating an
  interior pointer is undefined, exactly as with libc. `malloc(0)` returns
  NULL.

### What is reclaimed now

In a GC-enabled single-threaded Rust-built program, a block is no longer tied
to process exit or an explicit free: once no scanned root reaches it, it is
eligible for the next sweep. That includes strings from `+`, f-strings/format
helpers, `str()`, `s[i]`, `s[a:b]`, `str_sub`, `read_file` and path/JSON/UI
helpers; `dict`/`set`/enum/`Any` handles and their growth arrays; closure
environments, generator frames, trait boxes, `ReflectValue` boxes; `Vec`/
`TVec`/`StrBuf`/`VecVec` buffers, JSON DOMs, UI state and the other stdlib
allocations; and **cycles** (an enum that keeps a dict that keeps the enum,
etc.) — mark-sweep does not care about reference counts. Reachable values stay
reachable for exactly as long as a scanned root can find them. Explicit
`free`/`vec_free`/`tvec_free`/`Arena.close`/`with` cleanup still work and
release deterministically; value semantics, aliasing and mutation are
unchanged.

### Runtime API for tests and systems code

The header exports Aoxn-callable `long long`/`void` functions (declare with
`extern def`; Aoxn `int` is C `long long`): `ax_gc_collect()` (1 = swept,
0 = skipped), `ax_gc_live_bytes()`, `ax_gc_live_blocks()`,
`ax_gc_allocated_bytes()`, `ax_gc_freed_bytes()`, `ax_gc_peak_live_bytes()`,
`ax_gc_allocation_count()`, `ax_gc_collection_count()`,
`ax_gc_skipped_collections()`, `ax_gc_threshold_bytes()`,
`ax_gc_disable()/enable()/is_enabled()`, `ax_gc_pin_ll/unpin_ll/is_pinned_ll`,
`ax_gc_root_add_ll/remove_ll`, `ax_gc_threads_enter/leave`,
`ax_gc_set_thread_count(n)`, `ax_gc_threads_latched()`, stats getters, and
more. `runtime/README.md` lists the full Aoxn-safe surface and the C-facing
`void*`/`ax_gc_u64` API (do not declare the C-facing pointer names as Aoxn
`extern def`s).

## 2. Threading boundary — single-owner, sticky latch

The collector is **not** stop-the-world. It scans only the thread that calls it
and cannot inspect another thread's stack or registers, so it must never sweep
while workers are live. Three mechanisms keep this sound:

1. **Sticky latch.** The header's object-like macros rename generated
   `CreateThread`/`pthread_create` declarations and calls to
   `ax_gc_CreateThread`/`ax_gc_pthread_create`, wrappers that set
   `ax_gc_threads_ever = 1` before forwarding to the OS. Once set, automatic
   collection stays off for the rest of the run. `ax_gc_threads_enter()` and
   `ax_gc_set_thread_count(n > 1)` also set the latch.
2. **Owner thread.** A constructor records the thread id that ran it; an
   explicit `ax_gc_collect()` returns 0 and bumps `skipped_collections` unless
   it is called on the owner. Foreign/Rust threads are rejected by the same
   check. If no thread id or a reliable stack top can be obtained, the
   collector refuses to sweep (safe degradation).
3. **Cooperative count.** `ax_gc_threads_enter()/leave()` (or
   `ax_gc_set_thread_count`) track live workers for code that can bracket them;
   while the count is > 1, both automatic and explicit collection refuse to
   run. The thread-creation wrappers do not change the count (there is no
   start trampoline), so an integration that wants collections rejected while a
   worker lives must call enter/leave itself — or simply join all workers
   first.

Worker allocations are still tracked (headers, metadata, stats) and are safe:
an internal atomic spinlock serializes malloc/realloc/free, pin/root and
collection metadata. That lock is not reentrant, not for signal handlers, and
does not make it safe to collect while a worker is live. After workers are
joined (count back to 1), the owner may call `ax_gc_collect()` explicitly to
reclaim accumulated garbage; automatic collection never resumes, even then.
Foreign/Rust threads that bypass the wrappers are not counted: their
allocations are tracked, their explicit collects are rejected, and auto-GC is
not latched off unless enter()/a wrapper was used — so a program that starts a
raw foreign thread and keeps allocating on the owner must latch GC off itself.
Fibers / user-level stack switching are unsupported.

## 3. Status and boundaries

**A3 is closed for ordinary single-threaded programs built by the Rust
compiler** (`aoxn run`/`build`/`test`): automatic reclamation now covers the
ordinary strings, containers and helper allocations those programs create,
cycles included, with no manual free and no arena needed. The guarantee is
bounded by the rules below; it is not "all memory is fully managed" and it is
not a memory-safety guarantee.

### What is *not* covered / honest limits

- **Conservative, non-moving, not prompt.** A stale pointer-sized value in a
  scanned stack slot or callee-saved register may keep a dead block alive
  longer (false retention — safe, but it can make a loop's footprint exceed
  its live set). There is no compaction. Reclamation happens at collection
  points (allocation threshold or explicit `ax_gc_collect()`), not at last use.
- **Only scanned memory is a root.** Scanned: the owner thread's native stack,
  callee-saved registers captured by `_setjmp`, `ax_err_msg`, the explicit root
  array, pinned blocks, and the payloads of marked blocks. Pointers hidden in
  raw libc/foreign memory, Rust state, OS callback structures, non-scanned C
  statics, or another thread's stack are invisible: keep a scanned reference or
  use `ax_gc_pin_ll` / `ax_gc_root_add_ll`. `as_ptr`, `store_i64` and
  `addr_of` do **not** pin or root; storing a pointer at an unaligned offset is
  found by byte-stride scanning, but an encoded/bit-packed/XORed pointer is
  not. A stale pointer (or a non-pointer integer that looks like one) may
  cause false retention.
- **FFI ownership.** Aoxn `malloc` pointers are GC blocks with a hidden header.
  Foreign code must **not** pass them to libc `free`/`realloc` (nor cache one
  across a collection without pinning/rooting it); return ownership through
  Aoxn (`free`, or simply let it become unreachable). Foreign-allocated memory
  is not a GC block: Aoxn `free` passes unknown pointers through to libc, but
  ownership remains the foreign side's, and pointers inside such memory are
  not scanned. Rust-bridge libc allocations (for example `leak_bytes` in
  `stdlib/net/http_macos_native.rs`) stay uncollected. A C library that stores
  an Aoxn pointer must pin/root it, and an FFI callback that hands a pointer to
  Aoxn must keep it reachable/pinned.
- **Threads.** Once `CreateThread`/`pthread_create` is used (or
  `ax_gc_threads_enter`/`set_thread_count(n>1)` runs), a sticky latch disables
  automatic collection for the rest of the run. Only the owner thread may call
  `ax_gc_collect()`; while the cooperative worker count is > 1 (or on any
  non-owner thread) it returns 0 and bumps skipped counts. Worker allocations
  are tracked and can be reclaimed by an explicit owner collect after all
  workers are joined/quiescent. Worker stacks/registers are never scanned.
  Threads created without the wrapped entry points (foreign/Rust threads) are
  not counted — auto-GC is not latched off unless enter()/a wrapper ran — and
  the owner-id check only refuses their collections. Fibers / user-level stack
  switching are not supported; a thread created through a wrapper does not
  automatically update the cooperative count (join workers or bracket them
  with `ax_gc_threads_enter/leave`). See §2.
- **Build paths without GC.** `aoxn c` + manual clang, binaries built by the
  selfhost CLI/driver, and `AOXN_NO_GC=1` builds never inject the header and
  keep the old never-freed allocator behaviour. The header injection is a
  compiler build flag, not a change to the emitted C; C text parity and the
  selfhost fixed point are unchanged. `AOXN_GC_RUNTIME` is a development
  override — an alternate header must provide the expected API.
- **No finalizers / weak references.** `with`, `Arena.close`, `vec_free`,
  `tvec_free` and other explicit cleanup still run as before. A dropped
  generator handle's frame can now be reclaimed, but its pending `with` cleanup
  is not run (there is no finalizer); files/sockets/arenas still need their
  explicit close. There are no weak references.
- **Platform / stack assumptions.** Stack top comes from the OS: Windows x64
  TEB `NT_TIB.StackBase`; Linux `__libc_stack_end` (weak) then weak
  `pthread_getattr_np`; macOS `pthread_get_stackaddr_np`; some other targets
  may use target-specific queries. If no reliable stack top or owner thread id
  can be obtained, the collector allocates but refuses to sweep (safe
  degradation). On Linux before glibc 2.34, a binary that does not link
  pthread support may lack the weak pthread symbols and decline GC. `_setjmp`
  must exist and fit the 512-byte buffer; `-DAX_GC_NO_SETJMP=1` skips register
  capture, so roots held only in callee-saved registers may be missed — not
  recommended. ASan fake stacks are not scanned (do not combine
  `-fsanitize=address` with GC code); fibers/stack switching are unsupported.
- **Still undefined behaviour.** Use-after-free (including a stale pointer to a
  block already swept), double free, freeing/reallocating an interior pointer,
  wrong `extern def` signatures, out-of-bounds array indexing and unchecked raw
  memory remain UB, exactly as before. The GC is not a sanitizer or a
  memory-safety guarantee. Pointers forged from integers via `as_string`/
  `as_ptr` are only safe while the block they name is reachable or pinned.

## 4. Arena — opt-in deterministic region memory

`stdlib/arena.ax` is unchanged by the automatic-GC work and remains available
as an **opt-in** region allocator. It is still the right tool when memory has
a known boundary and you want deterministic release or reuse at that boundary
(`with arena_new() as a:` or `arena_reset(a)`), when you want a bounded
high-water buffer without waiting for a sweep, or when building for a GC-free
path. In a GC-enabled build arena chunks and `arena_keep` copies are ordinary
tracked blocks too — an abandoned arena is collectable once unreachable — but
`arena_reset`/`Arena.close` still release deterministically and immediately;
GC never makes using an arena pointer after reset/close valid.

### Design: a chunked arena with `with` release

`stdlib/arena.ax` is plain Aoxn (raw `load_i64`/`store_i64`/`load_u8`/
`store_u8`, extern `malloc`/`free`/`memcpy`, no `ref`, no `addr_of`, no
`sizeof`); all state lives in raw heap blocks addressed by `int`.

```
Arena { h }                h -> control block (10 words)
ABuf  { h, p, n, cap }     builder over arena bytes

control block: head, tail, cur, cap, used, served, allocs, resets, chunks, chunk_cap
chunk:         [next][cap][pos][pad][payload ...]     header 32 bytes, payload at +32
```

- `arena_new()` / `arena_new_cap(cap)` allocate a control block and no chunks.
  A new chunk holds `max(chunk_cap, need)` payload bytes (default 64 KiB).
  Chunks are appended at the tail when no chunk from `cur` onward has room.
- **Per-chunk bump pointer** (`pos`): allocation rounds `n` up to 16, finds a
  chunk with room and bumps its `pos`; the returned block is 16-byte aligned
  (malloc is 16-aligned on the supported 64-bit targets and the 32-byte header
  is a multiple of 16), so raw `load_f64`/`store_i64` and any value copied
  with `memcpy` are aligned. `n == 0` still returns a distinct aligned block.
  An allocation too large for a chunk gets its own chunk.
  (An earlier revision kept one bump pointer in the control block; walking to
  a chunk that had already been consumed earlier in the generation
  overwrote live data. The per-chunk `pos` + reset walk is what makes
  multi-chunk reuse correct. The old design showed up in
  `arena_reset_recycles_memory_bounded_loop` as `used > cap` and a wrong
  warm-up chunk count; that test now also checks every generated byte via a
  rolling checksum so an overwrite cannot pass silently.)
- `arena_reset(a)`: walks every chunk and resets `pos` to its payload start,
  sets `cur = head`, `used = 0`, bumps `resets`; answers the old `used` (bytes
  reclaimed). Chunks and `cap` stay as the **high-water mark** for reuse.
- `arena_close(a)`: walks the chunk list, `free`s every chunk and the control
  block; answers the payload bytes freed. The `Arena` value is dead afterwards
  (like a `Vec` after `vec_free`).
- Stats (all `int`): `arena_cap` (payload bytes reserved; high-water),
  `arena_used` (bytes handed out since the last reset), `arena_served`
  (cumulative bytes handed out), `arena_allocs`, `arena_resets`,
  `arena_chunks`.
- `Arena.close(self: Arena)` is the existing **C6 protocol** method, so
  `with arena_new() as a:` runs `arena_close` on every exit path: normal end,
  `return` (result evaluated first), `raise`, `break` / `continue`, a raise
  inside a `try` that contains the `with`. `Arena.reset(self: Arena)` makes
  `a.reset()` available too. No new syntax: `with` and methods already exist
  and are already tested by `tests/pipeline.rs`.
- All error paths are ordinary `raise`s: negative/oversized allocation
  (`arena: negative allocation size`, `arena: allocation too large`), chunk
  too large, builder overflow, OOM. They are catchable with `try/except`.

### API surface

| area | functions |
|---|---|
| creation / stats | `arena_new()`, `arena_new_cap(cap)`, `arena_cap`, `arena_used`, `arena_served`, `arena_allocs`, `arena_resets`, `arena_chunks` |
| lifecycle | `arena_reset(a) -> int`, `arena_close(a) -> int`, `Arena.reset(self)`, `Arena.close(self)` (the `with` hook) |
| raw blocks | `arena_alloc(a, n) -> int`, `arena_zalloc(a, n) -> int`, `arena_copy(a, src, n) -> int` |
| arena strings | `arena_str(a, s)`, `arena_str_n(a, src, n)`, `arena_sub(a, s, from, to)`, `arena_concat(a, x, y)`, `arena_concat3(a, x, y, z)`, `arena_join[N](a, parts)`, `arena_from_int(a, v)`, `arena_from_bool(a, b)`, `arena_from_float(a, f)` |
| copy out | `arena_keep(s)`, `arena_keep_n(src, n)` |
| builder (`ABuf`) | `ab_new(a, cap)`, `ab_len`, `ab_reserve(ab, need)`, `ab_byte(ab, c)`, `ab_str(ab, s)`, `ab_int(ab, v)`, `ab_float(ab, f)`, `ab_text(ab)` |

`arena_from_float` copies `str(float)`'s `%f` text into the arena and `free`s
the 64-byte temporary that `str(float)` allocated, so float conversion leaves
nothing behind either. `arena_from_int` writes the digits directly into one
arena block (24 bytes requested; 32 after 16-byte rounding) and does not go
through `str(int)`.

`ABuf` is the arena twin of `StrBuf`: threaded by value with write-back
(`b = ab_str(b, s)`), initial buffer and every growth block come from the
arena, growth copies the bytes and abandons the old block inside the arena.
`ab_text` NUL-terminates and **aliases** the builder buffer: call it again
after more appends (it rewrites the NUL), and copy the result (`arena_str` /
`arena_keep`) before appending if a snapshot is needed.

### Lifetime contract (the part an arena cannot enforce)

- An arena pointer/string is valid only until the next `arena_reset(a)` /
  `arena_close(a)` / end of `with ... as a`.
- Do not store an arena string in a `dict` / `Vec` / struct / outer variable
  and read it after that point — `arena_keep` it first. There is no escape
  analysis and no borrow checker.
- `arena_reset` / `arena_close` invalidate every `ABuf` of that arena.
- After `arena_close` the `Arena` value is dead; using it (or closing twice)
  is undefined, exactly like `Vec` after `vec_free`.
- **A `raise` payload must outlive the release.** `raise "literal"` is fine; an
  arena string is not — the `with` release frees it before the handler runs.
  Use `raise arena_keep(s)` for a message built in the arena. This is tested
  in `with_arena_closes_on_every_exit_path`.
- An arena is single-threaded: one arena per thread, no locking.

### What the arena reclaims, and what GC covers

**Reclaimed deterministically by `arena_reset` / `arena_close`:**

- every raw block from `arena_alloc`, `arena_zalloc`, `arena_copy`;
- every string from `arena_str`, `arena_str_n`, `arena_sub`, `arena_concat`,
  `arena_concat3`, `arena_join`, `arena_from_int`, `arena_from_float`,
  `arena_from_bool` (pointer, NUL and any interior alignment padding);
- every buffer of an `ABuf` (including blocks abandoned by growth);
- on `arena_close`: chunk headers and the arena control block are freed too
  (the returned byte count is payload bytes only).

**Also reclaimed by the automatic GC** (GC-enabled Rust-built single-threaded
programs, once unreachable; see §1 and §3): ordinary strings from `+`,
f-strings, `str(int/float)`, `s[i]`, `s[a:b]`, `str_sub`, `str_remove`,
`str_insert`, `buf_str`, `read_file`, JSON / UI / datetime / path helpers;
`dict[V]`, `set[T]`, enum values, `Any` boxes and their growth arrays;
`Vec` / `TVec` / `StrBuf` handles; closure environments, generator frames,
trait boxes, `ReflectValue` boxes; `arena_keep` / `arena_keep_n` copies; and
arena chunks themselves. GC is conservative: a stale pointer may delay
collection, and GC does not run inside `arena_reset` / `arena_close` — those
stay deterministic.

**Still not reclaimed — in GC-free builds** (`aoxn c` + manual clang, the
selfhost CLI/driver, `AOXN_NO_GC=1`) all of the "Also reclaimed" list keeps the
old never-freed behaviour, except what the arena module explicitly frees.
Passing an ordinary string to `arena_str` copies it into the arena but does
not free the source; with GC enabled that source becomes collectable when
unreachable.

### Usage patterns

```aoxn
import * from "stdlib/arena"

# one unit of work: everything built in `a` dies at the end of the block,
# on every exit path; only the final kept copy survives.
def render(n: int) -> string:
    with arena_new() as a:
        id = arena_from_int(a, n)
        line = arena_concat3(a, "item-", id, ":ok")
        w = ab_new(a, 64)
        w = ab_str(w, "value=")
        w = ab_int(w, n * 2)
        w = ab_byte(w, 10)
        return arena_keep(arena_concat(a, line, ab_text(w)))

# a long-lived arena: reset between units of work, footprint is the high-water
# mark of ONE generation, not the sum of all of them.
def serve(reqs: Vec) -> int:
    a = arena_new()
    for r in reqs:
        s = arena_concat(a, "req-", arena_from_int(a, r))
        print(s)
        arena_reset(a)
    arena_close(a)
    return 0
```

### Arena boundaries and selfhost

- **No new syntax, and the arena adds no compiler changes.** `with`, methods
  (`def Type.name`), `with` cleanup, `ref`-free plain Aoxn, raw memory builtins
  and externs all already exist. `stdlib/arena.ax` imports `stdlib` for
  `malloc`/`free`/`memcpy`/`fill_zero`. (The compiler changes in this batch
  are the automatic-GC injection and cache key, not arena syntax.)
- **Selfhost:** this module is not on the selfhost critical path (selfhost
  tests only load `stdlib` and their own imports). A stage-2 program that
  imports `stdlib/arena` is refused by the existing stage-2 refusals: the
  dotted `def Arena.close` declaration is refused by name (C4), and any
  `with` statement is refused by name (C6). No new refusal pin was added
  because no new syntax was introduced. The selfhost CLI/driver also does not
  inject the GC runtime header, so binaries it builds stay GC-free (§3).
- **Threading:** an arena is not synchronised; use one per thread. The
  `stdlib/threading` runtime is untouched. A program that creates a thread
  through the wrapped `CreateThread`/`pthread_create` also gets automatic GC
  latched off for the rest of the run (§2).
- **Portability:** plain C (`malloc`/`free`/`memcpy`, 64-bit `long long`
  words) with no headers, like the rest of the runtime; targets the same
  Windows/Linux (and macOS core) set as the compiler.

## 5. Test evidence

### Automatic GC (compiler integration)

`tests/gc_auto.rs` (new; 8 tests, **8 passed, 0 failed** in the final run,
15.38 s inside the full suite) is the automatic-GC evidence file. Its tests do not assert exact GC counts or
thresholds; each assertion carries the measured values. Coverage:

- `strings_are_reclaimed_automatically` — 200k iterations of concat + `str()`
  + f-string + slice with no explicit collect; automatic sweeps run, live
  bytes stay bounded, and content checksums match.
- `large_string_churn_keeps_peak_rss_bounded` — about 117 MiB of string churn
  with no explicit collect; OS peak RSS is sampled (Windows
  `PeakWorkingSetSize`, Linux `VmHWM`).
- `dict_set_vec_tvec_churn_is_reclaimed_and_live_values_survive` — discard
  loops plus live dict/Vec/set/TVec values surviving forced collections.
- `cyclic_enum_dict_graphs_are_collected_while_a_live_cycle_survives` —
  discarded enum<->dict cycles are reclaimed; a live cycle stays intact after
  collections and memory reuse.
- `cross_feature_roots_survive_forced_collections` — closures (heap env), a
  suspended generator (frame + yielded strings), trait boxes, `ReflectValue`
  boxes and containers holding strings/dicts survive churn and forced
  collections.
- `stack_and_register_roots_survive_gc_at_o3_and_o0` — locals, arguments and
  temporaries held only in stack/register slots survive churn at both `-O3`
  and `-O0`, with identical checksum-verified output.
- `many_small_dicts_and_tvecs_are_reclaimed_without_quadratic_slowdown` —
  many small dicts/TVecs with an `ax_gc_disable()`/`enable()` window and a
  regression guard for the incremental exact-pointer lookup; also live and
  allocated-byte checks.
- `malloc_realloc_free_vec_strbuf_and_arena_coexist_with_gc` — redirected
  `malloc`/`realloc`/`free`, `Vec` growth + `vec_free`, `StrBuf`, and an arena
  with explicit collections inside its lifetime and after its close.

**Final run (2026-12-27, Windows x86_64, clang 23.1.2):**

- `cargo test -p aoxn --locked --no-fail-fast`: **544 passed, 0 failed,
  0 ignored** across 52 result groups; `tests/pipeline.rs` 264/264,
  `tests/gc.rs` 5/5 (6.09 s), `tests/gc_auto.rs` 8/8 (15.38 s); doc-tests:
  0 runnable, 0 failed.
- `bash run_pkg_tests.sh --locked`: **116 passed, 0 failed**.
- Runtime standalone self-tests: `runtime/gc_selftest.c` (**14 groups /
  2,872 checks, 0 failures** at `-O0`, `-O2` and `-O3`) and
  `runtime/gc_codegen_smoke.c` (42 checks at O0/O2/O3). Commands, target
  probes and measured results are recorded in `runtime/README.md`; they are
  runtime evidence, not compiler tests.

### Arena tests (`tests/gc.rs`, 5 tests) — dated 2026-12-27, before automatic GC

`tests/gc.rs` is unchanged and was the arena evidence. At the arena commit
(`a9d7388`, 2026-12-27, Windows x86_64, clang 23.1.0) `cargo test --test gc`
reported **5 passed, 0 failed** (15.1 s; run twice); after merging `gaps-next`
(`bdd6d45`) it again reported **5 passed, 0 failed** (11.0 s). These are
historical arena-only numbers. In the final GC-enabled suite this file again
reported **5 passed, 0 failed** (6.09 s).

1. **`arena_reset_recycles_memory_bounded_loop`** — 3,000 rounds × 40
   (`arena_from_int` + `arena_concat` + `arena_concat3`). The arena hands out
   **9,600,000** payload bytes while `arena_cap` stays at **16,384 bytes**
   (4 chunks) — the same cap/chunk count measured after a 300-iteration
   warm-up — and `arena_used` is 0 after the last reset; `arena_resets` is
   3,001. All 120,000 generated lines are checked for length, and every byte
   is folded into a rolling checksum compared with a Rust-side reconstruction
   of `item-<n>:0123456789abcdef` (a multi-chunk overwrite bug in an earlier
   revision of the allocator was caught here; see §4). The warm-up's reset
   reports the 14,400 bytes it reclaims. The same 300 rounds on an arena that
   is **never reset** grow to **966,656 bytes / 236 chunks** with
   `arena_used` 960,000 — a > 50× difference, proving reset (not a small
   constant) is what bounds the loop.
2. **`arena_strings_blocks_and_builder`** — functional coverage: `arena_str`
   copies and its address survives 500 later allocations; empty strings;
   `arena_concat` / `arena_concat3` / `arena_join`; `arena_sub` clamping;
   `arena_from_int` for 0, negatives, `INT64_MAX`, `INT64_MIN` and
   comparison with `str(int)`; `arena_from_bool`; `arena_from_float`;
   `arena_zalloc` zero-fill; `arena_copy` + `arena_str_n` (incl. an embedded
   NUL); `arena_alloc(a, 0)` distinct and aligned; a block larger than the
   chunk policy; negative-allocation raise; `ABuf` append/grow/int/float/
   `ab_text` aliasing.
3. **`arena_keep_outlives_reset_and_close`** — a kept copy still reads
   correctly after `arena_reset` and after the owning `with` block closed.
4. **`with_arena_closes_on_every_exit_path`** — `with` + `return` (kept result
   survives), `with` + `raise` (literal and `arena_keep`d payloads),
   `break`, `continue`, nested `with`, `Arena.reset`, and `arena_reset`'s
   return value.
5. **`arena_close_and_with_release_under_a_bounded_peak`** — OS-level
   evidence. The child allocates and releases **400 MiB** of arena chunks:
   160 MiB through `with` + `return`, 80 MiB through `with` + `raise`, 160 MiB
   through explicit `arena_close` (every `free` is checked against the arena's
   `cap`; 80 × 2,097,152 = 167,772,160 bytes). The Rust harness polls the
   child's peak resident memory every 2 ms (`K32GetProcessMemoryInfo` /
   `PeakWorkingSetSize` on Windows, `VmHWM` in `/proc/<pid>/status` on Linux)
   and asserts **< 128 MiB**; measured **6.0 MiB**. A negative calibration on
   the same machine — the same 200 × 2 MiB churn without `close` — peaks at
   **404.8 MiB**, while the closed variant peaks at **6.0 MiB**.

Honest scope: allocator/statistics evidence plus one OS peak measurement on
Windows; the Linux `/proc` sampler was written but not executed on this
Windows dev box, and macOS skips the peak assertion (its test still checks all
counters/output). These are not a proof of general memory safety or of the
automatic GC's bounds; the automatic-GC evidence is the new
`tests/gc_auto.rs` run (8/8, 15.38 s in the final suite).

## 6. What still lies outside A3

The remaining items are the documented boundaries of §3, not a second gap
ticket: precise/moving GC or compaction; finalizers and weak references;
automatic collection for multi-threaded programs (the latch is deliberate);
GC for `aoxn c` + manual clang and selfhost-built binaries; scanning pointers
hidden in foreign memory or encoded form; ASan fake-stack support; fibers /
user-level stack switching. The arena remains the explicit deterministic
alternative, not a fallback required for ordinary programs.
