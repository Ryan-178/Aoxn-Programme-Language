# Scoped, deterministic memory for A3 — `stdlib/arena.ax`

Status: **A3 is improved, not closed.** The language still has no tracing GC,
and ordinary `"a" + b`, `str(n)`, `s[i]`, `s[a:b]`, f-strings, `str_sub`, and
`dict[...]` / `set[...]` handles still allocate on the C heap and are never
freed. What landed is the deterministic region allocator the gap note names
("arena 只在已知边界处整块释放"): a chunked bump allocator with a `with`-compatible
close, an explicit `arena_reset` for long-lived loops, an arena string layer,
an arena-backed string builder, and an explicit copy-out hatch. It is opt-in:
a value has to be **built in** the arena (`arena_concat` instead of `+`, ...)
to be reclaimed.

Files: `stdlib/arena.ax` (new), `tests/gc.rs` (new, 5 tests), this note.
**No compiler source was changed** — `src/`, `selfhost/`, the lexer, parser,
typechecker and codegen are untouched. Every existing program emits
byte-identical C, and no new syntax exists for the stage-2 parser to learn or
refuse.

---

## 1. Why not a tracing GC

A conservative mark-sweep GC was evaluated first and rejected as unsound in
this architecture without a much larger rewrite:

- **Two allocators.** Language-level allocations in codegen use
  `__builtin_malloc`/`__builtin_realloc`; the stdlib uses extern `malloc` /
  `realloc` / `free` directly (`stdlib.ax`, `json.ax`, `tvec.ax`, the UI and
  the thread runtime, ...). A collector that only tracks its own blocks would
  still need to trace pointers out of non-GC blocks: a `Vec` or `TVec` or
  `StrBuf` buffer is an ordinary malloc block whose slots can hold strings, and
  `read_file` / `buf_str` / `str_sub` hand out raw `char*`. Not intercepting
  every allocation means those references are invisible and live strings would
  be collected; intercepting `malloc`/`realloc`/`free` by defining the libc
  symbols from generated C is not something this header-free, Windows+Linux
  backend can do safely.
- **Mixed pointer shapes.** Strings are `char*` into either static literals or
  malloc blocks (`as_ptr`/`as_string` let raw integer addresses be forged
  freely); dict/set/enum/`Any` handles are typed C pointers; `Vec` slots carry
  `as_ptr`-cast `int`s; `addr_of(x)` exposes raw addresses to user code, and
  `store_i64` can write anything anywhere. Interior pointers (`s[i]` returns a
  fresh block, but `as_ptr(s) + k` is an ordinary int) make exact tracing
  impossible; conservative scanning would work only for non-interior blocks.
- **Conservative roots need a stack map the backend does not have.** Without
  `setjmp`, without header-provided thread-local machinery and without
  cooperation from `-O3` code generation, scanning "the stack between
  `__builtin_frame_address` and the recorded stack base" does not reliably see
  values kept in callee-saved registers across the allocation call. Add
  `stdlib/threading` (real OS threads exist): every other thread's stack and
  registers would have to be stopped and scanned at a safe point too.
- **Allocation headers break byte-identity** for every existing program, and
  Aoxn's own text "strings are never freed (by design)" would change under
  every string operation, not just an opt-in feature.
- **Threads, dict growth, exceptions** each add a safe-point / atomicity
  problem that cannot be made sound and tested within this change.

A precise GC would require changing the value representation (tagged/header
strings, GC-aware `Vec`/`TVec`/`StrBuf`, shadow stacks, thread registration)
and all allocation sites in codegen **and** essentially the whole stdlib. That
is a separate language-design project, not a gap patch; claiming automatic
reclamation without it would be dishonest.

## 2. Design: a chunked arena with `with` release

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

## 3. What is reclaimed, and what remains open

**Reclaimed by `arena_reset` / `arena_close` (only what this module made):**

- every raw block from `arena_alloc`, `arena_zalloc`, `arena_copy`;
- every string from `arena_str`, `arena_str_n`, `arena_sub`, `arena_concat`,
  `arena_concat3`, `arena_join`, `arena_from_int`, `arena_from_float`,
  `arena_from_bool` (pointer, NUL and any interior alignment padding);
- every buffer of an `ABuf` (including blocks abandoned by growth);
- on `arena_close`: chunk headers and the arena control block are freed too
  (the returned byte count is payload bytes only).

**Not reclaimed — unchanged by this work:**

- Ordinary string operations: `a + b`, `str(int/float)` (outside
  `arena_from_*`), `s[i]`, `s[a:b]`, f-strings and their format helpers,
  `str_sub`, `str_remove`, `str_insert`, `buf_str`, `read_file`, JSON / UI /
  datetime / path helpers, etc. still `malloc` and never free.
- `dict[V]`, `set[T]`, enum values, `Any` boxes and their growth arrays;
  `Vec` / `TVec` / `StrBuf` handles unless the caller frees them with the
  existing manual calls (`vec_free`, `tvec_free`, `out_free`, raw `free`).
