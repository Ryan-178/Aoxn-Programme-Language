# The Aoxn standard library (v0.44.0 batch + CSV/random/socket/re + the completion batch)

The v0.44.0 batch landed the first thirteen modules of the stdlib roadmap
(`docs/stdlib-todo.md` §6's items 1–6 plus the bisect/heapq pair): every
module is its own file under `stdlib/`, imported BY NAME —
`import * from "stdlib/time"` — so none of them touched
`stdlib/stdlib.ax` (the self-host critical path) or broke the fixed point.
This file is the reference for the batch; the roadmap that produced it lives
in `docs/stdlib-todo.md`.

The unreleased batch after that added `stdlib/csv.ax`, `stdlib/random.ax` and
`stdlib/socket.ax` (see the sections at the end). They follow the same rule:
standalone files, never imported by `stdlib/stdlib.ax`, and compiled/run by
the self-hosted CLI in the tests.

All modules are **plain Aoxn** except `hmac.ax` (function pointers, marked
`selfhost 尚不可编译` in its header). No module needs a `-l` flag: the Win32
APIs used (kernel32 time/filesystem) and the CRT math functions all link
through the default set, and Linux links libc (plus the compiler's `-lm`).

**Memory note (unreleased, A3).** Since the automatic-GC change, `aoxn run`,
`aoxn build` and `aoxn test` inject a conservative mark-sweep GC runtime into
the compiled C, so the ordinary string/container allocations the notes below
call "leaked" or "never freed" are collectable once unreachable in Rust-built
single-threaded programs. Statements below that call an allocation
"leaked by design" describe the old/GC-free builds (`aoxn c` + manual clang,
selfhost, `AOXN_NO_GC=1`) or the O(n²) allocation traffic itself — the GC does
not erase that traffic. `stdlib/arena` remains the opt-in deterministic region
allocator; see `docs/gc-notes.md`.

## The one-platform rule, and how a module obeys it

An `extern def` a program CALLS is a symbol reference in the object file,
whatever the rest of the source says. So a stdlib module that names one
platform's API and nothing else simply does not link on the other one — it
fails at `lld-link`/`ld` with `undefined reference to 'GetLocalTime'` and no
diagnostic pointing at the cause.

The idiom that fixes it (`os.ax` first, v0.46.0; `time.ax` / `datetime.ax`
joined in v0.50.1): **declare every platform's externs, and branch on
`target_os()` in every function that calls one.** The backend emits

```c
if (((__builtin_strcmp("windows", "linux") == 0))) { ... }
```

which clang constant-folds *before* code generation, so the branch that is
not taken never becomes a call and its symbols never reach the object file.
That holds at `-O0` as well as `-O3` — `stdlib/os.ax` relies on it and the
v0.50.1 test reads the object file's undefined-symbol table to prove it.

**The guard goes in the function that makes the call, not only in its
caller.** The compiler emits *every* function body, so a shared POSIX
helper reached from a dead branch still drags `clock_gettime` into a Windows
link. That is the shape of the bug v0.50.1 fixed.

| module | file | one-liner |
|---|---|---|
| `math` | `stdlib/math.ax` | CRT trig/exp externs + the NaN/Inf toolkit |
| `time` | `stdlib/time.ax` | QPC/`clock_gettime` monotonic clock, UTC wall clock normalised to the 1970 origin |
| `datetime` | `stdlib/datetime.ax` | civil calendar math + strftime subset |
| `calendar` | `stdlib/calendar.ax` | month ranges, grids, weekday queries |
| `pathlib` | `stdlib/pathlib.ax` | pure path string operations |
| `base64` | `stdlib/base64.ax` | RFC 4648 encode **and** decode, std + URL-safe |
| `hashlib` | `stdlib/hashlib.ax` | SHA-256 / SHA-1 / MD5, one-shot + incremental |
| `hmac` | `stdlib/hmac.ax` | RFC 2104 over the hashlib one-shots (fn-ptr) |
| `os` | `stdlib/os.ax` | filesystem core, env, cwd, listdir (Win32 + POSIX) |
| `glob` | `stdlib/glob.ax` | shell wildcards over `os_listdir` |
| `json` | `stdlib/json.ax` | the JSON DOM (promoted from `net/`) + file I/O |
| `bisect` | `stdlib/bisect.ax` | binary search + sorted insertion on `Vec` |
| `heapq` | `stdlib/heapq.ax` | min-heap over `Vec` |
| `tvec` | `stdlib/tvec.ax` | `TVec`: a growable array of ANY one type (structs, tuples, nested); Rust-compiler-only |

Demos: `examples/{math,time,pathlib,hashlib,os,json,bisect,tvec}_demo.ax`.
Tests: `tests/{math,pathlib,datetime,hashlib,osglob,containers,json_fileio,tvec}.rs`
(each embeds a driver that prints `PASS` markers; the Rust side asserts the
marker list and `DONE fails=0`).

## math

Python's `math` spelling for the CRT functions: `sin cos tan asin acos atan
atan2 exp log log2 log10 pow fmod trunc`, plus `degrees`/`radians`,
`lerp`, `remap` and `copysign_f`. `sqrt`/`floor`/`ceil`/`hypot`/`abs_f`
stay in `stdlib.ax` (imported transitively; nothing is redefined).

**The NaN/Inf toolkit (stdlib-todo §0.6)** — the language has no
`inf`/`nan` literals, no float bitcasting, and emits float division raw, so:

- `fdiv(a, b)` is THE division for numeric code: IEEE-correct for zero
  denominators (NaN for 0/0, ±Inf otherwise) where `/` is C UB.
- `NaN()`, `Inf()`, `NInf()` are the only sanctioned non-finite sources
  (`log(-1.0)` and `log(0.0)` under the hood).
- `is_nan` / `is_inf` / `is_fin` classify without touching UB.

The capitalized spellings are load-bearing: a lowercase `nan`/`inf`/
`copysign` **definition** collides with the UCRT's own symbols at link time
(the math externs share object files with them — `lld-link: duplicate
symbol`). Never rename them to Python's casing.

Zero-argument "constants" follow the no-module-bindings rule: `pi()`,
`e()`, `tau()` are functions.

## time

Three clocks, three purposes:

- `time_now_ns()` / `time_now_us()` — monotonic. Windows reads
  QueryPerformanceCounter (the seconds and the remainder are converted
  separately, because the naive `c * 1e9 / f` overflows i64 after ~292 days
  at 10 MHz); Linux reads `clock_gettime(CLOCK_MONOTONIC)`.
- `time_unix()` / `time_unix_ms()` / `time_unix_ft()` — wall clock UTC.
  Windows reads `GetSystemTimeAsFileTime`, whose raw value counts 100 ns
  units from **1601**; `time_unix_ft` **subtracts** the epoch gap, so what
  it returns is 100 ns ticks from **1970**. Linux reads
  `clock_gettime(CLOCK_REALTIME)`, which counts from 1970 already — so the
  POSIX branch subtracts nothing. **Both sides answer on the 1970 origin,
  which is the whole contract of `time_unix_ft`** (everything above divides
  it). Reading the name the other way round and "converting" the POSIX clock
  *into* FILETIME shape costs exactly the gap: v0.50.1 did that and the
  module answered 369 years in the future (`time_unix` = 13436106024
  instead of 1791632424). Note that `time-unix-ms-agrees` could not see it —
  it compares two readings of the same clock and is blind to a constant
  offset; `time-unix-sane` is the absolute check that did.
- `time_mono_ms()` — cheap monotonic milliseconds since boot
  (`GetTickCount64` / the monotonic clock divided down).
- `time_sleep(sec: float)` / `time_sleep_ms(ms: int)` — `Sleep` on Windows,
  `nanosleep` on Linux.

`timespec_get` does NOT link on the Windows toolchain (AGENTS.md); that is why
everything there goes through Win32 externs. kernel32 needs no `-l`, and
glibc ≥ 2.17 carries `clock_gettime`/`nanosleep` in libc (not the old librt),
so Linux needs none either.

## datetime

`struct DateTime{year, month, day, hour, minute, second}` plus pure
calendar arithmetic — Howard Hinnant's `days_from_civil` /
`civil_from_days`, with every possibly-negative division routed through
`floor_div` (C `/` truncates toward zero and would corrupt pre-1970 dates;
`datetime_from_unix(-1)` is 1969-12-31 23:59:59 and tested).

- `datetime_now()` — LOCAL time: `GetLocalTime` on Windows, `localtime_r`
  over `time_unix()` on Linux (the glibc `struct tm` offsets are documented
  in the source; a refused conversion falls back to UTC rather than
  crashing). `datetime_utcnow()` — UTC on both.
- `datetime_from_unix` / `datetime_to_unix` — exact inverses.
- `datetime_weekday` — Monday == 0 .. Sunday == 6 (Python), plus
  `datetime_isoweekday`; `datetime_is_leap`, `datetime_days_in_month`,
  `datetime_yday`.
- `datetime_format(dt, fmt)` — the strftime subset `%Y %y %m %d %H %M %S
  %j %A %a %B %b %%`, parsed by hand (the CRT's `wcsftime` is
  locale-dependent; the todo forbids it). `datetime_iso` /
  `datetime_iso_date` are the two fixed spellings.

## calendar

Built on datetime: `cal_monthrange(y, m) -> CalRange{wday, days}`,
`cal_weekday(y, m, d)`, `cal_is_leap`, `cal_monthcalendar(y, m) -> VecVec`
(6×7 day numbers, 0 = out of month) and `cal_month(y, m)` — the text grid,
Monday-first like Python's default.

## pathlib

Pure string operations, no filesystem access (that is `os.ax`): `path_name`
`path_parent` `path_stem` `path_suffix` `path_join` `path_norm`
`path_is_abs` `path_with_suffix` `path_with_name` `path_split`, plus
**`path_sep()` / `path_sep_byte()`** — the platform's own separator. Both
separators are recognized on **input** everywhere; what a function **builds**
is platform-native, and that asymmetry is deliberate: a joined path has to
name something, and `os_exists("sandbox\\sub")` is false on Linux.
`path_join` inserts `path_sep()` and defers to an absolute right side;
`path_norm` collapses separators and resolves `.`/`..` lexically (no symlink
awareness — same as Python's PurePath) and keeps the root, spelled the
platform's way (`/` stays `/` on Linux; the `\\server\share` UNC form exists
only on Windows); a leading dot does not make a suffix (`.gitignore` has
none).

## base64

`b64_encode` / `b64_encode_str` (standard alphabet, `=` padding),
`b64_encode_url` / `b64_encode_url_str` (`-_`), and the decode direction the
SDK codec never had: `b64_decode(s) -> B64{p, n}` — a pointer+length because
decoded bytes may contain NUL and a string cannot (`len()` is strlen). `n
== -1` marks invalid input. Decode is liberal in exactly one way: both
alphabets are accepted everywhere; padding is optional; a single orphan
character (length % 4 == 1) and trailing garbage after `=` are rejected.
`b64_decode_str` is the text convenience (NUL truncation documented).

**Invalid input returns `n == -1` AND `p == 0`** (v0.48.0). The rejection
paths used to hand back a buffer the caller had no way to release, and the
length of a base64 body is chosen by whoever sent it — an `Authorization`
header, a cookie, an SSE line — so that leaked on a security boundary.

Both directions are O(n). `len()` on a string is `strlen` emitted inline at
every use site, so a decode loop bounded by `len(s)` re-scans the whole input
every iteration; the loop takes a hoisted `int` instead. The old spelling was
quadratic: 64 KB took 608 ms and 1.4 MB did not finish inside 600 s.

`stdlib/net/codec.ax` keeps `net_b64_encode_*` for the SDKs; it predates
this module and does not move.

## hashlib

SHA-256, SHA-1 and MD5 as pure Aoxn over the v0.38.0 bitwise operators.
Each digest ships a one-shot (`sha256(data, len) -> hex`, `sha256_str(s)`,
plus `sha256_raw(data, len, out)` writing raw bytes for HMAC) and an
incremental context (`sha256_new` / `sha256_update` (write-back) /
`sha256_final` / `sha256_digest`). Pinned by the FIPS 180 / RFC 1321
vectors including the >55-byte multi-block case, and incremental == one-shot
across chunk boundaries.

uint32-on-i64 rules (see the module header): mask every add/rotate back
under 2^32 so `>>` stays logical, and rotate via `hash_rotr`/`hash_rol`
which mask BEFORE the left shift (a 32-bit value shifted left 32 would
overflow i64). The context block is 784 bytes — the schedule scratch holds
**80** words because SHA-1 needs them; 64 was the heap-corruption bug.

## hmac

`hmac_sha256` / `hmac_sha1` / `hmac_md5(key, msg) -> hex`, one
implementation (`hmac_bytes`) driven by a **function pointer** to the
`*_raw` one-shots — the only module in the batch that uses a v0.40.0
feature, hence `selfhost 尚不可编译` in its header. Keys longer than the 64-
byte block are hashed first (RFC 2104); binary keys/messages use the
`(ptr, len)` core directly because strings cannot carry NUL. Verified
against the RFC 4231 vectors and a 131-byte 0xaa key cross-checked against
node:crypto.

## Checking a platform link without that platform

`target_os()` is a compile-time fold, and the backend emits it as

```c
if (((__builtin_strcmp("windows", "windows") == 0))) { ... }
```

so a Windows machine can answer a Linux question exactly: rewrite that one
string literal to `"linux"` and recompile with clang. clang constant-folds
`__builtin_strcmp` of two literals in the frontend, so the branch that is not
taken never becomes a call — the resulting object's undefined-symbol table
**is** the Linux link's problem list. This is what
`tests/stdlib_defect_pins.rs::dual_platform_modules_reference_no_foreign_platform_symbols`
does for both dual-platform groups.

It is not a convenience: it is the only check that catches a **helper** which
reaches a platform API without its own `target_os()` branch. A guard in the
caller makes the caller's own calls dead and does nothing for a sibling
helper, which is exactly how `net/http.ax` shipped a module that did not link
on Linux while its own comment promised a clean platform error (v0.50.7).
## os

`os_cwd()` is the one function here that had to be rewritten twice on
different platforms: its Windows arm copies through `os_from_wide`, and its
POSIX arm now copies too. It used to `return as_string(p); free(buf)`, and
since `as_string` is a **cast**, the returned string pointed into the block
that had just been freed — glibc then handed the same chunk straight back to
the next `os_cwd()`, so two answers compared equal with the directory having
moved (v0.50.5). **Rule for this module: `as_string` aliases, so never
`free` a buffer a returned string points at — copy, or let the GC reclaim it
once unreachable (it leaks only in GC-free builds).**

The Win32 core, everything through the `W` APIs with UTF-8 ↔ UTF-16
conversion (the `os_to_wide`/`os_from_wide` helpers are deliberately
DUPLICATED from `net/codec.ax` — a filesystem module should not pull the
network layer; keep the copies in sync):

- dirs/files: `os_mkdir` `os_rmdir` `os_remove` `os_copy(src, dst,
  fail_if_exists)` `os_rename`
- attributes: `os_exists` `os_isdir` `os_isfile` `os_islink` (reparse
  points — recursive walkers MUST check this before descending),
  `os_attributes` returns the raw DWORD or `OS_ATTR_INVALID()` =
  **4294967295** (the zero-extension trap: a 32-bit `int` return arrives
  zero-extended, so the sentinel is compared unsigned, not against -1)
- env: `os_getenv` (two-call Win32 sizing: NULL buffer for the required
  size, then allocate and read — a fixed buffer silently truncated longer
  values, and the CI runners' PATH is longer than 2048 chars, which is how
  v0.44.1 caught it) `os_has_env` (distinguishes empty from unset via
  `GetLastError == 203`, and **primes it with `SetLastError(0)` first** —
  Win32's last error is thread-sticky and a successful call does NOT clear
  it, so any earlier miss, including `os_getenv`'s own probe of an absent
  name, used to leave 203 latched and make the next probe of a variable that
  really exists answer `False`) `os_setenv` `os_unsetenv` (deletes via a NULL
  value — the empty string would create an empty variable)
- cwd: `os_cwd` `os_chdir`
- `os_listdir(path) -> Vec` — names without `.`/`..`, discovery order;
  the traversal primitive `glob.ax` builds on.

## glob

`glob_match(pattern, name)` — the single-segment backtracking matcher
(`*`, `?`, `[a-z]`/`[!a-z]`/`[^a-z]`, unterminated classes literal) — and
`glob(pattern) -> Vec` — the sorted, deterministic directory walk over
`os_listdir`. Python parity kept: `*`/`?` do not match a leading `.` unless
the pattern segment starts with one; no-wildcard segments are only
descended when they exist; `C:`/UNC roots are preserved. NOT supported:
`**` cross-segment recursion (documented gap). All walk recursion returns
the grown Vec (the write-back discipline).

**Results are spelled the platform's way.** A pattern accepts either
separator, but every path the walk BUILDS goes through `path_sep()`, roots
included — so on Linux `glob("sandbox/sub/*.txt")` returns `sandbox/sub/c.txt`
and that string can be handed straight to `os_*`. v0.50.3 had a literal
`"\\"` in `glob_join` and in the two root branches, which made a nested
pattern walk `os_exists("sandbox\\sub")`, find nothing, and return an empty
result on Linux while passing on Windows.

## json

The JSON DOM (40-byte tagged slab, parse/dumps/builders — see the module
header) promoted from `stdlib/net/json.ax` to `stdlib/json.ax` in v0.44.0;
the OpenAI and Anthropic SDKs import this exact file at its new home. The
promotion's addition is the file pair:

- `j_read_file(path) -> JParse` — `err`: 0 ok, 1 parse error, **2 I/O
  failure** (a missing file upgrades the empty-document parse error via an
  fopen probe; a readable-but-EMPTY file is still err 1).
- `j_write_file(path, dom, i) -> bool` — `j_dumps` to disk.

### A parsed node can be extended — and how not to break it (v0.48.0)

The parser ADOPTS a `Vec`'s child buffer into the node's `ptr_a`/`ptr_b`, so
the block is really `Vec.cap` slots wide, but the node's capacity slot is
left at 0. `jb_set`/`jb_push` on a parsed object or array therefore grow it,
and the grow must **floor the new capacity at the live child count** — never
at a "default" read from a 0. The old code doubled 0→8→16 and reallocated a
20-member object's 256-byte buffer DOWN to 128 before writing slot 20, so any
parsed container with **16+ members** died with `0xC0000005` on its first
`jb_set`. That is exactly the `jb_set_raw` splice the SDKs use for tool
schemas, which is why it survived: the SDK tests only ever built fresh nodes.
`tests/stdlib_defect_pins.rs` is the pin.

### Both directions are linear now, and that was not free

Two loops in this module were quadratic, and one of them was a leak:

- **`j_at`** tested end-of-input with `len(p.src)`. `len()` on a string is
  `strlen` emitted inline at every use site, so every character of every
  token re-scanned the remaining document. `JParse` now carries the length in
  an `sn` field, computed once in `j_parse`/`j_parse_into`. Measured at
  `-O3`: 266 KB went from 7064 ms to 7 ms.
- **`jp_str`** allocated the whole document for EVERY string. Safe (escapes
  only shrink, so the decoded form always fits) but abandoned until process
  exit in the old allocator, so a 330 KB document with 20 000 strings pushed
  6.29 GB of allocator traffic through a 325.8 MB peak. (Under the default GC
  those old buffers are collectable, but the traffic and peak were the
  problem.) It is now sized from the remaining input and grown geometrically —
  same document, 4.8 MB.
- **`j_dumps`** built its result by repeated `out = out + ...`. Concatenation
  allocates a fresh buffer per step and abandons the old one, so an n-element
  container cost n(n+1)/2 allocations with every intermediate abandoned: a
  20 000-key response touched 8627.8 MB and 28.4 s. It is now one pass into
  `JOut`, a byte sink that grows geometrically, threaded by value (there is
  no address-of, so the cursor is handed back rather than pointed at).
  `j_quote` is now a pre-reserved wrapper over `jw_quote`, so the builder
  still routes through ONE escaping implementation. Round trips stay
  byte-identical.

`j_num_float` also clamps its exponent at `J_MAX_EXP() = 400`. The digit run
used to be unbounded, so `1e999999999` spun the scaling loop for minutes — a
reachable DoS on any untrusted JSON — and the accumulator could wrap past i64
into a *small* exponent. 400 is past the double range, so the clamped answer
is still the IEEE one (inf, or 0.0 for a large negative).

## bisect

Binary search and sorted insertion over an int `Vec`:
`bisect_left`/`bisect_right` return the insertion position (Python
semantics), `insort_left`/`insort_right` return the NEW Vec handle
(`vec_reserve` may have reallocated — the write-back rule), `bisect_find`
returns -1 when absent. The `_f` family holds f64 elements in the same
8-byte slots via `store_f64`/`load_f64`. No string variants: a string slot
would compare POINTERS, not bytes.

## heapq

A binary min-heap over an int `Vec`, Python's shape:
`heap_push(h, x) -> Heap` (handle may have realloc'd),
`heap_pop(h) -> Heap` (the value lands in `h.res` — the struct carries a
`res` slot because Aoxn returns one value), `heap_peek`, `heap_len`,
`heap_from_vec` (heapify in place), `heap_sorted` (full drain into an
ascending Vec). Ints only; `bisect.ax` shows the float pattern.

## The two string rules (v0.50.0)

Two audit families, both now documented as rules. Every defect was
REPRODUCED (compiled probes at `-O3`, before/after wall clock) before the fix;
`tests/stdlib_perf_pins.rs` pins the rewrites byte-for-byte.

**1. `len()` on a string is `strlen`, emitted inline at every use site.**
A loop that only READS its string gets that strlen hoisted out by clang as
loop-invariant — `css_has_quote` was always fast, and looking at it proves
nothing. A loop that WRITES through another pointer, or calls anything
opaque, does NOT: clang cannot prove the store does not alias the string,
so the string is re-scanned once per character. The write-pointer traps
found and hoisted: `os_utf16_write` / `net_utf16_write` (the twins of
`ui.ax`'s `utf16_write`, fixed in v0.49.0 in one copy only — every `os_*`
path call and every WinHTTP wide string went through the other two),
`net_url_encode`, `net_url_split`, `net_ieq`, `glob_match_at`,
`glob_class_end`, `glob_has_wild`, `glob_split`, `path_norm`,
`j_num_float`, `jp_num`, `str_sub` (its clamp asked twice), and
`css_has_quote` (hoisted in the SOURCE so it does not depend on the
optimizer's aliasing proof). Measured on this machine: `os_utf16_write`
1950 → 10 µs per 4096-char call, `net_to_wide` 1959 → 9 µs,
`net_url_encode` 141 → 9 µs per 1024.

`jp_num` additionally extracted each number's text with
`str_sub(p.src, start, p.pos)`, paying a whole-document strlen per number
(20 000 numbers: 1 s). The span is already known, so it is now
`buf_str(as_ptr(p.src) + start, p.pos - start)` — **`buf_str(p, n)` is the
pointer-plus-length escape**: copy exactly n bytes, scan nothing.
`net_sse_next` uses it per SSE line, where `str_sub(as_string(s.buf), …)`
used to `strlen` the whole network buffer per line.

**2. Never grow a string in a loop with `out = out + …`.** Concatenation
allocates a fresh buffer per step and abandons the old one: O(n²)
allocations and O(n²) bytes (with the default GC the abandoned buffers are
collectable, but the O(n²) traffic and peak are not; GC-free builds still
leak them). Rewritten into byte sinks: `an_msgs_json`,
`an_blocks_json`, `an_msg_text`, `an_msg_thinking`, `oa_body_chat`,
`oa_body_embeddings`, `oa_responses_text`, `datetime_format`,
`net_url_encode_pairs`, the `path_norm` join — 200 messages of 8 KB went
from 2105 ms to ~3 ms. The SDKs route through `json.ax`'s existing `JOut`
(one escaping implementation); `datetime` and `pathlib` use `StrBuf`
(`sb_new`/`sb_byte`/`sb_str`/`sb_text`, threaded by value like `Vec`)
rather than pulling the JSON DOM — and through it `net/codec.ax` — into
every program that formats a date. **Output is unchanged; every rewrite is
pinned byte-identical.**

**The trap the rewrites exposed:** a sink that may stay EMPTY must not end
with `store_u8(w.buf, w.n, 0)`. `JOut(buf=0, n=0, cap=0)` has a NULL
buffer until the first append, so a response with no text block — a pure
tool call, an empty accumulator — wrote its final NUL through NULL and
died later with `0xC0000005`. `an_msg_text`, `an_msg_thinking` and
`oa_responses_text` now return `""`; `msg-text-empty` is the pin. The
other sinks always write a literal first byte (`[`, `{"model":`), and
`sb_new`/`path_norm` allocate up front — those are safe by construction,
and the comment in each rewrite says which case it is.

## Vec[T] status (stdlib-todo §0.3)

The "generic heap container" that `collections`/`itertools` were waiting for
has two answers now.

- **`Vec` is the slot container** (the v0.44.0 slot-view discipline): a slot
  is 8 bytes — int/bool store natively, f64 through the `store_f64`/
  `load_f64` views (bisect/heapq's `_f` family are the worked examples),
  strings through `as_ptr`. `bisect`, `heapq`, `collections` and `itertools`
  are built on it, and the self-hosted compiler can compile it.
- **`TVec` is the any-type container** (unreleased, language-gaps A2): whole
  elements of ONE type, however wide — structs, tuples, strings, nested
  `TVec`s. See the next section.

Heterogeneous records still go through the tagged-slab pattern
(`stdlib/json.ax`); that needs an enum type (language-gaps B1), not a
container.

## tvec

`import * from "stdlib/tvec"` — `TVec`, a growable array of ANY one type.
`Vec` moves 8-byte slots; `TVec` moves whole elements. Each occupies
`sizeof(T)` bytes of one contiguous heap buffer and is copied with `memcpy`,
which is all an Aoxn value needs (assignment is a copy). Rust-compiler-only:
the module is written with `sizeof`, `addr_of` on any lvalue, and `ref`
parameters.

| | |
|---|---|
| `tvec_new() -> TVec` | empty vector |
| `tvec_with_capacity(sample, n) -> TVec` | empty, room for `n` elements the size of `sample` |
| `tvec_push(tv, x)` | append — **`ref tv`** |
| `tvec_push_all(tv, arr)` | append a whole fixed array |
| `tvec_insert(tv, i, x)` | insert at `i` |
| `tvec_pop(tv, out)` | remove the last element into `out` (`ref tv`, `ref out`) |
| `tvec_remove(tv, i, seed) -> T` | remove element `i`, answer it |
| `tvec_delete(tv, i)` | remove element `i`, discard it |
| `tvec_get(tv, i, seed) -> T` | read element `i` |
| `tvec_read(tv, i, out)` | read element `i` INTO the caller's variable (`ref out`) |
| `tvec_set(tv, i, x)` | overwrite element `i` |
| `tvec_last(tv, seed) -> T` | the last element |
| `tvec_len(tv)` / `tvec_cap(tv)` / `tvec_stride(tv)` | count / capacity / bytes per element |
| `tvec_addr(tv, i) -> int` | the element's address, valid until the next growth |
| `tvec_swap(tv, i, j)` / `tvec_reverse(tv)` | in place |
| `tvec_clear(tv)` / `tvec_truncate(tv, n)` / `tvec_free(tv)` | `free` leaves an empty vector |
| `tvec_from_array(arr) -> TVec` | copy a fixed array in |
| `tvec_to_array(tv, arr)` | copy exactly N elements out (`ref arr`) |
| `tvec_sort(tv, seed)` | stable; needs `<` on the element type |
| `tvec_sort_keyed(tv, keys)` | stable; ANY element type, by one int key per element in a parallel `Vec` |

Three rules, and the reasons:

- **Mutators take `ref tv`.** There is no `v = vec_push(v, x)` to forget; the
  `Vec` write-back rule does not apply. The call site spells the `ref`.
- **A function that answers an element takes a SEED.** Aoxn has no
  uninitialized locals and no default value for a struct, so
  `tvec_get(tv, i, seed)` copies `seed` into its result and overwrites it —
  pass any value of the element type. `tvec_read(tv, i, ref x)` skips that
  copy. A bare `None` cannot be pushed (the literal's type has no size):
  declare the element `T | None` and push that variable.
- **Sorting records goes through keys.** Structs have no `<`, and a
  `fn(T, T) -> bool` parameter cannot be instantiated, so `tvec_sort` covers
  int / float / string vectors and `tvec_sort_keyed(ref tv, ref keys)` covers
  everything: build one int key per element in a `Vec`, sort both together
  (`keys` comes back sorted too).

```Aoxn
zero = City(name="", pop=0)              # the seed
cities = tvec_new()
tvec_push(ref cities, City(name="Oslo", pop=700))
c = tvec_get(cities, 0, zero)
tvec_read(cities, 0, ref c)              # or straight into `c`
c.pop = c.pop + 12
tvec_set(cities, 0, c)
```

Indexing is unchecked, exactly like `Vec`. A `TVec` value is a handle —
`w = tv` shares the buffer — so an inner vector read out of an outer one is a
copy of its handle: push through it, then `tvec_set` the handle back.

Demo: `examples/tvec_demo.ax`. Tests: `tests/tvec.rs`.

## arena

`import * from "stdlib/arena"` — an opt-in **scoped, deterministic region
allocator**. It remains available with the automatic GC (language-gaps A3 is
closed for ordinary single-threaded Rust-built programs by the injected GC):
use the arena when memory has a known lifetime boundary, when you want
deterministic release/reuse at that boundary without waiting for a sweep, or in
GC-free builds (`aoxn c` + manual clang, selfhost, `AOXN_NO_GC=1`). A chunked
bump allocator hands out aligned blocks and strings that all die together at
`arena_reset` or `Arena.close`; because `Arena` has a `close` method,
`with arena_new() as a:` uses the existing C6 `with` cleanup on every exit path
(normal, return, raise, break/continue).

```aoxn
import * from "stdlib/arena"

def render(n: int) -> string:
    with arena_new() as a:
        id = arena_from_int(a, n)
        s = arena_concat3(a, "item-", id, ":ok")
        return arena_keep(s)          # copy out before the region is closed
```

API: `arena_new/new_cap`, `arena_alloc/zalloc/copy`, string builders
`arena_str/str_n/sub/concat/concat3/join[N]/from_int/from_float/from_bool`,
`arena_keep/keep_n`, the `ABuf` builder (`ab_new/len/reserve/byte/str/int/
float/text`), stats `arena_cap/used/served/allocs/resets/chunks`, and
`Arena.reset` / `Arena.close`. `arena_reset` makes all arena memory reusable at
once (chunks stay as the high-water mark) and returns bytes reclaimed;
`arena_close` frees chunks and the control block.

**Lifetime contract (not enforced):** arena pointers/strings are valid only
until the next reset/close; do not store them in a dict/Vec/struct and read
them later (`arena_keep` first); a `raise` payload built in the arena must be
`arena_keep`d; an arena is single-threaded. **What is reclaimed, and by what:**
the arena deterministically frees blocks/strings/ABuf buffers built in it at
reset/close. In GC-enabled Rust builds ordinary `+`, f-strings, `str(n)`,
`s[i]`, `s[a:b]`, `str_sub`, `dict`/`set`/enum/`Any`/`Vec`/`TVec`/`StrBuf`
allocations, `arena_keep` copies and arena chunks are also GC-tracked and
reclaimed once unreachable; GC-free builds keep the old never-freed behaviour
for those. Using a pointer after reset/close is still undefined even though GC
is enabled. See `docs/gc-notes.md` for the design, measured bounds and exact
boundaries; tests: `tests/gc.rs` (arena) and `tests/gc_auto.rs` (automatic GC).

## csv

`import * from "stdlib/csv.ax"` — RFC 4180 string tables. It is NOT a Python
`csv` clone: dialect parameters (`delimiter`, `quotechar`, `escapechar`,
`skipinitialspace`), QUOTE_ALL/NONE variants, streaming readers/writers and
type conversion do not exist.

```aoxn
t = csv_parse("name,note\r\nAlice,\"likes, commas\"\r\n")
print(csv_rows(t))             # 2
print(csv_get(t, 1, 1))        # likes, commas
print(csv_dumps(t))            # CRLF after every record
if csv_parse("a,\"unterminated").err != 0:
    print("malformed")
```

| API | meaning |
|---|---|
| `csv_parse(src) -> CsvTable` | parse one string; the table owns its rows |
| `csv_read_file(path)` | `err = 2` on I/O failure, `1` on malformed input |
| `csv_rows(t)` / `csv_cols(t, r)` / `csv_get(t, r, c)` | access; `csv_get` out of range answers `""` |
| `csv_max_cols(t)` | maximum row width |
| `csv_dumps(t)` / `csv_dumps_lf(t)` | serialize with CRLF (RFC/Python writer) or LF |
| `csv_row_text(fields)` | one serialized record, no line ending |
| `csv_free(t)` | free row buffers explicitly (GC-enabled builds also reclaim unreachable strings; GC-free builds still leak them) |

Rules and Python deltas:

- Commas delimit, `""` inside a quoted field is a literal quote, quoted
  fields may contain commas/CR/LF, and unquoted quotes are an error.
- CRLF and LF end records. A lone CR is NOT a record end (it stays in the
  field); Python's reader with `newline=''` behaves the same way.
- A blank line is a row with ZERO fields (Python `csv.reader` yields `[]`).
  `""` on a line is one row with ONE empty field.
- Empty fields and a trailing comma produce empty strings; a final record
  without a newline is accepted.
- Errors are values: `err = 1`, `msg`, and 1-based `line`/`col`. Nothing
  raises, so a caller can inspect the position.
- Serialization quotes a field only when it contains `,`, `"`, CR or LF
  (`QUOTE_MINIMAL`); a trailing CRLF is written after every row.
- `tests/csv.rs` compares the parsed field matrix AND the serialized bytes
  with Python's `csv` module for a fixture corpus when Python is available,
  plus a pinned Python-independent subset and the selfhost-built CLI.

## random

`import * from "stdlib/random.ax"` — deterministic, documented,
NON-CRYPTOGRAPHIC Park–Miller MINSTD (multiplier 16807, modulus 2^31−1).
There is deliberately no system-entropy API and no time seed: a time seed
pretending to be secure is worse than no API. Same seed → same sequence on
every OS and process; the algorithm is not Python's Mersenne Twister.

```aoxn
r = random_seed(42)
r = random_next(r)          # r.value in 1..2147483646
r = random_below(r, 100)    # uniform [0, 100), rejection-sampled
r = random_range(r, 10, 20) # uniform [10, 20] inclusive
r = random_float_next(r)    # r.fval in [0.0, 1.0)
r = random_float_range(r, 5.0, 10.0)   # r.fval in [5.0, 10.0)
```

- `random_below` rejects the tail (`limit = M - M % bound`) so there is no
  modulo bias.
- An invalid bound (`<= 0`, `> 2147483646`, inverted range, empty float
  range) sets `error = 1` and does NOT advance the state.
- `random_float(r)` returns a bare float from the current `r.value` (call
  `random_next` first); `random_float_next`/`random_float_range` return the
  state because a float return cannot carry an error, with the value in
  `.fval`.
- `tests/random.rs` pins the seed-42 vector, range edges, error-without-
  advance, and cross-process determinism.

## socket

`import * from "stdlib/socket.ax"` — minimal blocking IPv4 TCP. NO DNS
(literal addresses only), UDP, IPv6, TLS, timeouts or non-blocking modes.
Windows links `-l ws2_32`; Linux needs no extra flag.

```aoxn
s = socket_listen(9000, 4)          # all interfaces; NO SO_REUSEADDR
c = socket_accept(s)
buf = malloc(256)
n = socket_recv_line(c.fd, buf, 256)
socket_send_str(c.fd, "echo:" + as_string(buf) + "\n")
socket_close(c)
socket_close(s)
```

| API | notes |
|---|---|
| `socket_init()` | Winsock WSAStartup on Windows; no-op on Linux |
| `socket_connect("127.0.0.1", port)` | `Sock{fd,err,msg}`; DNS is rejected |
| `socket_listen(port, backlog)` / `socket_accept(ls)` | value errors, no reuse-address |
| `socket_send_bytes(fd, ptr, n)` / `socket_send_str` | loops partial sends |
| `socket_recv(fd, buf, cap)` | one read: bytes, 0 EOF, -1 error |
| `socket_recv_all` / `socket_recv_line` | loop/EOF and newline helpers |
| `socket_close(s)` | closesocket / close |

Platform discipline: every Windows and POSIX call is made inside a function
guarded by `target_os()`; `sk_i32` maps zero-extended Windows `int` returns;
`__errno_location` is used only on POSIX. Windows default listeners avoid
`SO_REUSEADDR` (it would allow listener hijacking). `tests/socket.rs` runs
real loopback traffic in both directions (Aoxn server + Rust client, Rust
server + Aoxn client), a refused connection and a bind conflict. Those runs
are on Windows in this workspace; the Linux branch is implemented and has
not been executed natively here.

## re

`import * from "stdlib/re.ax"` — a **backtracking** regular-expression matcher
covering a Python `re` subset (roadmap `docs/stdlib-todo.md` §2 #11). It is NOT
a DFA/NFA and makes no performance promise; it is anchored to text-extraction
use cases (HTML/XML tag bodies, log scraping). Pure Aoxn, no externs, no link
libraries, and inside the self-host subset (pinned by `tests/re.rs`).

```aoxn
m = re_search(re_compile("[0-9]+"), "order 42 shipped", 0)
print(re_group(m, 0))                       # 42
m = re_match("(\\w+)@(\\w+)", "user@host")   # anchored at start
print(re_group(m, 1) + " / " + re_group(m, 2))
print(re_sub("(\\w+) (\\w+)", "\\2 \\1", "hello world"))   # world hello
v = re_findall("\\d+", "a1 b22 c333")        # Vec of strings
sp = re_split("[,;]", "a,b;c")              # Vec of strings
```

Supported syntax: literals, `.` (any byte except `\n`), `|`, groups `(...)` and
non-capturing `(?:...)`, quantifiers `* + ? {m} {m,} {m,n}` each with a lazy `?`
suffix, anchors `^ $`, boundaries `\b \B`, classes `[...]` / `[^...]` with
ranges, and escapes `\d \w \s \D \W \S \n \t \r \f \v \a \0` plus escaped
punctuation.

Rejected with a clean compile error (`Re.err == 1`, never a silent misparse):
pattern backreferences `\1..\9`, lookahead/lookbehind, named groups, inline
flags `(?i)`, and `\xHH`/`\uHHHH`/`\U........`/`\N{..}`. POSIX classes
`[[:alpha:]]` are not special — they parse as ordinary literal classes, exactly
as Python does. No MULTILINE/IGNORECASE/DOTALL: `^`/`$` anchor the whole subject
and `$` also matches just before a single trailing `\n` (Python defaults).

| API | notes |
|---|---|
| `re_compile(p) -> Re` | `Re{prog,ncap,nslots,err,msg}`; check `.err` |
| `re_exec(r, s, start)` | anchored at `start` |
| `re_search(r, s, start)` | scans forward from `start` |
| `re_match(p, s)` / `re_fullmatch(p, s)` | compile + anchored / whole-string |
| `re_group(m, g)` / `re_start` / `re_end` / `re_groups` | group 0 = whole match; unset group = `""` / `-1` |
| `re_findall(p, s) -> Vec` | whole matches if no group, else group 1 |
| `re_sub(p, repl, s) -> string` | replaces all; see replacement rules below |
| `re_split(p, s) -> Vec` | drops separators (Python without groups) |

Semantics / degradations (deliberate, documented):
- **Bytes, not characters.** `.` and classes operate on bytes (`len` is
  `strlen`); UTF-8 text matches byte-wise, like the rest of the stdlib.
- **`re_findall` multi-group tuples are not representable** (no tuple type):
  with >=1 group it returns group 1. Use a `re_search` loop + `re_group` for
  the other groups.
- **Replacement** follows Python: `\1..\9` (single digit) and `\g<N>`
  (incl. `\g<0>` = whole match) are backreferences; `\0` is a NUL octal escape
  (NOT group 0) — and a NUL truncates every Aoxn string builtin, so prefer
  `\g<0>`; `\\ \n \t \r` are escapes; any other backslash escape is left alone.
- **Empty matches advance by one** in `findall`/`sub`/`split`, so `x*` over
  `"abc"` yields `-a-b-c-` in `sub`, matching Python.

Implementation: the pattern compiles to a flat 4-slot-per-instruction program
and runs on an explicit backtracking stack `(pc, pos, trail-height)` with a
capture-undo trail — no recursion, so `.*` over a long subject cannot overflow
the C stack. `tests/re.rs` pins canonical vectors and differentially compares
match/search/fullmatch/findall/sub/split against Python's `re` when Python is
available, plus a selfhost-compilable check.

## sys

`import * from "stdlib/sys"` — the feasible subset of Python's `sys`
(roadmap §2 #24). Thin wrappers over builtins that already exist; no externs,
no link flags, selfhost-compilable (pinned by `tests/sys.rs`).

| API | notes |
|---|---|
| `sys_argv() -> Vec` | string slots (`vec_get_str`); excludes the program path |
| `sys_argc() -> int` | `argc()` |
| `sys_platform() -> string` | `target_os()`: `"windows"` / `"linux"` / `"other"` |
| `sys_executable() -> string` | `exe_path()` |
| `sys_exit(code)` | `exit(code)` |
| `sys_maxsize() -> int` | 9223372036854775807 (64-bit slots) |

Not present, deliberately: `sys.stdin` (the language has no console input),
`sys.version` (use the CLI's `aoxn version`), `sys.path` / `sys.modules`
(imports are resolved at compile time), `sys.environ` (use `stdlib/os`).

## argparse

`import * from "stdlib/argparse"` — command-line parsing as a flat spec table
(roadmap §2 #25). Python's class/namespace API is not expressible; the result
is a `dict[string]` and errors are VALUES (`res.err != ""`), never raises.
Uses v0.40.0 `dict[V]`, which stage 2 covers; byte scans use `load_u8`, so the
module stays selfhost-compilable (pinned by `tests/argparse.rs` and the
combined selfhost pin in `tests/unittest.rs`).

```aoxn
ap = ap_new("demo", "test parser")
ap = ap_flag(ap, "verbose", "v", "chatty")
ap = ap_opt(ap, "output", "o", "out.txt", "output file")
ap = ap_pos(ap, "input", 1, "input file")
res = ap_parse(ap, sys_argv())
if res.help_requested == 1:
    print(ap_help(ap))
elif res.err != "":
    print("ERR " + res.err)
else:
    print(ap_get(res, "output", ""), ap_to_int(ap_get(res, "count", "1"), 1))
```

Supported spellings: `--name value`, `--name=value`, `-n value`, `-nvalue`,
`--` (end of options), `-h`/`--help` (sets `help_requested` and short-circuits
the required-argument check). Flags answer `"1"`/`"0"`. Unknown options,
missing values, missing required arguments and surplus positionals each set a
distinct `res.err` message.

Not supported: subparsers, `nargs`/append actions, `type=` callbacks, mutually
exclusive groups, long-name abbreviation. Convert values yourself with
`ap_to_int(s, dflt)` / `to_float`.

## logging

`import * from "stdlib/logging"` — level-filtered logging to stdout and/or an
append-mode file (roadmap §2 #26). Depends on `stdlib/datetime` for the
timestamp; file I/O goes through the CRT `fopen`/`fwrite` externs already
declared in `stdlib.ax`. Selfhost-compilable.

```aoxn
lg = log_new("app")                 # level INFO, stdout on
lg = log_set_level(lg, LOG_DEBUG())
lg = log_add_file(lg, "app.log")    # write-back; keeps stdout too
lg = log_set_stdout(lg, 0)          # file only
log_info(lg, "started")
log_error(lg, "disk full")
```

Line format: `YYYY-MM-DD HH:MM:SS LEVEL name: message` (local time). Levels:
`LOG_DEBUG()` 10, `LOG_INFO()` 20, `LOG_WARNING()` 30, `LOG_ERROR()` 40,
`LOG_CRITICAL()` 50; `log_level_name(level)` renders the name. The two
channels are independent — a logger with both keeps writing to the file when
stdout is re-enabled. No handlers/formatters/propagation hierarchy, no
rotation, no `logging.config`.

## unittest

`import * from "stdlib/unittest"` — a test-suite registry with raise-based
assertions (roadmap §2 #31, degraded form). No classes/fixtures/`with`; a test
is a `fn() -> void` registered by name. Selfhost-compilable (pinned by
`tests/unittest.rs`, including a combined sys+argparse+logging+unittest driver
through the selfhost CLI).

```aoxn
def t_math():
    ut_assert_eq_i(6 * 7, 42, "mul")

s = ut_suite()
s = ut_add(s, "math", t_math)
r = ut_run(s)          # prints PASS/FAIL per test + TOTAL line
exit(r.failed)
```

`ut_run` isolates failures: a raising test is caught (`try`/`except`), printed
as `FAIL name: message`, and the suite continues. Assertions:
`ut_assert_true(cond, msg)`, `ut_assert_eq_i/_s/_f(a, b, msg)`,
`ut_assert_raises(f, msg)` (fails when `f` does NOT raise). Report:
`TestReport{total, passed, failed}`. This does not replace `cargo test`
(`tests/*.rs`) — it is for language-level self-tests.

### Running test files: `aoxn test <file.ax|dir>`

`aoxn test` (unreleased, Rust CLI only) discovers the entry file's
`def test_*` functions and runs them — no hand-written driver. Given a
directory instead, it runs every `test_*.ax` directly inside it (byte-sorted,
no recursion) and ends with `SUMMARY files=N failed_suites=M`:

```aoxn
# suite.ax — no main needed
import * from "stdlib/unittest"

def test_math():
    ut_assert_eq_i(6 * 7, 42, "mul")

def test_raises():
    ut_assert_raises(fail_hard, "must raise")

def fail_hard():
    raise "expected"
```

```
$ aoxn test suite.ax
PASS test_math
PASS test_raises
TOTAL 2 PASSED 2 FAILED 0
```

A collectible test is a top-level non-extern `def test_*` with no params, no
generics and a `void` return; anything else named `test_*` is a named
diagnostic rather than a silent skip. discovery reads the AST only (no
clang); only the ENTRY file is searched (imported modules' tests are not
collected). The runner generates a driver in the cache directory that
imports the entry selectively by absolute path, so a suite file may still
declare its own `main`; the exit code is 1 when any test failed, else 0. The
directory mode repeats this per `test_*.ax`, continues past a failing suite,
and stops at the first suite that will not compile (a compile error is not a
test result). `--json`, `-l/-L`, `--O0..--O3` pass through like the other
commands. Example: `examples/test_demo.ax`.

## collections

`import * from "stdlib/collections"` — deque, Counter and defaultdict helpers
(roadmap §2 #12) on the slot-view Vec base (§0.3). No externs, selfhost-
compilable (pinned by `tests/collections.rs`).

- **Deque** — a ring buffer of 8-byte slots: `dq_new`, `dq_push_back`,
  `dq_push_front`, `dq_pop_front`, `dq_pop_back`, `dq_get`, `dq_len`,
  `dq_free`, plus `_str` variants. Pops answer `DqPop{dq, value, ok}` —
  write-back the deque; `ok == 0` on an empty deque leaves it unchanged.
  Growth copies through `(head + i) % cap`, so amortized O(1) ends.
- **Counter** — over `dict[int]`: `counter_new`, `counter_add(c, key)`,
  `counter_add_n(c, key, n)`, `counter_get(c, key)` (0 when missing),
  `counter_total`, `counter_most_common(c, n) -> CountList{keys, counts, n}`
  (stable selection sort; ties keep insertion order; `n < 0` = all).
- **defaultdict** — `dd_int_get(d, key, dflt)` / `dd_str_get(d, key, dflt)`
  insert the default on a missing key and answer it.
- **OrderedDict** — `dict[V]` already iterates in insertion order; the extra
  operation is `od_move_to_end_i(d, key)` / `od_move_to_end_s(d, key)`
  (delete + reinsert). Lookup stays the runtime's O(n) scan — see the
  roadmap's scale note.

## itertools

`import * from "stdlib/itertools"` — batch forms of the iterator recipes
(roadmap §2 #13). **No `yield` in the language, so every API returns a
materialized container** — infinite iterators become `take(n)` generators.
No externs, selfhost-compilable; `tests/itertools.rs` pins exact output and
differentially compares permutation/combination ORDER against CPython.

| API | shape |
|---|---|
| `it_chain(a, b)` / `it_zip(a, b)` | `Vec` / `PairList{left, right, n}` (zip truncates) |
| `it_repeat(x, n)` / `it_range(start, stop, step)` | `Vec`; step 0 → empty |
| `it_take(v, n)` / `it_count(start, step, n)` / `it_cycle(v, n)` | `Vec` |
| `it_accumulate(v)` | `Vec` of running sums |
| `it_product(a, b)` | `PairList`, a-major order |
| `it_permutations(v)` | `PermList{rows: VecVec, n}` — Python index order |
| `it_combinations(v, r)` | `PermList`; `r < 0` or `r > n` → empty |

Guards: `it_permutations` answers empty for `n > 9` (9! = 362880 rows is the
practical ceiling); `n == 0` yields one empty row, like Python. Rows are
COPIED into the `VecVec` (`iv_copy`) — sharing a working buffer would alias
every row.

## shutil

`import * from "stdlib/shutil"` — high-level file operations (roadmap §2 #3).
Composes `stdlib/os` + `stdlib/pathlib`; declares NO externs of its own, so
both platforms work by construction and no `-l` flags are needed. Paths are
built with `path_join`. Selfhost-compilable; `tests/shutil.rs` exercises a
real temp tree.

| API | behavior |
|---|---|
| `shutil_copyfile(src, dst)` | overwrites; refuses directories |
| `shutil_copytree(src, dst)` | recursive; merges into an existing dst dir |
| `shutil_rmtree(path)` | recursive delete of a file or directory |
| `shutil_move(src, dst)` | `os_rename`, falling back to copy+delete |

Safety (the roadmap's two requirements): reparse points (symlinks/junctions)
are NEVER followed — copytree skips link children and refuses a link root,
rmtree removes the link itself — and a depth cap (`SHUTIL_MAX_DEPTH()`, 64)
bounds the recursion regardless. Deletion is path-based (`os.ax` exposes no
`dirfd`/`openat`/`unlinkat`), so a concurrent symlink swap inside the tree is
a residual TOCTOU surface the link guard narrows but cannot fully close.
Errors are values (`False`), not raises.
No archive support, no `which()`, no `disk_usage()`, no `ignore_errors`
callback.

## net

`import * from "stdlib/net"` — the urllib-style URL layer plus a thin HTTP
facade (roadmap §2 #16). Two halves:

**Pure URL tools** (no platform calls, work everywhere, selfhost-compilable):
`url_parse(s) -> Url{scheme, host, port, path, query, fragment, ok}`,
`url_build(u)`, `url_quote` / `url_quote_safe` / `url_quote_plus`,
`url_unquote` / `url_unquote_plus`, `url_query_parse(qs) -> QueryList{keys,
vals, n}` and `url_query_encode(keys, vals)`. Defaults: http 80, https 443,
other schemes 0; an empty path normalizes to `/`; bracketed IPv6 hosts are
supported. `tests/net.rs` differentially compares the codecs and parse fields
against CPython `urllib.parse`. **Error semantics**: every invalid input
answers a CLEAN zero `Url` (`ok = 0`, all fields empty) — never a
half-filled one; a scheme-less input keeps the WHOLE input in `path`
(`ok = 0`), exactly like `urlsplit`.

**HTTP facade** over the platform transport (`stdlib/net/http.ax`):
`http_get(url)`, `http_post(url, body, content_type)`,
`http_request(method, url, headers, body)` → `HttpResponse{status, body,
request_id, retry_after, location, err, errmsg}`, and `http_ok(r)`.
Windows links `-l winhttp` (unchanged). Linux uses an opt-in
libcurl Rust bridge; macOS uses the same bridge. Linux applications must add
`import * from "stdlib/net/http_linux"` alongside `import * from "stdlib/net"`,
then run `aoxn run app.ax` without -l winhttp. Install rustc and libcurl
development/link files plus CA certificates (Debian/Ubuntu:
`sudo apt-get install libcurl4-openssl-dev ca-certificates`); clang and system C
development tools are required as usual. rustc propagates -lcurl. macOS instead
imports stdlib/net/http_macos. Both load http_macos_native.rs, now cfg-enabled
for Linux/macOS; http.ax dispatches through net_curl_* helpers. Missing provider
imports can fail with unresolved aoxn_http_* link symbols, not a guaranteed
runtime error. The selfhost CLI cannot load .rs providers; Windows needs neither.
This batch is validated natively on 2026-11-16 (PR #11); historical macOS 2026-11-15 CI does
not validate this changed bridge. Timeouts: 5 s connect / 30 s receive. Errors are values. The facade does not expose arbitrary response
headers or redirect policy — drop to `net_http_request` /
`net_header_value` / `net_http_no_redirects` for those. Transport detail:
WinHTTP rejects an EMPTY header block with error 87, so both request paths
skip `WinHttpAddRequestHeaders` when no extra headers are given (a plain
GET used to fail because of this).

Python deltas: no `urljoin`, no userinfo (`user:pass@host` → `ok = 0`), no
encoding parameter (bytes in, bytes out), duplicate query keys stay in order
(no list-of-lists), no Request/opener objects.

## threading

`import * from "stdlib/threading"` — minimal threads and mutexes (roadmap
§2 #18). A worker is `fn(int) -> int`: one pointer-width argument, one
return; shared state travels as a heap address (no closures). The fn address
rides to the OS as an int (`to_int(f)`) — the escape hatch the extern layer's
own error message documents, ABI-correct on x86-64.

| API | notes |
|---|---|
| `thread_spawn(f, arg) -> Thread` | `Thread{handle, err, result, joined}` |
| `thread_join(t) -> Thread` | write-back; result lands in `.result` |
| `thread_sleep_ms(ms)` | delegates to `stdlib/time` |
| `mutex_new() -> Mutex` / `mutex_lock` / `mutex_unlock` / `mutex_free` | 0 = ok |

Windows: CreateThread / WaitForSingleObject / GetExitCodeThread /
CreateMutexW / ReleaseMutex (kernel32, no `-l`). Linux: pthread_create /
pthread_join / pthread_mutex_* (the mutex slab is 64 zeroed bytes). Every
platform call is guarded inside its own function (the os.ax idiom), pinned
by the Linux-simulation symbol check in `tests/stdlib_defect_pins.rs`.
Windows worker returns are DWORDs — keep them within 32 bits. No TLS,
condition variables, RW locks, detach or cancellation. `tests/threading.rs`
runs a 4-thread × 1000-increment mutex counter (expects exactly 4000) on both
platforms and through the selfhost CLI.

## futures

`import * from "stdlib/futures"` — a concurrent.futures SUBSET (roadmap
§2 #20), built on threading. **Not a ThreadPoolExecutor**: no executor
object, queue, shutdown, timeouts, callbacks or `as_completed`, and no
process pool (§4 decision). A task is `fn(int) -> int` + one int argument.

```aoxn
fu = fut_submit(worker, 42)     # spawn now
fu = fut_wait(fu)               # join later (write-back)
print(fut_result(fu))           # wait-if-needed + read

r = fut_parallel(worker, args)  # one thread per element, results in order
print(r.errors, vec_get(r.values, 0))
```

`fut_parallel` caps concurrency at `FUT_MAX_THREADS()` (64); elements beyond
the cap run inline on the calling thread. A failed spawn leaves
`Future.th.err = 1` / result 0 and counts in `FutResults.errors`. Nothing
raises. Same platforms and link flags as threading; selfhost-compilable.

### Linux HTTP 使用提示（未发布）

应用同时导入 stdlib/net（或原始 http/SDK）和 stdlib/net/http_linux，使用 rustc、
libcurl 开发文件及 CA 证书，运行 aoxn run app.ax，不传 -l winhttp。共享 libcurl
桥自动传播 -lcurl；漏导入可能链接失败。Windows 不变，macOS 用 http_macos。
本批新增 Linux 原生运行验证待完成，历史 macOS 成功不验证修改后的共享桥。