- The `arena_keep` / `arena_keep_n` copies: they are ordinary malloc'd strings
  and are not freed automatically (there is no automatic free for ordinary
  strings).
- Passing an ordinary string to `arena_str` copies it into the arena but does
  not free the source.

**So: A3 remains partially open.** A long-running process can now bound its
memory **if** it routes the strings it builds through the arena and resets
once per request/job (or wraps a request in `with arena_new() as a:`) — the
"known boundary" from the gap note. A generic web framework written with
ordinary `+` and dicts still leaks, and there is no automatic GC, no
refcounting, no destructor/finalizer, no escape analysis, no per-object free,
and no arena-aware versions of the existing stdlib functions. The full closure
of A3 (automatic reclamation of language-created strings and containers) is
still open; §1 and §6 sketch what it would take.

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

## 4. Boundaries and selfhost

- **No new syntax, no compiler changes.** `with`, methods (`def Type.name`),
  `with` cleanup, `ref`-free plain Aoxn, raw memory builtins and externs all
  already exist. `stdlib/arena.ax` imports `stdlib` for `malloc`/`free`/
  `memcpy`/`fill_zero`.
- **Selfhost:** this module is not on the selfhost critical path (selfhost
  tests only load `stdlib` and their own imports). A stage-2 program that
  imports `stdlib/arena` is refused by the existing stage-2 refusals: the
  dotted `def Arena.close` declaration is refused by name (C4), and any
  `with` statement is refused by name (C6). No new refusal pin was added
  because no new syntax was introduced.
- **Threading:** an arena is not synchronised; use one per thread. The
  `stdlib/threading` runtime is untouched.
- **Portability:** plain C (`malloc`/`free`/`memcpy`, 64-bit `long long`
  words) with no headers, like the rest of the runtime; targets the same
  Windows/Linux (and macOS core) set as the compiler.

## 5. Test evidence (`tests/gc.rs`, 5 tests)

Run with `cargo test --test gc` (Windows x86_64, clang 23.1.0, 2026-12-27):
**5 passed, 0 failed**.

1. **`arena_reset_recycles_memory_bounded_loop`** — 3,000 rounds × 40
   (`arena_from_int` + `arena_concat` + `arena_concat3`). The arena hands out
   **9,600,000** payload bytes while `arena_cap` stays at **16,384 bytes**
   (4 chunks) — the same cap/chunk count measured after a 300-iteration
   warm-up — and `arena_used` is 0 after the last reset; `arena_resets` is
   3,001. All 120,000 generated lines are checked for length, and every byte
   is folded into a rolling checksum compared with a Rust-side reconstruction
   of `item-<n>:0123456789abcdef` (a multi-chunk overwrite bug in an earlier
   revision of the allocator was caught here; see §2). The warm-up's reset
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

Honest scope of the evidence: this is allocator/statistics evidence plus an
OS peak measurement on Windows; the Linux `/proc` sampler was written but not
executed on this Windows dev box (no Linux runner available here), and macOS
skips the peak assertion (its test still checks all counters/output).

Test runs (Windows x86_64, 2026-12-27; before the `gaps-next` merge, at the
arena commit `a9d7388`):

- `cargo test --test gc` → **5 passed, 0 failed** (15.1 s; run twice).
- `cargo test --no-fail-fast` → 47 test binaries, **494 passed, 1 failed**
  (run twice, same result). The single failure was
  `tests/net.rs::http_facade_against_local_server` (its first local HTTP GET
  returned `status 0` under the loaded machine; unrelated to this change, and
  it passed on an immediate isolated rerun: `cargo test --test net` →
  3 passed, 0 failed). The five new tests take the compiler suite from 490
  to 495 tests; no existing test regressed.

After merging `gaps-next` (closures, C2, `d90907a`) into `gc-a3` there were
no conflicts (`bdd6d45`); the rebuilt `cargo test --test gc` → **5 passed,
0 failed** (11.0 s). A post-merge full-suite run was still compiling under
very heavy machine load at the integration deadline and is not reported as
a result here; the integration lead re-runs the suite when merging.

## 6. What would close A3 fully

- **Automatic reclamation** for ordinary strings and handles: a real GC
  (requires tagged/header values or a full shadow stack, GC-aware
  `Vec`/`TVec`/`StrBuf`/`dict` allocation and threading cooperation) or
  ownership/refcounting with a representation change. Not in this change.
- **Cheaper interim steps** (not done here): a `dict_free`/`dict_clear`
  builtin for the handle's arrays; arena-aware twins of the hot stdlib string
  functions (`str_sub` -> `arena_sub`, etc.); a checker-enforced `arena` scope
  with escape analysis so ordinary `+` inside it targets the region; making
  `ABuf`/`StrBuf` able to allocate from an arena directly in every module.
- Until then, the arena is the documented, tested discipline: build the
  strings and containers you own in `a`, copy out with `arena_keep` what must
  outlive it, `arena_reset` between requests or `with` per request, and
  `arena_close` when done.
