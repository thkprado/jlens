# Performance notes: 0.40

How the measurements of roadmap 0.40 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, whose table the tag keeps in
[the roadmap](https://github.com/thkprado/jlens/blob/v0.40.0/docs/src/architecture/roadmap.md#040-what-the-java-adoption-shows);
[the roadmap's history](../src/architecture/roadmap-history.md#040) sums it up.

## #1: the memory a document holds

**What it costs, and where.** Nothing on the evaluation's path: `Document::memory_size` walks a
document only when asked, and mimalloc's counters of committed memory are kept by mimalloc at each
commit and decommit, with or without `MI_STAT`. The C API and the Python package keep one count of
a conversion per document and count the threads that keep one: an atomic addition when a thread
converts the document, a subtraction when it drops the conversion.

**Why the walk is not made with the document.** Timed on the Ryzen (Windows, release), 16.3 MB of
text, 80,000 items of eight fields with longer strings than below: `Document::parse` 85 ms, the
walk 20 ms, three runs each. The walk reads memory the parse wrote, so skipping the division of a
share where an allocation has one holder changed nothing (20 ms). Made with every document, it
would have added a quarter to the conversion; made on the first call that asks, it costs only
those who ask.

**The count against the allocator.** Through the C API, in one process with nothing else running
(a temporary test, removed): the text built with its capacity reserved, so that the freed buffers
of a growing `String` are not there for the conversion to reuse, then copied into a buffer and
taken by `jlens_document_take`; `jlens_native_memory` read before and after, the text added to
the difference as it was allocated before. 19.7 MB of text, 80,000 items of the guide's eight
fields (`id`, `sku`, `name`, `price`, `qty`, `tags` of three strings, `attrs` of three fields,
`note`), Windows, release:

| Document | Counted (`jlens_document_memory`) | Committed (difference + text) | Counted / committed |
|---|---|---|---|
| whole | 106.7 MB (5.41 times the text) | 124.6 MB (6.32) | 0.86 |
| cut to `items.price` | 33.1 MB (1.68) | 31.7 MB (1.61) | 1.04 |

The allocator rounds each allocation up to a size class, and the parse leaves memory it freed (an
array's items grown by doubling, the table of keys) committed for reuse. A first run without the
text's capacity reserved gave 1.20 for the whole document, the conversion reusing what the text's
growth had freed: a difference of commits is only a measure in a process that has freed little
before it.

## #13: the leads 0.39's measure left

### The Windows build's cost on the shortest evaluations

On the Ryzen, left idle (2026-12-12), Windows, Rust 1.100.1.

**Not the allocator.** A probe of `evaluate_document` on `orders-200.json` (a counting global
allocator, the median of 15 samples of 200,000 evaluations), built against 0.37.0, 0.38.0,
0.39.0 and HEAD (`18148a9`): the same allocations in each, two for `customer.name` (its string,
11 bytes, and the root frame, 112) and one for `1`. The times, with the counting allocator: `1`
135–138, 147–152, 164 and 162–166 ns; `customer.name` 230, 250, 256–266 and 255 ns. The cost is
the evaluation's fixed part, and `1` shows it best. Five commits between 0.38.0 and 0.39.0 read
152, 163, 156 and 164 ns for `1`: steps, with the layout moving them.

**Work, not placement.** The same probe built under Linux in WSL and run under callgrind
(valgrind 3.28 from Homebrew), 20,000 evaluations less none: `1` 902 instructions an evaluation
in 0.37.0, 1,075 at HEAD (+173); `customer.name` 1,391 and 1,585 (+194). Under Linux the time
of `path` reads level all the same (0.39 #32); the same instructions cost more under Windows,
whose convention for calls moves more through memory.

**Where.** Per function, then per instruction (`--dump-instr=yes`, `addr2line`), for `1`:
`evaluate_above`, a call of its own since 0.39 #39 runs the evaluation on a grown stack when
called below the floor, about 60 for its prologue, epilogue and ten arguments; the result,
`Result<(Value, R)>`, moved through a `match` and a `?`, about 40; the root frame's bindings
dropped twice since 0.38 #21 (`mem::replace`, then the frame's drop), the drop of `Vars` a call
of 23 instructions even for `Empty`, 37; #39's check in the frame's drop, 11. The evaluator's
fields (52) and the root frame (54) cost what they did.

**The variants**, `1` on Windows with the probe:

| Variant | Instructions (`1`) | Time (`1`) | Taken |
|---|---:|---:|---|
| HEAD | 1,075 | 162–170 ns | |
| `evaluate_above` inlined (`inline(always)`), both its callers | — | 153–164 ns | no: the probe 22 KB larger (3,015,168 → 3,037,696 bytes) for one instantiation, of which each package makes several |
| one caller: the grown stack calls the entry again | 1,073 | 160–162 ns | no: the call moves to the entry |
| the root's bindings replaced only when it binds something, the result only on a read failure | 1,027 | 152–158 ns | yes |

The third, `cargo xtask ab HEAD .`, 10 rounds: with `document` twice, `path` +1.2% and −1.6%
(fastest −0.8% and −0.4%), with `evaluate` −1.6%; `regex over a long text` +0.3%, +5.3% and
+4.3%, every other case within ±3.3% (`tuples` +3.3% then +0.1%). Built aligned (the HEAD program
moved aside), `document`: `path` −5.1% (254 → 241 ns), `regex over a long text` −6.0%, `names
over items` −1.1%; the regex case follows the plain build's layout, as before. `customer.name`
1,537 instructions under Linux.

**Left.** 125 of the 173 instructions stay: the entry's call is the price of #39 (writing the
result and dropping what the evaluation read on a grown stack), and inlining it twice the price
in size above; the rest is what 0.38 and 0.39 check at each evaluation. About 10 ns of an
evaluation of a quarter of a microsecond under Windows, nothing measurable under Linux.

### The plain x86_64 Linux wheel with Python values

0.39 #32 found the plain wheel 3 to 8% slower than 0.38.0's with Python values in every run, and
level built aligned. Counted under callgrind in WSL (Python 3.14.8, wheels of v0.38.0 and v0.39.0
built with `maturin build --release`, `PYTHONHASHSEED=0`, 2,000 calls of `evaluate` on
`orders-200.json` less none): `customer.name` 5,207 → 5,550 instructions a call in the library
(+343), `max and min` 527,843 → 560,638 (+32,795, +6.2%; +4.8% of the whole call). So it is work
as well as placement: the aligned builds hid it, the M1 too.

Per function, for `max and min`: `Object::read_field` 45,238 → 76,073, the rest the features of
0.39 (`guardrails`' counts +1,614, the signatures' `array_arg` +1,487, the binding's reading of a
field +1,202). `read_field` asks whether a key holds U+FFFD, for a key a binding would have
written otherwise (0.39 #24); #31 put the search for its first byte, `0xEF`, before that of the
character, and that search goes byte by byte through every key at every field read from a
source: 77 instructions a read, for the 400 reads of the case. `str::is_ascii` first, which
reads a word at a time, and the search only for a key that is not ASCII: 541,626 (+30 a read);
without any test, 529,790. Kept: a key that holds U+FFFD is never ASCII, so the result is the
same.

What would make the test free changes more than its cost: asking only after the source misses
the key would read, from an object that holds both U+FFFD and a lone surrogate as keys, the first
where reading the level whole gives the one the binding writes last; carrying the answer from the
expression's names would change every caller of `Object::get`.

**Timed**, with #13's other change (the evaluation's entry, above): `python.py ab`, five rounds,
the wheels of 18148a9 and 93eb68a, each built from a `git archive` in a target directory of its
own. Plain: every case within ±2.7% with Python values (`max and min` +0.5%, 64.3 → 64.6 µs);
against a `Document` `path` −3.7%, marked, `max and min` −3.1%, the rest within ±3%. Built
aligned (`-align-all-functions=6`, `-align-all-nofallthru-blocks=5`): `max and min` −4.1% with
Python values (63.1 → 60.5 µs), every other case within ±2.7% but `regex over a long text`
−10% in both modes (161 → 145 µs), the bimodal case of 0.30, which the change does not reach.
Natively under Windows (`cargo xtask ab HEAD . --mode source`, 10 rounds): `max and min` +0.5%,
every case within ±2.5% but `recursion` −3.6%.

A first timing in the session had read +9% plain and level aligned: its wheels shared one target
directory, and cargo, which hashes a path source relative to its workspace, took a `git archive`
(files dated at their commit) for unchanged and kept the last build's library. Its "HEAD" was the
variant without the test, and both of its aligned wheels the same library. Hash the installed
`.so` of every wheel compared.

**Why the plain wheel is sensitive.** `perf` in WSL reads the Zen 2 counters (`cycles`,
`instructions`, and raw events: `r02AA` ops dispatched from the op cache, `r01AA` from the
decoders), counted per call of `max and min` as 20,000 calls less none, three runs:

| wheel | instructions | cycles | ops from the op cache | from the decoders | µs |
|---|---|---|---|---|---|
| 18148a9 plain | 713,807 | 265,729 | 434,066 | 218,228 | 63.4–63.8 |
| 93eb68a plain | 694,806 | 270,122 | 236,626 | 412,038 | 64.6–64.8 |
| 18148a9 aligned | 713,802 | 265,413 | 380,735 | 274,292 | 63.1–63.2 |
| 93eb68a aligned | 694,805 | 253,371 | 528,451 | 113,158 | 60.6–61.2 |

19,000 fewer instructions a call in both layouts; the time follows the share the op cache
delivers, from 36% to 82% of the ops. Sampled on `r01AA`, the decoded ops spread over the same
functions in the same proportions in a fast and a slow build, Python's own included: no one
function is placed badly; the code that runs at every item (about 180 lines of 64 bytes, 270
entries of the op cache's 512) fits it or not by how its lines fall in the cache's sets, which
any change to the library moves. That is the placement 0.39 saw, now told: a front-end limit,
not work. Left: a release's plain wheel may land on either side; only a layout chosen from a
profile (PGO) would choose it.

### The M1's leads

On the M1 (2026-12-12), thermal pressure nominal at each step; Rust 1.100.1, Node.js 24.23.0,
OpenJDK 25.0.5.1, Python 3.14.10. Three builds of each package, from clones of v0.38.0 (the
leads' reference), v0.39.0 and `20b939f` (HEAD, with the x86_64 part's two changes). Scripts and
logs: M1 `~/workspaces/logs/040-13/` (`m040-13.sh`, `var.sh` for the variants, `probe.sh` for the
native probe, `sample.sh`).

**WebAssembly's `evaluate`: work, fixed by the x86_64 part.** `compare.mjs --pkg --engines
jsonata-js`, four processes of each build, in turn (a different order each round). v0.39.0
reproduces the lead against v0.38.0: `names over items` 29.0 → 30.4 µs (+4.8%), `max and min`
67.2 → 70.0 µs (+4.2%). HEAD reads 29.6 and 68.1 µs: −2.6% and −2.8% against v0.39.0, +2.1% and
+1.3% against v0.38.0, where every other case of `evaluate` reads −2.0 to +2.9% (the index cases
by a tenth of a microsecond, the table's resolution). `evaluate` reads the JavaScript input
through a source, as Python's does, and the source's field reads ran 0.39 #31's search of every
key for U+FFFD's first byte; `is_ascii` first (above) took it back. `evaluateJson` and
`evaluateDocument` within ±2% of both but `transform` against a `Document`, −3.5% against
v0.38.0, and jsonata-js 2.3.3, the control, within −1.8 to +2.8%.

**Python's fixed cost: the end of `evaluate`, out of line.** `timeit` of a call with Python
values on `orders-200.json`, best of seven repeats of 200,000, four rounds in turn: `1` 220–225
ns for v0.38.0, 253–257 for v0.39.0 and 253–258 for HEAD; `customer.name` 429–433, 466–476 and
463–471. On the M1 the cost is +32 ns, where 0.39 #31 saw +35 ns on the Ryzen. It is not the
core's: a native probe (`evaluate_document` and `evaluate_with`, median of 15 samples of 200,000)
reads `1` against a `Document` 60–61 ns in v0.38.0 and in HEAD (67 in v0.39.0, which the x86_64
part's entry took back). Nor more work: under callgrind in WSL the whole call of `1` runs 2,231
instructions for v0.38.0, 2,496 for v0.39.0 and 2,096 for HEAD.

`sample` on the M1, a loop of `1` for six seconds per build, about 4,380 samples each: the
binding's `evaluate`, with what is inlined in it, 273 samples for v0.38.0 (about 14 ns a call)
and 575 for HEAD (33 ns); the core's entry level (404, and 139 + 278 for HEAD, whose entry is
`evaluate_above`); `bindings` 532 and 574. On x86 the same function runs only 46 instructions
more (248 → 294). What 0.39 #46 put there: after every evaluation, a call to `fatal` with the
result's error, if any (an exception that is not an `Exception`, which a host function kept),
and a take of the reading's `RefCell` (one a key's `__eq__` raised). Variants of HEAD, each its
own wheel, timed in turn with HEAD and v0.38.0:

| Variant | `1` | `customer.name` |
|---|---:|---:|
| HEAD | 252–254 ns | 461–472 ns |
| without the two checks (not correct: a measure of their cost) | 235–239 ns | 441–450 ns |
| the checks only when the evaluation failed, a host function was bound or a read kept an exception | 241–243 ns | 449–457 ns |
| the same, the checks and the error's conversion in a function of their own, `#[cold]` | 240–245 ns | 452–463 ns |
| v0.38.0 | 220–225 ns | 424–436 ns |

The last is kept: every result as before, the checks run where they can find something, and the
common path no longer carries their code. Sampled again, the binding's `evaluate` reads 282
samples, v0.38.0's share. Under callgrind 2,062 instructions a call (−35). `python.py ab`, five
rounds, HEAD against it: with Python values `path` −2.6% (556 → 541 ns), the index cases −1.8
and −1.9%, every other case within ±1% but `distinct items` +2.8%; against a `Document`,
`names over items` +4.4%, marked (1.94 → 2.03 µs), every other case within ±1.4%. The
`Document` path does not run the changed function (`evaluate_document` is a method of its own):
the wheel's layout moved, as any change to the library moves it.

**Left**, about 15 ns of the 32: the drop of the source's `Level` (55 → 144 samples, the same
code as v0.38.0's), the core's entry (#39's price, as under Windows), the options' closure
(117 → 142, an eleventh keyword argument, `max_backtrack_stack`), and the frame's drop (57 → 96).
None is a check that could move: spread over the call, as the fixed cost of the features 0.39
added.

**Java's `items[price > 98].id` against a `Document`: placement.** `cargo xtask java-compare ab`,
part `documents`, five rounds, the JARs of v0.38.0 and HEAD: marked again, 40.7 → 42.9 µs
(+5.4%), `$sum(items.price)` +3.5%, every other case within ±3.6%. Natively the case is faster:
the probe above on the harness's document of 1,000 items, `evaluate_document`, 42.0 µs for
v0.38.0, 42.1 for v0.39.0 and 40.9 for HEAD (−2.8%), three rounds alike. The Java package's
`evaluate(Document)` uses the default options, so the C API runs the same work. Both JARs built
again aligned (`-align-all-functions=6`, `-align-all-nofallthru-blocks=5`, a target directory of
their own): 42.1 → 41.1 µs (−2.2%), `$sum(items.price)` −1.5%, every case within ±3.3% but `$`
over 100,000 items, +9.1% on spreads of 18% and 10% (+3.6% plain), the cost of building the
whole document in Java, which no change of the plan touched. The plain +5.4% is the layout of the
C API's library; left.

## #21: the count of native memory on Linux and macOS

**The 1 GiB.** On Linux and macOS (mimalloc 2, `libmimalloc-sys` 0.1.49), a fresh Python process
read 1,024 MiB from its first allocation, the import, and still 1,024 MiB holding a document of
303 MiB: mimalloc reserves an arena of 1 GiB and commits it whole where the system overcommits
(`arena_eager_commit` 2; `unix_detect_overcommit` is true on macOS without a test). The C API's
test without the define reads 1,024 MiB on both systems.

**Committing as it goes costs the huge pages.** Timed with one build and the option set by the
environment, each run a new process (`conv.py`: `Document.from_json` of a text of items of six
fields, then `$count(items)`; then `$sum(items[ok].price)` five times), five ABBA rounds on Linux
arm64 in Podman on the idle M1 (4 CPUs, Rust 1.100.1, Python 3.14), medians:

| Text | First conversion | Later conversions | Evaluation |
|---|---|---|---|
| 2.4 MB | 8.15 → 11.0 ms (+35%) | 9.08 → 8.93 ms | 0.96 → 0.96 ms |
| 25 MB | 90.5 → 110 ms (+21%) | 92.6 → 92.2 ms | 19.0 → 20.1 ms (+6%) |
| 126 MB | 0.45 → 0.60 s (+30%) | 0.47 → 0.56 s (+19%) | 100 → 108 ms (+7%) |

In WSL on the Ryzen (x86_64, not idle; the effect is far past its noise), 126 MB: later
conversions 0.80 → 1.14 s (+40%), evaluation 103 → 118 ms (+15%), and the minor page faults of
one conversion 1,500 → 211,000. With `MIMALLOC_ALLOW_THP=0` the default faults 211,000 times and
takes as long: a whole arena is mapped writable at once, and the kernel (`madvise` mode in WSL)
backs it with transparent huge pages; an arena committed piece by piece by `mprotect` is not.
`python.py ab` on the M1 found no difference on the suite's cases, whose documents are small.

**Arenas of 64 MiB, committed whole.** `MIMALLOC_ARENA_RESERVE=64MiB` against the default, the
same runs: on the M1 in Podman, every median within 2% (126 MB: later conversions 470 → 460 ms,
evaluation 100.4 → 102.9 ms, whose runs fall near 100 or 108 ms in both builds, the fastest
99.9 and 100.3), the count 64 MiB at 2.4 MB, 256 MiB at 25 MB, 1,152 MiB at 126 MB, against 1,024,
1,024 and 2,048; `python.py ab` with no case marked. On macOS on the M1, three rounds: within 1%
(later conversions at 25 MB 4% faster). In WSL: 1,500 faults, the same times. The `jlens`
command, which has mimalloc 3, on 90 MB of text: 412 ms with either. A document closed does not
lower the count with either arena size, nor with the option at 0, after 2 s of further
evaluations.

**The guide's document on Linux.** 80,000 items of the guide's eight fields, 20.8 MB of text:
`memory_size()` 107.8 MB (5.18 times), the count from 64 to 128 MiB with arenas of 64 MiB (from
1,024 to 1,024 with mimalloc's, from 32 to 128 MiB with the option at 0).

**Windows reads the process.** The Java probe read 1,161 MiB on Windows for a document of
280 KB: there `mi_process_info` replaces mimalloc's own count with the operating system's
`PagefileUsage`, the commit of the whole process, the JVM's heap included. #1's measure of the
guide's document was a difference in a process that did nothing else, which holds; the count
alone does not.

## #23: mimalloc's own count on Windows

**The guide's document again.** The temporary test of #1, run again (removed) with the count read
by `mi_stats_get`: 20.3 MB of text, 80,000 items of the same eight fields, Windows, release,
three runs:

| Document | Counted (`jlens_document_memory`) | Committed (difference + text) | Counted / committed |
|---|---|---|---|
| whole | 110.5 MB (5.44 times the text) | 120.3 to 120.4 MB (5.92 to 5.93) | 0.92 |

#1's 6.32 was a difference of the process's commit, which also counts what the process commits
for itself while the conversion runs. Python, the same build: `jlens.native_memory()` read 2.8 MiB
after the import and 130 MiB holding a document of 200,000 items that `memory_size()` counted at
104 MiB, and took 1.21 µs a call (`timeit`, the call and its `NamedTuple` included).

## #2: the limit on the documents' memory

**What a counted conversion costs.** The core's conversion benchmark (`cargo bench -p jlens-core
--bench evaluate -- "^document/"`, the workload's 200 orders, 66 µs of parse), on the M1, base
`c85bb6e` against the change, three rounds in alternation, each side's median per round; aligned
(`-align-all-functions=6 -align-all-nofallthru-blocks=5`), since the plain builds moved
`serde_json::from_str`, which the change does not touch, by +2.5%:

| Case | Base | Change | |
|---|---|---|---|
| `Document::parse` | 66.0 to 66.2 µs | 66.6 to 68.1 µs | +0.8% (two rounds of three) |
| `Document::parse_within` (no limit) | | 68.1 to 68.2 µs | +3.1% on the base's `parse` |
| `Document::new` | 38.7 µs | 39.4 to 39.5 µs | +1.9% |
| `Document::new_within` (no limit) | | 40.1 to 40.2 µs | +3.7% on the base's `new` |
| `Document::parse_cut`, names over items | 37.1 to 37.2 µs | 37.8 µs | +1.9% |
| `Document::parse_cut`, union | 65.7 µs | 66.6 to 67.0 µs | +1.6% |
| wide `Document::parse` (3.2 ms) | 3.236 to 3.253 ms | 3.244 to 3.255 ms | +0.1% |
| `serde_json::from_str` (untouched) | 111.7 to 112.0 µs | 107.8 to 108.1 µs | −3.4% |

The counted parse is what the C API, Java and Python run: about 3% on a conversion, for an
addition and a branch per value and an atomic operation per 64 KiB. The plain parse is compiled
without the counts (the seeds take a `const COUNTED: bool`): a first version that checked a
budget of `None` at each value cost it 2 to 6% plain (`new` without its drop +6.5%, a cut of
names +5.9%), and a second, which checked a refusal only where a key is allocated, still 2 to
5%; the generic one is within placement's swing.

**Evaluations.** `cargo xtask ab c85bb6e . --mode evaluate --rounds 5` on the M1, plain: every
case within ±1.6% on its fastest run; `recursion`'s median +6.9% with its fastest −2.4%, and
`index in a variable` +2.7% with −0.2%: noise. The first version's `regex` +4.2% median (+1.7%
fastest) came back at +0.6% (−0.1%) with 9 rounds: placement. Nothing of the evaluation's path
changed but the table of keys' type, which carries an `Option` more.

## #26: regular expressions on a small stack, and their pops

**What changed on the path.** A match of a pattern with lookarounds runs under
`stack::with_headroom` (a read of `stacker`'s thread-local, a new segment only where less is
left); one without, the usual pattern, takes a branch on its `headroom`, 0. Compiling runs
under it too, once per literal. In `jlens-regress`, a failure counts the entries it takes off
the backtrack stack that no loop's iteration counted, with an interrupt only.

**The stack a pattern needs.** A probe crate (scratchpad) ran `jlens-regress` on threads of a
given size, one process per size, searching the smallest that passes (Windows x86-64, release
with `lto = true` and one codegen unit, and debug); the compile phase on the thread, the match
phase with the pattern compiled on a large thread.

| Pattern | Release | Debug |
|---|---:|---:|
| match, 1 to 64 lookaheads nested | ≤ 16 KiB | 67 KiB (1), 327 KiB (8), 2,191 KiB (64) |
| match, 255 lookaheads nested | 131 KiB | 8,717 KiB |
| match, 255 lookbehinds nested | 67 KiB | 8,078 KiB |
| match, 255 lookaheads in a row | ≤ 16 KiB | 67 KiB |
| compile, 255 groups nested (`(`, `(?:`, `(?=` alike) | 391 KiB | 1,423 to 1,551 KiB |
| compile, 254 classes nested (`v`) | 259 KiB | 1,743 KiB |
| compile, 254 groups of 1,024 / 4,096 alternatives nested | 519 / 591 KiB | 1,423 / 1,423 KiB |

So a level of a lookaround costs about 0.5 KiB in release and 34 KiB in debug, and a level of a
group or class about 1.5 KiB and 5.6 to 6.9 KiB; alternatives add the logarithm of their count.
`regex_compile_headroom` takes 64 KiB and 4 KiB for each `(` and `[` (cap 1.5 MiB), debug 128
KiB and 10 KiB (cap 4 MiB); `regex_match_headroom` 32 KiB and 2 KiB for each lookaround
(at most 256), debug 128 KiB and 48 KiB. (Since #70 each level counts, not each `(`: see below.) The test `regular_expressions_run_on_small_stacks`
overflows without the guard, in release and in debug.

**The pops: three variants.** On the M1, `jlens-regress`'s engine benchmark aligned, as in
0.39 #12 (`~/workspaces/logs/m040-26.sh` and `m040-26v.sh`, logs in
`~/workspaces/logs/040-26`): the median of three rounds alternated, `a` is `7d165db`, before
#26. Each round's numbers within 1% of each other.

| Variant | Geomean, no interrupt | with one | Cases past ±5% |
|---|---:|---:|---|
| v1 `5e091c0`: the stack's length before and after each failure, its difference charged | +0.4% | +3.4% | with: `lookahead` +13.4%, `lookbehind` +12.6%, `alternation of words` +11.1%, `lines` +6.9%, `classes` +5.3% |
| v2: as v1, a pop of one entry ticks, more go to a `#[cold]` function | +0.3% | +3.2% | with: `alternation of words` +14.5%, `lookbehind` +11.7%, `lookahead` +10.9%, `backreference, no match` +5.4% |
| v3 `f6a419f`: in `try_backtrack`, each entry taken off and gone on from | +0.1% | +0.1% | none (`backreference, no match` +4.7%) |

v1 and v2 added a subtraction per failure and a length live across the call; the cost followed
the shape of the attempt's loop, not the work, as in 0.39 #12. v3 leaves the failure's path as
it was and counts in the arms that pop and continue, which the benchmark's cases rarely take.

**Evaluations.** `cargo xtask ab 7d165db f6a419f --rounds 10` on the M1, `evaluate` mode: every
median within −2.7% and +3.8%, `regex` −2.7% and `regex over a long text` +1.5%; with
`--timeout 60000`, within −0.3% and +3.9%, `regex` +1.6% and `regex over a long text` +1.7%.
The top in both, `strings` (+3.8%, +1.4% fastest), has no regular expression: aligned, it reads
+0.3% and `regex` −1.0%, placement.

## #27: WebAssembly, what the review of `ab70df7` found

`jlensItems` reads the lengths of its two lists before each field it serves, to take back what a
field that throws pushed. `compare.mjs --pkg --engines jsonata-js` on the M1, `40a363a` against
`9cc8172`, four processes of each alternated: the cases that read a long array of objects in one
call, `names over items` −0.5% and `filter + aggregate` −0.4% (`evaluate`), −0.0 and −0.7%
against a `Document`; every other median within −2.6% and +2.2%, but `path` +4.2% (2.4 → 2.5 µs,
the table's resolution); `recursion`, which reaches no changed code, +2.0, +1.6 and +1.7% in the
three columns. jsonata-js, the control, within −1.7% and +0.9%. `to_js` still parses
`format_json`'s text, so its cost did not change; `format_json` writes a control character
without `write!`: a failed conversion of 90 MB of `\u0000` took 5.4 s in the module, now 1.0 s.

## #28: the core, an error's value and allocations within the limits

The review's cases, release CLI on the Ryzen, peak commit (`PeakPagedMemorySize64`) of a 50 MB
string input under `--max-string-length 10`. The input alone takes 104 MiB (`$length($)`). Each
function now fails at that peak: `$base64encode` (`U1001`, 87 ms), `$trim` (57 ms), `$decodeUrl`
(70 ms), `$base64decode` (85 ms), `$formatInteger(1, $)` over 50 MB of `0` (124 ms), and
`$toMillis($, '')` (82 ms, undefined). `$decodeUrlComponent` peaks at 55 MiB over 50 MB of `%41`.
The review measured 194 MiB for `$base64encode`, 196 MiB for `$trim` and 1,056 MiB in 1.69 s for
`$formatNumber(1, $)`. `$formatNumber` now fails in 590 ms with `D3086` at 104 MiB: about ten
linear scans of the picture's bytes, for #29 to charge. A signature of 100,000 `n?` (391 KiB)
fails with `U1001` in 86 ms; it committed 1.3 GiB before. The DAG of 200 functions doubled 20
times, under `--timeout 5 --max-steps 800 --max-result-size 64`, gives `D1002` in 19 ms and 147
bytes of output, where it took 3.06 s and 31 MB. The numeric DAG doubled 14 times gives 145 bytes,
where it gave 917 KB.

`cargo xtask ab 6d1b8f9 20a5aba` on the M1, 10 rounds. `evaluate`: medians within −1.9% and
+1.3%, `recursion` −3.1%, except the two shortest cases that read one item, `index into 10,000
items` +2.4% (534 → 547 ns) and `index in a variable` +3.5% (662 → 685 ns), whose fastest rounds
were +0.6% and +1.2%. `source`: within −2.6% and +1.5%, `strings` +3.4% (+1.2% fastest), and the
same two cases +3.9% and +4.1%. Neither case reaches the changed code: no arithmetic, comparison
or error, and its result is JSON of the input, not a source's member. Aligned (functions 2^6,
blocks 2^5) and run again on those two cases and `path`: `source` −0.3% and +0.5%; `evaluate`
+3.0% (559 → 576 ns) and +2.5% (689 → 706 ns) in the medians, +1.1% and +0.6% fastest, with `path`
−1.2%. These cases moved 2 to 5% with layout in 0.39 (`perf-0.39.md`).
Recorded for #14 to look at again over the plan's commits. Logs are in
`~/workspaces/logs/040-28` on the M1.

## #29: the core, the work the limits do not count

`cargo xtask ab 927a488 911fc3d` on the M1, 10 rounds, `evaluate`: `max and min` +23.6%,
`shipping rule` +11.1%, `group-by` +8.5%, `regex` +8.2%, `filter + aggregate` +5.6%; aligned
(functions 2^6, blocks 2^5), `max and min` still +20.4%. Cases split from `max and min` placed the
cost in the path, not in the aggregates' new counts: `$max(items.unitPrice)` +0.8%,
`$sum(items.unitPrice)` +0.9%, `items.(unitPrice * quantity)` +25.3%. `sample` on that path gave
`eval_inner` 1,346 samples of its own where 927a488 gave 731, every other function level, though
no node evaluated there is a literal. `literal()` and `regex()`, inlined into `eval_inner`, had
come to return a `Result` (to count a comparison of `$eval`'s literals, and a miss's copy), with
their untraced cases out of line. Variants of 911fc3d on the path (`t map`): `keep` inlined
+22.6%, the string comparisons of `deep_eq_within` and `comparison` out of line +23.7%,
927a488's `literal()` and `regex()` back +3.5%. The fix keeps those two infallible: a literal or
pattern of 1,024 bytes or more adds its bytes to the thread's count of rope reads, in a cold
function, and the evaluation counts them at its next step, as it counts a rope's read; the
expression's own literals are compared again, as before #29 (+3.3% on the path).

With the fix, against 927a488. `evaluate`: within −0.4% and +5.2%: `recursion` +5.2%,
`max and min` +4.1% (+3.6% fastest), `sort + map` +4.0% (+0.5% fastest), `distinct items` +3.3%,
`object constructor` +3.1%. `source`: within −2.6% and +3.7%, `sort + map` +3.7% (+1.6% fastest),
`recursion` +2.6%. Aligned `evaluate`: within −3.6% (`recursion`) and +2.7%: `max and min` +2.7%
(+1.1% fastest), `distinct items` +2.4% (+1.2%), `group-by` +2.1% (+2.3%), the count of each
group's items as it fills; the others within +1.8%. Logs are in `~/workspaces/logs/040-29` on
the M1 (`evaluate.log`, `aligned-evaluate.log` and `split.log` for 911fc3d; `v-*.log` for the
variants; `fix-*.log` for the fix).

## #30: audits, what the review of `ab70df7` found

The audit of a tail recursion of 2,000,000 calls (`$count(2000000)` with `$count` calling itself
in tail position), `jlens eval --audit json`, release build on the Ryzen, peak working set:
`decisions` 834.4 MiB and 3.4 s at 59ed4ed, 25.3 MiB and 1.0 s at c47cda3; `full` 820.9 MiB,
23.2 MiB; unaudited 6.6 MiB. The JSON written is the same size on both sides (3.37 MB).

The untraced path, `cargo xtask ab 59ed4ed c47cda3` on the M1, 10 rounds, `evaluate`: plain within
−2.5% and +3.9% (`max and min`, `tuples` +3.8%, `recursion` +3.8%); aligned (functions 2^6,
blocks 2^5) all within +1.5% but `filter + aggregate`, +19.1% and +17.3% in two runs (+19.4% and
+2.4% fastest), +0.3% alone. c47cda3 passed the focus variable of a tuple step (`items@$o[…]`) to
`filter` and `filter_items` as an argument, so a tracer could sample the item it holds. A variant
without the argument (`bed83e3`, not kept) was within −1.1% and +1.5%, `filter + aggregate`
−0.4%. 8aed77c keeps the signatures and lets `stages` note, under a tracer only, the predicates of
steps with a focus variable. Against 59ed4ed: aligned within −1.4% and +1.5%
(`filter + aggregate` +0.3%), plain within −5.1% (`recursion`, A's layout: 234 µs aligned, 245 µs
plain) and +0.0%. Logs are in `~/workspaces/logs/040-30` on the M1.

## #38: Java only on the thread's own stack

Each export notes in a thread-local where the thread's stack ends, and each call back into Java
checks the stack pointer against it; on Windows it also commits 64 KiB of the stack below, a
probe of pages already committed after the first call. `cargo xtask java-compare ab` on the M1,
the spike's document of 1,000 items, five rounds, `575f1c5` (A) against the change (B): over
Java objects, read one level per call back, `$sum(items.price)` 79.2 against 79.5 µs (+0.3%),
`items[0].name` 1.21 against 1.19 µs, `items[price > 98].id` 131.4 against 132.5 µs; over
documents within −2.7% and +2.3%; nothing flagged. The objects' "JSON text" column reads +2.4%
to +4.4%: it is Jackson's parse (about 450 µs) around the same reads, which the "converted"
column times within −1.8% and +0.9%, and A's spread there reaches 5.7%. The commit on Windows,
which the M1 does not build, was not timed. Logs are in `~/workspaces/logs/040-38` on the M1.

## #32: `serde_json::Value` on small stacks

`JsonBuilder` writes into `JsonItems` and `JsonFields`, which drop their members without
recursion when the writing fails; a finished array or object leaves none to drop. `cargo xtask ab
a60041c 578fc53` on the M1, 10 rounds, `evaluate`: plain within −1.6% and +2.4%, aligned
(functions 2^6, blocks 2^5) within −1.4% and +1.3%. The top in both, `object constructor`
(+2.4% plain, +1.3% aligned), held in 20 rounds of that case alone: +2.1% plain, +1.5% aligned
(+1.9% fastest).

A variant (`752fc12`, not kept) left `JsonBuilder`'s arrays and objects as they were, and had the
writer end a partial array or object and hand it to a new defaulted `Builder::discard` when a
member failed, which `JsonBuilder` drops with `drop_json`: nothing on the success path. Against
a60041c, `object constructor` read +0.9% plain and +1.2% aligned, so the cost the aligned builds
show is not the wrappers'; against 578fc53, plain −2.3% on that case and within −1.3% and +1.2%
elsewhere, aligned −0.7% on it and slower elsewhere (`recursion` +4.2%, `filter + aggregate`
+1.6%). Kept: the wrappers, simpler and with no method added to a public trait. Logs are in
`~/workspaces/logs/040-32` on the M1.

## #40: compiling a long sum

`cargo xtask growth` (#37) found compiling and evaluating `1 + 1 + … + 1` growing by 1.73, 1.44
and 1.33 from 100 to 800 terms on the Ryzen under Windows. A probe crate split the time: the
parse and the processing took it all, the evaluation was linear until 800. Callgrind in WSL
counted the instructions of one parse at 100, 200 and 400 terms: linear, about 5,500 a term. So
the work was linear and the time was not; under Linux the same probe was linear (468 µs at 800
terms against 1,439 under Windows), and so was Windows on a thread of 8 or 64 MiB (541 µs).
The stack: `stack::grow` keeps 128 KiB free, and a level of the tree took 4.0 to 6.5 KiB in the
processor (`process_inner`'s frame alone 3,656 bytes in Linux's disassembly: the locals of every
arm of its `match`). Past about 180 levels on the 1 MiB of Windows' main thread, each compile ran
its deeper levels on a new segment of 4 MiB that `stacker` makes (a fiber on Windows) and
touched its pages anew, about 1.2 µs a page.

The bytes a level takes were measured by a temporary probe, the lowest address `grow` saw, on
Windows, where the frames differ from Linux's (the x64 ABI copies a by-value argument in the
caller; `Box::new` keeps a copy of its argument for unwinding). What each change gave for a sum,
in bytes a level: an arm per function, 4,901 → 2,500; results written where the dispatcher's go
(no `?` on each arm), 1,991; `stack::grow`'s new segment out of line (`#[cold]`), whose result
slot sat in every caller's frame, 1,639; `process_boxed` writing into a box made first, 1,367;
marked nodes (`[]`, an annotation) out of line, so the common path holds no result, 1,031. A path
became a loop, 12. Other nesting, `---1`, `(((1)))`, `[[[1]]]`, calls, objects, filters,
conditions, lambdas: 1.0 to 1.9 KiB in the processor, 1.5 to 2.5 KiB in the parser (`nud` and
`led` out of line, their nesting arms in functions of their own), from 4.0 to 6.5 KiB.

A path also grew by its own work: each `.` checked every step of the path so far for literals and
`[]`, quadratic in its length, as jsonata-js is (1.54 to 1.92 in #37). The loop joins each step
to the path before it in the order the recursion took, and each join checks only the steps it
adds.

Boxing every child to keep frames small cost compile time: on the Ryzen, alternated runs of two
probes (HEAD in a worktree, the change), the fastest of 20 compiles per sample, the median of 12
runs, `object constructor` +11.8%, `group-by` +8.0%, `customer.name` +5.4%, an allocation and a
free for each child a node holds by value. Children are processed by value again where the node
holds them so (pairs, steps, a filter's and a group's left side, transforms, lambdas); against
HEAD every case then compiles 2.1 to 4.3% faster (`shipping rule` 48.5 → 46.6 µs). Callgrind
counts per compile, under Linux: `customer.name` 7,860 → 7,766 instructions, `object
constructor` 28,463 → 28,867 (+1.4%), `group-by` 37,553 → 38,393 (+2.2%), the same number of
allocations.

The trees are the same: the `Debug` form of the strict and the recovering parse of 1,971
expressions (the suite's, the repository's `.jsonata` files and 47 written for paths, marks and
nesting), and of every prefix of each in recover mode (277 MB), is identical before and after,
`Param`'s address aside.

Under Windows, `cargo xtask growth --case compile`: `compile sums` 62.0, 122.7, 249.7 and
684.9 µs at 100 to 800 terms (0.98, 1.03, 1.46; 1,482 µs at 800 before), `compile a long path`
57.9, 115.3, 226.6 and 450.5 µs (0.99, 0.97, 0.99; 2,157 µs before). The sum's last step is the
evaluation: 17 µs at 400 terms, 147 µs at 800, which runs its deeper levels on a new segment
(`eval_inner`'s frame is 776 bytes, about 1 KiB a level with the rest), as it did before; the
compile alone takes 507 µs at 800 terms, linear. Bracket and prefix nesting is linear through
400 levels and runs on a segment at 800 (`(((1)))` 188 → 643 µs).

On the M1 (`cargo xtask growth --case compile` at `834826b` and after), where the main thread has
8 MiB: `compile sums` was linear already, 37.4, 77.0, 155.0 and 313.5 µs (1.04, 1.01, 1.02), now
31.9, 67.1, 138.4 and 278.5 (1.07, 1.04, 1.01); `compile a long path` was quadratic, 38.2, 87.5,
216.1 and 595.7 µs (1.20, 1.30, 1.46), now 24.9, 49.2, 96.5 and 192.5 (0.98, 0.97, 1.00).
`stack::grow` is inlined into the evaluator, so `cargo xtask ab 834826b feba0c1`, 10 rounds,
`evaluate`: every case within −0.9% and +1.6% of the median but `sort + map`, +6.5% (+0.8%
fastest); alone in 20 rounds, +1.1% (+1.4% fastest). Logs are in `~/workspaces/logs/040-40` on the
M1.

## #41: a host function's calls back, with little of its stack left

`HostCall::input` and `Callable::call` go through `stack::grow`; nothing changes on the path of an
evaluation without host functions, so the run is a control of the layout. `cargo xtask ab HEAD .`
on the M1 (`feba0c1` against it with the change), 10 rounds, `evaluate`: every case within −1.6%
(`strings`, −0.1% fastest) and +1.4% (`regex`, +0.6% fastest) of the median. A call back reads
`stacker`'s limit once, not measured apart: it converts its arguments and its result. The log is
`~/workspaces/logs/m040-41.log` on the M1.

Stack taken under Linux in a debug build (WSL, gdb): `Value::write_spending` about 3 KiB a level,
so the 16 levels between two looks at the stack take the 48 KiB the test left; with 56 KiB or
more the test passed unchanged.

## #42: a document read without its `null` fields

The parser's seeds take a second constant, `DROP`, beside `COUNTED`: a read without the option
runs the code it ran. With it, a member's key is taken as the text gives it and its value read;
a member whose value is not `null` then has its key shared, and counted, and is inserted. A
first version returned the key of a cut object's field as a `Cow`; it comes from the `Read`
now, which names the same text and copies nothing.

**Instructions**, which tell work from placement (callgrind in WSL, x86_64, rustc 1.100.1; a
probe that parses a document like the benchmark's sparse one, 832 KB, 1,000 records of 40 fields with every
other text field `null`, about a third of the text; five parses less none, per parse; the base
is `c4bedbc`):

| Read | Base | Change | |
|---|---|---|---|
| `Document::parse` | 55,814,496 | 55,669,744 | −0.3% |
| `Document::parse_cut`, two fields of each record | 21,435,959 | 19,993,345 | −6.7% |
| whole, `null` fields dropped | | 47,039,405 | −15.5% against the change's `parse` |
| cut, `null` fields dropped | | 20,032,177 | +0.2% against the change's `parse_cut` |

The reads without the option do no more work (the cut's fewer instructions are the compiler's
inlining, which changed with the seeds' types). The option saves the whole read what the dropped
members would have built, and costs a cut 39 instructions a record: a cut already skips what it
does not read, and of its two fields only one in four records is `null`.

**Timed on the Ryzen, in use, as an indication** (`cargo bench -p jlens-core --bench evaluate --
"^document/sparse"`, new cases): whole 6.25 ms, with the option 4.77 ms (−24%); cut 1.57 ms,
with the option 1.71 ms (+8.7%; +7.2% in a second run), and built aligned
(`-align-all-functions=6 -align-all-nofallthru-blocks=5`) 1.97 against 1.88 ms (−4.3%): placement,
as the instructions say.

**Timed on the M1** (macOS 27.2.1, rustc 1.100.1, idle; the benchmark's program built at
`c4bedbc` and at `c40ff00`, each run with `--bench "^document/"` ten times, in alternation, base
head head base; the median of the runs' estimates, in µs, and the runs' lowest and highest):

| Case | Base | Change | |
|---|---|---|---|
| `Document::parse` | 66.32 (66.19 to 67.55) | 66.35 (66.19 to 66.94) | +0.0% |
| `Document::new` | 39.46 (39.40 to 40.40) | 39.19 (39.08 to 39.99) | −0.7% |
| `Document::parse_within` | 68.01 (67.72 to 69.35) | 68.01 (67.87 to 69.65) | −0.0% |
| `Document::new_within` | 40.04 (39.91 to 40.80) | 40.10 (40.00 to 40.75) | +0.1% |
| `Document::new without drop` | 27.40 (27.36 to 27.91) | 27.08 (27.02 to 27.20) | −1.2% |
| `serde_json::from_str` | 111.27 (106.62 to 113.49) | 107.36 (107.12 to 109.46) | −3.5% |
| `Document::parse_cut names over items` | 38.40 (38.22 to 39.14) | 37.99 (37.85 to 38.60) | −1.1% |
| `Document::parse_cut union` | 67.26 (66.40 to 68.51) | 66.11 (65.97 to 67.37) | −1.7% |
| `wide Document::parse` | 3,283.40 (3,272.70 to 3,374.90) | 3,263.45 (3,253.20 to 3,312.20) | −0.6% |
| `wide Document::parse_cut` | 1,180.90 (1,179.60 to 1,196.30) | 1,182.80 (1,176.10 to 1,187.20) | +0.2% |
| `sparse Document::parse` | | 2,965.85 (2,953.30 to 3,012.00) | |
| `sparse Document::parse, null fields dropped` | | 2,406.75 (2,398.40 to 2,451.10) | −18.8% against the line above |
| `sparse Document::parse_cut` | | 1,040.90 (1,028.10 to 1,050.50) | |
| `sparse Document::parse_cut, null fields dropped` | | 1,043.95 (1,042.20 to 1,062.30) | +0.3% against the line above |

No read without the option is slower (`serde_json::from_str` runs no code of jlens: its −3.5% is
what placement moves here). With the option, the whole read is 18.8% faster and the cut costs
+0.3%, within the runs' spread, as the instructions say: the Ryzen's +7 to +9% was placement.

## #43: rules evaluated in a row and in turn

The adoption's reproduction (2026-12-19): many expressions of one shape evaluated one after
another cost more than the same evaluations of one expression at a time, which no case of the
benchmark showed, as each evaluates one expression in a loop. `benches/cases.json` now has
`rules`: 2,000 expressions that differ in their literals (`{n}` is 1,000 plus the rule's number),
a block of three lists and a filter of three tests of a code's prefixes that gives an object,
against a document of one item. Each rule is 229 bytes of text and 51 nodes, and keeps 17,677
bytes compiled (a counting allocator around `Expression::compile`): 35 MB for the 2,000. All are
compiled first; "in a row" evaluates each 1,000 times before the next, "in turn" each once before
the next, one rule 787 after the other in both, so that the order is not that of the
compilations, which the trees' addresses follow. `cargo xtask ab`'s probe runs the two as its
last cases, `cargo bench -p jlens-core -- rules` as a group, and `cargo xtask java-compare rules`
through the Java package, beside jsonata-java.

**On the M1** (macOS 27.2.1, idle, thermal pressure nominal; `main` at `6346ac5`). `cargo xtask
ab HEAD HEAD --b-allocator mimalloc`, ten rounds, the medians, in µs:

| Mode | Allocator | In a row | In turn | |
|---|---|---:|---:|---:|
| `document` | system | 1.80 | 3.14 | +1.34 |
| `document` | mimalloc | 1.43 | 2.60 | +1.17 |
| `evaluate` | system | 2.12 | 3.50 | +1.38 |
| `evaluate` | mimalloc | 1.61 | 2.77 | +1.16 |
| `source` | system | 2.37 | 3.87 | +1.50 |
| `source` | mimalloc | 1.77 | 2.95 | +1.18 |

**On the Ryzen** (Windows 11, in use, as an indication; the same command):

| Mode | Allocator | In a row | In turn | |
|---|---|---:|---:|---:|
| `document` | system | 4.70 | 7.15 | +2.45 |
| `document` | mimalloc | 3.06 | 5.22 | +2.16 |
| `evaluate` | system | 5.60 | 8.01 | +2.41 |
| `evaluate` | mimalloc | 3.36 | 5.49 | +2.13 |

The first reproduction in the core (2026-12-19, 1,854 of the adoption's rules, mimalloc, the
Ryzen) read 3.1 and 5.6 µs. What the order costs does not follow how the input is read, nor much
the allocator: it is the tree's.

**By the number of rules**: the probe's two programs run alone on copies of `cases.json` with
another `count` (`probe <dir> document 50 …`, three runs, the median), what "in turn" takes over
"in a row", in µs. "In a row" stays where it is at every count (the M1 1.79 to 1.83 and 1.39 to
1.46 µs, the Ryzen 4.65 to 4.71 and 2.93 to 3.03 µs).

| Rules | Compiled | M1, system | M1, mimalloc | Ryzen, system | Ryzen, mimalloc |
|---:|---:|---:|---:|---:|---:|
| 125 | 2.2 MB | +0.01 | +0.00 | +0.07 | +0.05 |
| 250 | 4.4 MB | +0.04 | +0.03 | +0.11 | +0.05 |
| 500 | 8.8 MB | +0.05 | +0.07 | +0.11 | +0.09 |
| 1,000 | 17.7 MB | +0.35 | +0.31 | +0.84 | +0.49 |
| 2,000 | 35 MB | +1.26 | +1.17 | +2.37 | +2.04 |
| 4,000 | 71 MB | +1.32 | +1.27 | +2.83 | +2.23 |
| 8,000 | 141 MB | +1.49 | +1.34 | +3.25 | +2.54 |
| 16,000 | 283 MB | +1.52 | +1.38 | +3.30 | +2.69 |

Nothing while the trees fit the last cache an evaluation's core reaches (12 MB of L2 for the M1's
four performance cores, 16 MB of L3 on the Ryzen), most of the cost by twice that, and a slow
growth after it. At 2,000 rules a smaller tree may fit again where it does not today: #44 reads
this table, not the case alone.

**Through the Java package** (`cargo xtask java-compare rules --engines
jlens,jlens-objects,jsonata-java`; the M1 three times, the median; the Ryzen once, in use), in µs:

| Engine | M1, in a row | M1, in turn | Ryzen, in a row | Ryzen, in turn |
|---|---:|---:|---:|---:|
| jlens 0.40.0, a `Document` | 1.70 | 3.19 | 3.26 | 6.08 |
| jlens 0.40.0, Java objects | 3.16 | 4.83 | 5.73 | 8.65 |
| jsonata-java 0.9.11 | 3.41 | 3.76 | 4.51 | 6.11 |

The package adds 0.27 µs to the core's evaluation in a row on the M1 (1.43 with mimalloc, which
it uses) and 0.59 µs in turn: 0.3 µs more of its own in turn, which #45 has to tell apart (the
table of handles, the Java objects of 2,000 expressions). jsonata-java pays for the order too,
0.2 to 0.6 µs on the M1 and 1.6 on the Ryzen, less than jlens; in turn jlens is still ahead of
it on the M1, and level with it on the Ryzen.

On the M1, `--b-allocator mimalloc` also gave what the system allocator of macOS costs, not
measured before: `path` 106 against 95 ns and the shipping rule 41.7 against 40.5 µs with a
`Document`, 249 against 195 ns and 60.0 against 53.4 µs in `evaluate` mode. Logs:
`~/workspaces/logs/040-43` on the M1.

## #44: a node without its attributes

What #43's order costs is the compiled tree, read from memory when its turn comes. A `Node` took
288 bytes: its kind 48, its offsets 32, and 192 for its attributes (`Attrs`: the stages, the
group, the focus and index variables, the ancestor's label, three flags), which the evaluator
tests at every node and which most nodes leave empty. By the size of each block a compiled rule
keeps (the probe `sizes`, a counting allocator around `Expression::compile`, on #43's rule of 229
bytes and 51 nodes):

| | Before | After |
|---|---:|---:|
| A node | 288 B | 104 B |
| The nodes: 34 blocks, and the root in the expression's | 16,992 B (59 places) | 5,304 B (51 places) |
| What one node of the 51 holds apart: its list of stages, and now its `Attrs` | 160 B | 216 B |
| Names and literals (22 texts), the expression and its source | 525 B | 525 B |
| The rule, 60 blocks | 17,677 B | 6,045 B |

- A node holds its attributes behind a pointer, and only when it has any: `Node::attrs()` gives
  them, those of a static empty `Attrs` for a node that holds none, and the processor allocates
  them at the first attribute it sets (an empty list of sought parents sets none) and lets go
  of those left empty. The evaluator passes a node that holds none with one test.
- The place of a parameter (`Param`, 0.32 #6), which only a variable has, is a field of
  `NodeKind::Variable`, in room the kind had (48 bytes for its largest, a regular expression's
  two texts); `untraced` is a field of the node, in its padding. Left in the attributes, each
  would have given a box of attributes to every variable of a lambda's body, and to every node
  of a text `$eval` runs.
- The fields are declared so that what every evaluation reads, the kind and the pointer to the
  attributes, is the node's first 56 bytes, and the span and the two offsets an error reads
  come after them (a test pins it).
- A path reserves room for the steps its joins add, and no more: a vector that grows makes room
  for four steps, and most paths have two or three (the rule's four paths of two steps kept
  eight places they did not use). The lists of the attributes are trimmed once the tree is
  processed.

**On the M1** (macOS 27.2.1, idle, thermal pressure nominal; `b803fed` against `f73e649`).
`cargo xtask ab`, ten rounds, the medians, in µs, with the system's allocator:

| Mode | In a row, before | after | In turn, before | after | |
|---|---:|---:|---:|---:|---:|
| `document` | 1.78 | 1.78 | 3.10 | 1.87 | −39.9% |
| `evaluate` | 2.10 | 2.10 | 3.43 | 2.17 | −36.6% |
| `source` | 2.30 | 2.32 | 3.69 | 2.40 | −34.8% |

**By the number of rules**, as #43 read it (the probe's programs of each build run alone on
copies of `cases.json` with another `count`, `document` mode, three runs in alternation, the
median): what "in turn" takes over "in a row", in µs. "In a row" stays at 1.78 to 1.84 µs with
the system's allocator and 1.36 to 1.44 with mimalloc, in both builds.

| Rules | Compiled, before | after | M1, system, before | after | M1, mimalloc, before | after |
|---:|---:|---:|---:|---:|---:|---:|
| 125 | 2.2 MB | 0.8 MB | +0.00 | +0.00 | +0.01 | +0.03 |
| 250 | 4.4 MB | 1.5 MB | +0.01 | +0.01 | +0.01 | +0.02 |
| 500 | 8.8 MB | 3.0 MB | +0.06 | +0.01 | +0.05 | +0.00 |
| 1,000 | 17.7 MB | 6.0 MB | +0.35 | −0.00 | +0.30 | −0.01 |
| 2,000 | 35 MB | 12 MB | +1.39 | +0.10 | +1.16 | +0.07 |
| 4,000 | 71 MB | 24 MB | +1.50 | +0.40 | +1.26 | +0.60 |
| 8,000 | 141 MB | 48 MB | +1.50 | +0.73 | +1.33 | +0.81 |
| 16,000 | 283 MB | 97 MB | +1.56 | +0.73 | +1.39 | +0.89 |

The knee moved with the bytes: the order costs nothing up to 2,000 rules, whose trees are the
12 MB of the cache, where it cost nothing up to 500 (8.8 MB). Past the cache it costs a half to
two thirds of what it cost (0.7 to 0.9 µs a rule of 51 nodes, from 1.4 to 1.6), not the third
the bytes would give: the rule keeps the 60 blocks it kept, 34 of them of nodes and 22 the text
of a name or of a literal, and what an evaluation waits for out of the cache was not told apart
by blocks and bytes.

**On the Ryzen** (Windows 11, in use, as an indication; the same programs and counts):

| Rules | Ryzen, system, before | after | Ryzen, mimalloc, before | after |
|---:|---:|---:|---:|---:|
| 500 | +0.47 | +0.14 | +0.25 | +0.05 |
| 1,000 | +2.25 | +0.36 | +1.40 | +0.15 |
| 2,000 | +3.02 | +1.33 | +2.50 | +0.70 |
| 4,000 | +3.55 | +2.20 | +2.78 | +1.28 |
| 8,000 | +3.82 | +2.68 | +2.83 | +1.48 |
| 16,000 | +3.82 | +2.84 | +2.90 | +1.93 |

"In a row" reads 4.8 to 4.9 µs with Windows' heap and 3.0 to 3.2 with mimalloc. `cargo xtask ab`
there, ten rounds: "in turn" 7.57 → 5.89 µs in `document` mode (−22.3%) and 8.45 → 6.94 in
`evaluate` mode (−17.8%). Windows' heap gains less than mimalloc past the cache: a quarter of
the order's cost, where mimalloc loses a third to a half.

**Through the Java package** (`cargo xtask java-compare rules --engines
jlens,jlens-objects,jsonata-java` on the M1, three times, the median), in µs:

| Engine | In a row, before | after | In turn, before | after |
|---|---:|---:|---:|---:|
| jlens 0.40.0, a `Document` | 1.70 | 1.55 | 3.19 | 1.78 |
| jlens 0.40.0, Java objects | 3.16 | 3.07 | 4.83 | 3.67 |
| jsonata-java 0.9.11 | 3.41 | 3.15 | 3.76 | 3.76 |

In turn the package now takes 0.31 µs over the core's 1.47 with mimalloc (0.59 before), and 0.15
in a row (0.27): #45 has what is left to tell apart.

**The other cases** (`cargo xtask ab b803fed f73e649` on the M1, ten rounds): none slower but by
placement. Plain, `document` mode: −1.9% to +1.7%; `evaluate`: −2.7% to +1.1%; `source`: −7.2%
(`strings`) to +2.2% (`index in a variable`); `regex` apart, +5.6%, +3.1% and +3.8%. Built
aligned (`-align-all-functions=6 -align-all-nofallthru-blocks=5`), `document`: −5.0%
(`recursion`) to +0.5%, `regex` −0.7%; `evaluate`: −4.5% to +0.7%, `regex` −1.5%. Built
aligned, `group-by` against a document reads 38.5 or 41.4 µs by the run, with either build: the
aligned run had the new build at the slow level (+7.5%; 38.4 and 38.3 µs in their fastest
rounds), and twenty rounds of five cases alone, with the same programs, had the old one there
(41.3 against 38.5 µs), as the programs built with `5` and `4` did (41.5 against 38.7); plain,
38.7 against 38.8 µs in those twenty rounds. The first commit (`a8b7b64`) read each attribute through the
pointer, the static `Attrs` for a node without any: `recursion` +1.7 to +2.2% in the three
modes, `max and min` +2.1% and `group-by` +2.9% against a document; one test for a node that
holds none (`f73e649`) took them back (`recursion` −2.5% against `a8b7b64`, `max and min`
−3.6%). On the Ryzen, in use, `document` and `evaluate` modes: −10.9% (`recursion`, −10.3% in
`evaluate` mode) to +4.0% (`index into 10,000 items`, +0.3% in `evaluate` mode), `distinct
items` +2.3% and +3.0%, which the M1 reads −0.3% and −2.6%.

**Compiling** (criterion's `compile` group of each build on the M1, ten runs a side in
alternation, the medians): `path` 0.64 → 0.50 µs (−22%), `group-by` 3.27 → 2.68 µs (−18%), the
shipping rule 21.6 → 18.4 µs (−15%): a node is no longer made with 192 bytes of empty
attributes, nor moved with them. A path that goes on after a filter (`a.b[x].c`) grows its list
once more than a vector that doubles did.

Left as candidates: a name's text in a block of its own (22 of the rule's 60 blocks), a node's
two offsets as 32 bits and its annotation with its attributes (16 bytes of the 104), and the
nodes of a tree in one block. Logs: `~/workspaces/logs/040-44` on the M1 (its first pass, of
`a8b7b64`, under `first/`).

## #45: the expressions a thread of the C API remembers

A thread of the C API kept the last 8 expressions, bindings and options it had found by handle
(0.26 #10), so that threads evaluating the same expression wrote nothing they shared. A thread
that evaluates thousands of expressions in turn found each one again in the table, under its
lock, cloned the `Arc` (the count every thread shares), allocated the cache's entry and
dropped the oldest. #45 measured it first, then changed it: a thread's cache holds every live
object it found, in a hash table by handle.

**The harness.** `cargo xtask java-compare rules` prints a second table: the two orders'
evaluations per second on 1, 2, 4 and all hardware threads, each thread over all 2,000 rules
from a rule of its own (251 apart), the compiled rules and the document shared.

**On the M1** (macOS 27.2.1, idle, thermal pressure nominal; `cargo xtask java-compare ab` of
the JAR of `8698f37` and the JAR with the change, five rounds, `rules --engines jlens`), the
final code:

| 2,000 rules against a `Document` | Before | After | |
|---|---:|---:|---:|
| In a row, µs | 1.579 | 1.629 | +3.2% |
| In turn, µs | 1.799 | 1.843 | +2.5% |
| In a row, 1 thread, evaluations a second | 610,040 | 594,395 | −2.6% |
| In a row, 2 threads | 1,172,786 | 1,149,944 | −1.9% |
| In a row, 4 threads | 2,245,882 | 2,179,638 | −2.9% |
| In a row, 8 threads | 2,862,806 | 2,802,246 | −2.1% |
| In turn, 1 thread | 534,214 | 523,155 | −2.1% |
| In turn, 2 threads | 1,001,789 | 1,006,107 | +0.4% |
| In turn, 4 threads | 1,642,238 | 1,824,433 | +11.1% |
| In turn, 8 threads | 1,813,288 | 2,454,199 | +35.3% |

With one thread the table was not what the order costs through Java: the 0.16 µs that the
package adds in turn (#44) are elsewhere, not told apart (the Java objects of 2,000
expressions, read cold as their trees are). With several threads it was: in turn, 8 threads
made 63% of what they made in a row, and now make 88%.

**Three builds, and placement.** The plain build of the final code reads 2 to 3% slower than
the base wherever one thread runs, in a row too, where a rule is found once in 1,000
evaluations: its placement, not its work. The two builds before it, timed the same way, did
not: the hash table alone (in a row −1.0%, in turn −0.5%; 8 threads in turn +37.3%, 4 threads
+10.9%, 2 threads +3.8%) and with the object found last kept in front of it (−0.3%, −1.0%;
+37.5%, +15.4%, +2.7%). Both JARs built aligned (`-align-all-functions=6
-align-all-nofallthru-blocks=5`) agree with those: in a row 1.626 → 1.607 µs (−1.2%), in turn
1.849 → 1.836 (−0.7%); in turn on 2 threads +3.2%, on 4 +11.3%, on 8 +36.5% (1,799,347 →
2,456,878); in a row on threads +0.5 to +1.0%.

**Instructions an evaluation** (callgrind in WSL, x86_64, a probe over the C API's exports:
`customer.name` against a document into the scratch buffer, 200,000 evaluations minus none):

| Build | No options | With options |
|---|---:|---:|
| `8698f37` | 2,598 | 2,675 |
| The hash table alone | 2,638 | 2,733 |
| The object found last in front | 2,586 | 2,657 |
| The removals' check out of the look-up (final) | 2,560 | 2,612 |

The hash table alone added about 20 instructions a look-up (two an evaluation, three with
options), which the first timing showed on the shortest case (`path` against a document 0.208
→ 0.213 µs). An evaluation finds the same options and scratch buffer each time, so the object
found last, kept in front, is found by one compare; and the drop of removed objects, grown with
the list of the last removals, was no longer inlined into each look-up, which runs only its
one atomic load now. The final code runs 38 instructions fewer than the base, 63 with options.

**The other cases** (`java-compare ab … cases --engines jlens`, five rounds). Plain, final
code: none marked, −1.5% (`distinct items`) to +4.4% (`regex` against a document, 42 µs that
no look-up reaches), most between +1 and +2.5%, `path` 0.207 → 0.210 µs (+1.5%, spreads 3.8%
and 3.4%): the placement above. Built aligned: −0.8% to +1.4%, `regex` +1.1%, `path` 0.211 →
0.213 µs (+1.1%), and `index into 10,000 items` 0.389 → 0.368 µs with spreads of 7.7% and
18.5%. The hash table alone, plain: −2.0% to +0.8% but `path` (+2.4%); one expression on JSON
text on 1 to 8 threads and on 1,000 virtual threads, −1.7% to +0.2%, in the spread.

**On the Ryzen** (Windows 11, in use, as an indication; the same command, three rounds): in a
row 3.44 → 3.40 µs, in turn 5.05 → 5.03; in turn on 2 threads +5.3%, on 4 +3.0%, on 8 +2.1%,
on 16 +7.1% (1,616,448 → 1,730,559 evaluations a second); in a row on threads −1.7% to +0.7%.
The lock costs less there, where an evaluation in turn takes 5 µs.

**What a thread keeps**: an entry of the hash table and a counted pointer for each object,
about 60 bytes (57 measured over 200,000 expressions with the allocator's count), until the
object is freed. A table remembers its last 32 removals, so that a thread that missed fewer
drops those handles and does not check each object it holds whenever any is freed; a cache
that lost three quarters of its objects gives the room back.

Logs: `~/workspaces/logs/040-45` on the M1 (`ab-*` the hash table alone, `ab2-*` with the
object found last, `ab3-*` the final code, `ab4-*` built aligned; scripts
`~/workspaces/logs/m040-45{,b,c,d}.sh`).

## #47: a host function's call without the buffers' lock

A host function's call in the C API made a buffer by handle for its arguments and took one for
its reply: seven locks of the table of buffers a call (Rust adds the arguments' buffer; Java
asks its address, then its length; Java makes the reply's buffer and asks its address; Rust
removes both). #47 gives a call an area of its thread's own, at an address (ADR 0021's
amendment): no lock, and one crossing a call, the call back, where Java called Rust four
times inside it.

**The harness.** `cargo xtask java-compare functions`, jlens alone: 49 rules whose filter
calls a host function for each item of a list (`$exists(items[($id := $digits(code); …)])`,
three prefix tests on the function's result), and the same rules reading the field itself. A
first table times one rule's evaluation on one thread against lists of 1, 19 and 141 items. A
second runs the group by the tasks of a pool: each task makes a `Document` from its text,
evaluates the 49 rules against it and closes it, 140 tasks a round over lists of 1, 1, 1, 1, 1,
19 and 141 items in turn, 20 rounds after 5, on one thread, on as many as the processors and
on five times as many; it gives an evaluation of the 49 rules against a list of one item, at
the median and at the 95th percentile, and a round's time. A third form evaluates the rules
without the call against Java objects (Jackson's maps and lists), which the C API reads
through a call back too.

**On the M1** (macOS 27.2.1, idle; `java-compare ab` of the JAR of `c92a300` and of `ca3e055`,
five rounds, `functions --engines jlens`):

| One rule on one thread, µs | Before | After | |
|---|---:|---:|---:|
| 1 item, with the host function | 2.956 | 2.502 | −15.4% |
| 1 item, without it | 1.923 | 1.829 | −4.9% |
| 19 items, with | 35.72 | 28.99 | −18.8% |
| 19 items, without | 17.41 | 17.01 | −2.3% |
| 141 items, with | 257.2 | 206.1 | −19.9% |
| 141 items, without | 128.3 | 121.2 | −5.6% |

A call costs 0.91 µs before and 0.60 after (the two forms' difference over 141 items; 0.96 and
0.63 over 19).

| The 49 rules by a pool's tasks | Before | After | |
|---|---:|---:|---:|
| With the host function, 1 thread: median, µs | 150.3 | 127.7 | −15.0% |
| 95th percentile, µs | 154.6 | 132.1 | −14.6% |
| a round, ms | 305.5 | 243.6 | −20.3% |
| 8 threads: median | 1,614 | 147.8 | −90.8% |
| 95th percentile | 2,112 | 426.9 | −79.8% |
| a round | 548.7 | 52.3 | −90.5% |
| 40 threads: median | 3,067 | 150.0 | −95.1% |
| 95th percentile | 16,085 | 453.1 | −97.2% |
| a round | 623.8 | 50.9 | −91.8% |
| Without it, 1 thread: median | 99.8 | 96.7 | −3.1% |
| a round | 151.6 | 146.4 | −3.5% |
| 8 threads: median | 107.2 | 103.8 | −3.2% |
| 95th percentile | 305.6 | 303.2 | −0.8% |
| a round | 31.97 | 30.86 | −3.5% |
| 40 threads: median | 110.4 | 106.8 | −3.2% |
| 95th percentile | 324.4 | 318.5 | −1.8% |
| a round | 31.37 | 30.54 | −2.6% |
| Without it, Java objects, 1 thread: median | 136.9 | 135.2 | −1.2% |
| a round | 174.3 | 169.6 | −2.7% |
| 8 threads: median | 485.8 | 530.8 | +9.3% |
| 95th percentile | 1,008 | 1,070 | +6.2% |
| a round | 40.82 | 40.79 | −0.1% |
| 40 threads: median | 1,122 | 1,310 | +16.8% |
| 95th percentile | 13,715 | 13,595 | −0.9% |
| a round | 39.55 | 39.03 | −1.3% |

Before, eight threads took longer over a round than one (549 against 306 ms): macOS parks a
thread that finds the lock taken, and 49 × 7 locks an evaluation of one item left few of them
free. After, the rules that call the function scale as those that do not (a round 4.7 times
faster on 8 threads, 4.7 without the call; the 95th percentile of the two, three times the
median, is the four efficiency cores). The rows without the call read 3% faster after, in
every column: placement, as no code of theirs changed.

**Java objects.** The third form waits too, and the same lock is on its path, where #47 did
not look for it: an evaluation against Java objects takes the buffers' lock five times, whatever the input's size
(read in the code, not counted: the `Reader` makes its buffer and asks its address; Rust finds
it for the root, then once for the levels; the `Reader` frees it), so 49 evaluations of one
item take 245, where a `Document` takes none. On 8 threads they take 486 to 531 µs at the median, 3.6 to 3.9 times one
thread's, where a `Document`'s take 1.07 times; the medians moved between the two JARs (+9.3%,
+16.8%, the second with spreads of 86% and 55%) and the rounds did not. That the wait is the
lock is not shown: each task's Java objects are new, and the collector and the reader's own
work were not told apart. It is 0.40 #48.

**Under Linux on four processors** (WSL 2 on the Ryzen, in use; `taskset -c 8,10,12,14`, so the
pool's 20 threads are five times the processors; rustc 1.100.1, OpenJDK 25.0.5; the same two
commits, eight rounds):

| | Before | After | |
|---|---:|---:|---:|
| 141 items on one thread, with the host function, µs | 340.9 | 301.2 | −11.6% |
| without it | 201.1 | 204.1 | +1.5% |
| With the host function, 1 thread: median, µs | 232.3 | 219.1 | −5.7% |
| a round, ms | 417.8 | 375.6 | −10.1% |
| 4 threads: median | 288.4 | 218.4 | −24.3% |
| 95th percentile | 457.7 | 374.6 | −18.2% |
| a round | 157.0 | 110.0 | −29.9% |
| 20 threads: median | 283.4 | 217.9 | −23.1% |
| 95th percentile | 6,546 | 417.7 | −93.6% |
| a round | 151.7 | 105.7 | −30.3% |
| Without it, 20 threads: median | 169.1 | 172.4 | +1.9% |
| 95th percentile | 289.4 | 293.0 | +1.3% |
| a round | 71.04 | 71.74 | +1.0% |
| Without it, Java objects, 20 threads: median | 237.1 | 238.2 | +0.5% |
| 95th percentile | 419.8 | 414.0 | −1.4% |
| a round | 81.89 | 84.50 | +3.2% |

A call costs 0.99 µs before and 0.69 after. Linux's lock spins before it sleeps, so the
median grew little before (283 against 232 µs) and the wait showed in the slowest evaluations,
as the adoption's reproduction had: 6.5 ms at the 95th percentile on 20 threads, now 0.42, and
one run of the eight after still read above 2 ms (a spread of 421%). A first comparison of
four rounds, with the machine busier, read 8.2 → 1.07 ms there, and Java objects on 20 threads
at 4.3 and 3.3 ms (spreads of 195% and 790%), where the eight rounds read 0.42: under Linux
the five locks of an evaluation of Java objects show now and then.

**The other cases, on the M1** (`rules cases --engines jlens`, five rounds, the same JARs):
none marked. 2,000 rules against a `Document` on one thread, 1.628 → 1.574 µs in a row (−3.3%)
and 1.837 → 1.786 in turn (−2.8%); on 1 to 8 threads +1.2 to +3.4% evaluations a second in a
row and +1.3 to +1.9% in turn; the 18 cases of `benches/cases.json`, converted and from JSON
text, within −3.5% and +1.2% (`group-by` converted +1.2%, `path` converted +0.5%, the rest at
or below +0.2%). The plain build reads 1 to 3% faster after on most rows, on code the item did
not change: placement again (#45's JAR read 2 to 3% slower the same way).

What a call still costs on one thread, 0.60 µs on the M1, was not told apart: the arguments
converted on each side, the call back's crossing, the Java objects of a call, the result
converted back. Logs: `~/workspaces/logs/040-47` on the M1 (script
`~/workspaces/logs/m040-47b.sh`; `m040-47.sh` built the second JAR from a stale branch, its
table not used), `~/g1-filter-47` in WSL.

## #39: mimalloc 2 on Windows

**The fault first.** With `ThreadsTest`'s loop of fresh threads back at 300, the Java suite on
mimalloc 3.3.2 ended the JVM in two runs of two (`EXCEPTION_ACCESS_VIOLATION` in
`jlens_capi.dll`, at the same address both times); on mimalloc 2.3.2 it passed twelve runs of
twelve. The Python package with the same mimalloc 3.3.2 did not show it: 240,000 short-lived
threads, one after another with a host function, in bursts of 16, and each starting while the
ones before it end, with evaluations detached from the interpreter.

**Time.** The Ryzen (Windows 11, left idle), the JAR and the wheel of `09fd7e6` against the
same code with mimalloc 2; `python.py ab` and `cargo xtask java-compare ab`, five rounds, then
`java-compare ab … rules --engines jlens`:

| Part | mimalloc 2 against 3.3.2 |
|---|---|
| Python, 36 numbers | −3.9% to +5.6%, none marked; the two index cases with Python values +4.4% and +5.6% (1.58 → 1.65 and 1.84 → 1.94 µs); spreads of 5 to 15% on both sides |
| Java, a `Document` | the spike's documents −4.8% to +3.9%; the cases −2.5% to +3.6%, but `path` −7.1%, marked (0.388 → 0.361 µs), and `regex over a long text` +5.1%, marked with a spread of 21% on mimalloc 2's side |
| Java, Java objects in | −4.6% to +4.6%, none marked |
| Java, JSON text, the spike's documents | −1.6% to +4.9%, none marked: the short paths over the text of 1,000 and of 100,000 items +3.7% to +4.9%, `$` over 100,000 items +3.1% |
| Java, JSON text, the cases | marked: `names over items` +13.8% (66.4 → 75.6 µs), the two index cases +11.9% and +12.2% (1.61 → 1.80 ms), `regex` +9.9%, `number formatting` +8.0%, `object constructor` +5.6%, `strings` +5.4%, `filter + aggregate` +5.2%; the others −4.3% to +4.7% |
| Java, one expression on JSON text, threads | −3.4% to −3.2% on 1 to 4 threads, −1.1% to −0.3% on 8, on 16 and on 1,000 virtual threads; with Java objects in, −0.5% to +2.2% |
| Java, 2,000 rules, one thread | in a row 3.16 → 3.05 µs (−3.5%), in turn 3.66 → 3.59 µs (−2.0%) |
| Java, 2,000 rules, threads | in a row +2.1% to +3.8% on 1 to 4, +8.6% on 8 and +7.2% on 16, marked; in turn −0.8% to −0.5% on 1 to 4, +4.3% on 8, +9.5% on 16, marked (2.13 → 2.33 million evaluations a second) |

ADR 0021 measured mimalloc 2 up to 18% slower on JSON text and 8% on `$` over a `Document` in
0.25: it is at most 14% on JSON text now, and nothing against a document.

**What it commits.** Read by `jlens.native_memory()` beside the process's own commit
(`GetProcessMemoryInfo`), each line a new process:

| | mimalloc 3.3.2 | mimalloc 2.3.2 |
|---|---|---|
| After the import | 2.7 MiB | 32.0 MiB |
| 16 threads after a small evaluation each | 8.5 MiB | 39.2 MiB |
| The guide's document (22.6 MB of text, counted 114.7 MB, 5.07 times) | 122.7 MiB, 1.12 times the count | 128.0 MiB, 1.17 times |
| The same held by four threads (counted 391.1 MB) | 410.5 MiB, 1.10 times | 416.0 MiB, 1.12 times |
| Five threads converting 15 MB of text (200,000 items), the peak | 572 MiB | 640 MiB |
| After four of those threads ended | 564 MiB, the process's | 384 MiB, with 640 committed |
| Then the document dropped and a small one made | 564 MiB | 81 MiB, the process's |
| Forty cycles of six threads converting a document and ending, at each tenth | 214 to 256 MiB, the process's | 64 MiB, with 190 committed |
| A call of `native_memory()` | 1.50 µs | 0.44 µs |

mimalloc 2 commits a segment of 32 MiB whole, but a thread's first while other threads live, and
takes a segment freed while partly committed out of the count at once (`_mi_arena_free`), though
it is decommitted at a later purge: until then the count reads below what the process has
committed for the package, and a process that allocates no new segment does not reach the purge.
mimalloc 3's count is the process's at every step, and does not lower until later conversions.

**Two settings tried and left.** Segments committed as their pages are used
(`MI_DEFAULT_EAGER_COMMIT=0`, given as `CXXFLAGS_x86_64_pc_windows_msvc`, since the crate
compiles mimalloc as C++ with MSVC): 0.5 MiB after the import and a peak of 539 MiB, but the
count drifts above the commit, 393 MiB counted with 140 MiB committed by the whole process after
a document was made and dropped five times. Memory returned at once (`MIMALLOC_PURGE_DELAY=0`,
which no default of the build sets): the count is the process's at every step, 1.7 MiB between
the cycles, but on a probe of eleven timings (the wheel, six alternated rounds) JSON text takes
11 to 43% longer, a conversion 38%, and three of four evaluations against a document 2 to 12%,
where plain mimalloc 2 is within −1.2% and +3.8% of mimalloc 3.

## #48: an evaluation's input without the buffers' lock

An evaluation against JSON text, or against Java objects, made a buffer by handle for its input
and freed it, through the table of buffers every thread shares. Counted first, on `cb8d7f1`
(`handles::locks()` around the exports, called as the Java package calls them):

| An evaluation against | Locks | Which |
|---|---:|---|
| JSON text | 4 | Java makes the text's buffer and asks its address; Rust finds it; Java frees it |
| Java objects | 5, and 6 once the reader is called back | Java makes the reader's buffer and asks its address; Rust checks the handle, finds the buffer for the input's level, and once more for the levels the reader returns; Java frees it |
| a `Document` | 0 | |
| nothing, audited | 5 | the expression found in its table, which an audit does not look up in the thread's cache; the reply made, its address and length asked, and freed |

A `Document` made from JSON text takes 8 (12 with a `Read`) and 1 when it is closed, once a
document: the text's buffer made, its address asked, the buffer taken, the document added, and
the reply made, asked twice and freed. #47's notes read five for Java objects in the code; the
check of the input's handle was the sixth.

#48 puts the input in the evaluation's scratch buffer, which a thread of the Java package keeps
for its replies (ADR 0021's amendment): the C API finds an input's buffer in its thread's cache,
`jlens_evaluate` takes its text's length, and the text, the levels and the list of documents
are read there before the reply is written. A thread's scratch buffer grows to the inputs
written in it, up to 64 KiB. An evaluation of either kind then takes no lock, and crosses into
Rust once, where it crossed four times.

**The harness.** `cargo xtask java-compare functions` gains a fourth form in its second table:
the rules without the call evaluated against the JSON text itself (`evaluateFromJson`), parsed
by each evaluation.

**On the M1** (macOS 27.2.1, idle; `java-compare ab` of the JAR of `cb8d7f1` and of `801f4ef`,
five rounds, `functions --engines jlens`), the 49 rules by a pool's tasks, an evaluation of the
49 against a list of one item in µs and a round in ms:

| | Before | After | |
|---|---:|---:|---:|
| Java objects, 1 thread: median | 134.0 | 125.7 | −6.2% |
| 95th percentile | 138.6 | 128.3 | −7.4% |
| a round | 170.0 | 168.0 | −1.1% |
| 8 threads: median | 522.1 | 131.7 | −74.8% |
| 95th percentile | 1,065 | 391.3 | −63.3% |
| a round | 40.57 | 35.88 | −11.6% |
| 40 threads: median | 1,170 | 132.0 | −88.7% |
| 95th percentile | 12,202 | 415.1 | −96.6% |
| a round | 39.03 | 34.84 | −10.7% |
| JSON text, 1 thread: median | 113.2 | 105.8 | −6.6% |
| 95th percentile | 115.2 | 107.5 | −6.7% |
| a round | 169.1 | 168.1 | −0.6% |
| 8 threads: median | 167.2 | 110.5 | −33.9% |
| 95th percentile | 680.4 | 329.5 | −51.6% |
| a round | 36.97 | 35.52 | −3.9% |
| 40 threads: median | 604.8 | 110.7 | −81.7% |
| 95th percentile | 10,636 | 349.0 | −96.7% |
| a round | 36.38 | 34.74 | −4.5% |
| A `Document`, without the host function, 8 threads: median | 104.1 | 104.0 | −0.1% |
| 95th percentile | 304.5 | 305.6 | +0.4% |
| a round | 31.00 | 30.93 | −0.2% |
| With the host function, 8 threads: median | 147.5 | 147.9 | +0.3% |
| 95th percentile | 431.8 | 432.9 | +0.3% |
| a round | 52.44 | 52.37 | −0.1% |

The wait was the lock. On 8 threads an evaluation of the 49 rules against Java objects took
3.9 times what it took on one, and takes 1.05 times; against JSON text 1.48 and 1.04 times; a
`Document`'s takes 1.07. The 95th percentile that is left, three times the median in every
form, is the four efficiency cores. On one thread both forms take 6 to 7% less: three
crossings into Rust fewer, and no buffer of 4 KiB made, zeroed and freed. The rows against a
`Document`, on 1 and 40 threads too, and the first table's rows (one rule on one thread, with
the host function and without it), are within −2.7% and +1.2%, none marked. A round gains less
than its small evaluations (−11% and −4% on 8 threads): the tasks against 19 and 141 items make
most of it, their evaluations longer for the same locks, and each task's parse by Jackson is
in it.

What a `Document` made and closed takes is left as it is: thirteen locks a task in this
harness, where the 49 evaluations of the other two forms took 294 and 196, and its rounds on 8
threads are 4.7 times faster than on one, as theirs now are.

**Under Linux on four processors** (WSL on the Ryzen, in use; `taskset -c 8,10,12,14`, eight
rounds; the JAR of `ca3e055`, whose code is `cb8d7f1`'s, against that of `801f4ef`):

| | Before | After | |
|---|---:|---:|---:|
| Java objects, 1 thread: median | 236.6 | 223.8 | −5.4% |
| 20 threads: median | 238.8 | 222.8 | −6.7% |
| 95th percentile | 416.5 | 401.4 | −3.6% |
| a round | 83.51 | 81.90 | −1.9% |
| JSON text, 1 thread: median | 204.7 | 196.5 | −4.0% |
| 20 threads: median | 206.0 | 195.3 | −5.2% |
| 95th percentile | 339.8 | 330.1 | −2.8% |
| a round | 81.92 | 80.03 | −2.3% |

The wait does not show there: before the change, 20 threads on four processors took at the
median what one thread took (239 and 237 µs against Java objects), and both gain what one
thread gains. The slowest round's 95th percentile on 20 threads was 12 times the fastest's
before and is 1.2 times after (2.1 and 1.1 times for JSON text), but the rows with the host
function, whose code did not change, spread ten times on both JARs: on a machine in use that
says nothing certain. The other rows are within −3.0% and +1.9%, none marked. Why the M1's
threads waited at a lock that Linux's did not was not looked into; #47's lock, taken seven
times for each item of each rule, showed on both.

**The other cases** (the M1, `rules cases --engines jlens`, five rounds): the 2,000 rules in a
row and in turn, on 1 to 8 threads, within −1.3% and +0.2%; the 36 rows of `benches/cases.json`
within −1.9% and +3.0%, but for `recursion` from JSON text, 261.1 → 273.1 µs (+4.6%, below the
mark). `cases` run again with seven rounds gave that row 284.8 → 270.5 µs (−5.0%, marked) and
the others within −3.2% and +1.8%: the case reads near 261 or near 285 µs from one run to the
next with either JAR, and near 271 with the new one both times. It is not this change's, which
an evaluation of JSON text of 24 KB meets only where its text is copied and found.

**Left.** A reply longer than the scratch buffer comes in a buffer of its own, four locks (made,
its address and length asked, freed), for any input; an evaluation inside a host function finds
its thread's scratch buffer taken by the outer one and makes another, freed when the outer one
ends, three locks an outer evaluation; an audited evaluation makes its reply's buffer, and its
input's. None was measured. Logs: `~/workspaces/logs/040-48` on the M1 (script
`~/workspaces/logs/m040-48.sh`), `~/g1-filter-48` in WSL.

## #49: a reply longer than the scratch buffer

#48 left a reply that does not fit its thread's scratch buffer in a buffer of its own. Counted
first, on `bc27428`, by a test of the C API that reads the reply as the Java package does
(`handles::locks()` around the evaluation and the reading of its reply):

| An evaluation against | A reply longer than the scratch buffer | A reply that fits |
|---|---:|---:|
| JSON text | 4 | 0 |
| the host's values | 4 | 0 |
| a `Document` | 4 | 0 |
| nothing | 4 | 0 |

The four are the reply's buffer made by Rust, its address and its length asked by Java, and the
buffer freed. The Java package's scratch buffers are 4 KiB when made and, since #48, grow to
the inputs written in them: an evaluation against a `Document` writes nothing there, so each of
its results past 4 KiB took the four locks, while a thread that had evaluated a JSON text of
12 KB had room for a reply that long.

**The harness.** `cargo xtask java-compare functions` gains a form in its second table: the 49
rules without the call give the document's `note`, a text of 5,000 characters, when no item
matches (`$exists(items[…]) ? unit : note`), against a `Document`, so the reply is 5 KiB
whatever the list's length. It runs third, before the forms against Java objects and JSON
text. Run last, as it first was, it showed nothing: on the M1 both JARs read 144 µs on one
thread, 151 on 8 and 160 on 40. A pool's threads take their scratch buffers from 64 slots, by
thread number, where the buffers stay for the life of the process, and the two forms before had
made them grow to their lists of 141 items, 16 KiB, in which a reply of 5 KiB fits with the old
JAR too (logs in `~/workspaces/logs/040-49-order` on the M1).

#49 makes a thread's scratch buffer grow to its replies (ADR 0021's amendment): when a reply
came in a buffer of its own and is no longer than 64 KiB, `Native.fitting` puts a scratch
buffer of the next power of two in the slot's place (three locks more, once: the new one made,
its address asked, the old one freed), and the next reply that long is written there.

**On the M1** (macOS 27.2.1, idle; `java-compare ab` of the JAR of `6e72a95`, whose package is
`bc27428`'s, and of `8a05b93`, five rounds, `functions --engines jlens`), the 49 rules that
give 5 KiB by a pool's tasks, an evaluation of the 49 against a list of one item in µs and a
round in ms:

| | Before | After | |
|---|---:|---:|---:|
| 1 thread: median | 145.8 | 145.0 | −0.5% |
| 95th percentile | 150.3 | 149.9 | −0.3% |
| a round | 154.5 | 154.3 | −0.2% |
| 8 threads: median | 399.7 | 151.6 | −62.1% |
| 95th percentile | 818.1 | 368.3 | −55.0% |
| a round | 34.93 | 32.46 | −7.1% |
| 40 threads: median | 1,169 | 159.3 | −86.4% |
| 95th percentile | 12,766 | 416.6 | −96.7% |
| a round | 34.65 | 32.27 | −6.9% |
| The rules with a short result, 8 threads: median | 104.3 | 104.6 | +0.3% |
| 95th percentile | 303.4 | 306.4 | +1.0% |
| a round | 31.05 | 30.98 | −0.2% |

The wait was the lock. On 8 threads an evaluation of the 49 rules took 2.7 times what it took
on one thread, and takes 1.05 times, as the rules with a short result do (1.08). Nine more
rounds gave the same: 398 → 152 µs at the median on 8 threads, 12.3 → 0.43 ms at the 95th
percentile on 40. One thread takes what it took: it crosses into Rust three times fewer, and
its reply is copied once more, into the scratch buffer, where Rust moved it into a buffer of
its own.

The other rows of the second table, in both runs: within −4.3% and +1.8%, none marked. The
first table's rows (one rule on one thread, a result of one boolean) against lists of 19 and
141 items read −13.6% to +23.8% in five rounds and −5.9% to +2.9% in nine, never marked: in
the nine their runs spread 10 to 47% with either JAR (17.2 and 17.7 µs at the median for 19
items without the call, spreads of 36 and 31%), as the rows of 141 items already did in #48's
run (15 and 23%). The native code those rows run is the same in both JARs. The row of 19 items
without the call spread 2% in #48's run, before the harness compiled a third set of rules: not
looked into, and to keep in mind when #14 reads that table.

**Under Linux on four processors** (WSL on the Ryzen, in use; `taskset -c 8,10,12,14`, eight
rounds, the same commits), the rules that give 5 KiB:

| | Before | After | |
|---|---:|---:|---:|
| 1 thread: median | 235.9 | 228.7 | −3.1% |
| 4 threads: median | 240.8 | 230.1 | −4.5% |
| 20 threads: median | 245.7 | 235.7 | −4.1% |
| 95th percentile | 3,959 | 1,014 | −74.4% |
| a round | 84.99 | 85.12 | +0.2% |

As with #48, the wait does not show at the median there: before the change 20 threads took
1.04 times what one took, and each count gains 3 to 5%. The 95th percentile on 20 threads fell
to a quarter, but its rounds spread 460% and 690% with the two JARs, and the same percentile of
the rows with the host function, whose code did not change, reads +29% with spreads of 590%
and 420%: on a machine in use that says nothing certain. The other rows' medians and rounds
are within −2.3% and +2.3%, none marked.

**The other cases** (the M1, `cases --engines jlens`, five rounds): the 36 rows of
`benches/cases.json` within −3.3% (`index into 10,000 items`, 0.367 → 0.355 µs) and +3.0%
(`group-by` against a `Document`), none marked.

**Left.** A reply past 64 KiB still comes in a buffer of its own, four locks, as an input past
it has its own; not measured at that size. Read in `Native` while looking for what hid the
wait: an evaluation that finds its slot empty, a thread of the same slot being in an
evaluation, makes a buffer and frees one, three locks, which the harness's pools, of 40 threads
at most on the M1, each on a slot of its own, never meet (#50). Logs: `~/workspaces/logs/040-49` on the M1 (scripts
`m040-49b.sh` and `m040-49c.sh` there; `functions-9.log` has the nine rounds), `~/g1-filter-49`
in WSL.

## #50: threads that meet on a slot of scratch buffers

#49 read in `Native` that the Java package keeps its scratch buffers in 64 slots, chosen by the
thread's number, one buffer a slot: an evaluation that finds its slot empty, another thread of
the slot being in an evaluation, makes a buffer of 4 KiB, and the release that finds the slot
filled frees one, three locks of the table of buffers. A reply past 4 KiB does not fit the new
buffer: it comes in a buffer of its own (four more) and `Native.fitting` makes a larger scratch
buffer (three more). The harness's pools, 40 threads at most on the M1 and numbered in a row,
have a slot each.

**Counted first.** `Native.scratchesMade()` counts the scratch buffers made, for the tests. A
probe with the harness's tasks (a document made, 49 evaluations of a rule against it, the
document closed; 140 and 400 tasks a round, 25 rounds), the buffers made in 171,500 and in
490,000 evaluations:

| | 140 tasks a round | 400 tasks a round |
|---|---:|---:|
| The M1: a pool of 200 threads | 88 | 51 |
| virtual threads, one a task | 2 | 21 |
| The Ryzen (Windows, 16 processors): a pool of 80 threads | 473 | 1,209 |
| a pool of 200 threads | 286 | 877 |
| virtual threads | 59 | 294 |
| Linux on four processors (WSL): a pool of 200 threads | 39 | 604 |
| virtual threads | 1 | 30 |

Less than three evaluations in a thousand make a buffer. A pool's threads are numbered in a row
and take their tasks in turn, so the threads that run at one moment are neighbours, on slots
beside one another; virtual threads made one a task are numbered in a row too.

**The harness.** `cargo xtask java-compare functions` gains two pools in its second table: 200
threads, an application server's, and virtual threads, one a task. Numbered in a row, as they
first were, they showed nothing on the M1 (`java-compare ab`, five rounds, the package against
the same with 1,024 slots, where no two threads of a pool share one): every row of the two
pools within −4.6% and +1.7%, none marked. Both now take their numbers apart: the factory
leaves up to 63 numbers before each thread, as an application does that makes other threads
meanwhile, so each falls on any slot. The same comparison then (the M1, five rounds): the rules
that give 5 KiB on 200 threads read 181.0 → 175.5 µs at the median (−3.1%) and 500.7 → 475.1 µs
at the 95th percentile (−5.1%, marked: no run of one JAR reaches the other's), the first run
having read −4.6% there; the other rows of the two pools within −2.3% and +2.1%, and the rounds
within −1.4% and +1.3%. The count with numbers apart is still small (the M1: 110 and 302 for
the pool of 200 threads, 326 and 1,060 for virtual threads): the tasks are short, and few of
those that run at one moment fall on one slot.

**Threads on one slot.** What two threads of a slot cost when they do evaluate at once, the
harness does not say, so a probe makes threads until their numbers fall on one slot and has
each evaluate one expression against a `Document` 400,000 times, beside as many threads on
slots of their own (`SlotProbeTest.java`, kept with the notes; three runs each, the median).
On the M1, with one buffer a slot:

| Result, threads | Evaluations that make a buffer | On one slot | On slots of their own | |
|---|---:|---:|---:|---:|
| A boolean, 2 | 0.2 to 0.4% | 335 ms | 323 ms | +4% |
| 4 | 0.4 to 0.5% | 346 ms | 334 ms | +4% |
| 8 | 7% | 895 ms | 519 ms | ×1.7 |
| 5 KiB, 2 | 31% | 858 ms | 778 ms | +10% |
| 4 | 64% | 1,516 ms | 856 ms | ×1.8 |
| 8 | 48% | 5,665 ms | 1,347 ms | ×4.2 |

It is the lock, and the reply past 4 KiB is where it costs: each buffer made for a taken slot
is too small for the reply, ten locks where a short result takes three. A buffer is freed when
two threads of the slot are outside an evaluation at once, and made again when both are in
one: with a short result each is in an evaluation nearly all the time and keeps its buffer,
and the Java string of 5,000 characters made after each evaluation, it seems, is what leaves
the two outside more often.

Two threads share a slot when their numbers are a multiple of 64 apart. Up to 64 threads
numbered in a row never do. Threads numbered as chance has it do: each of 8 that evaluate at
once has another on its slot 10 times in 100, each of 16, 21 times, each of 64, 63 times. An
evaluation inside a host function always found its thread's slot empty.

**The change.** A slot keeps up to four buffers, in four entries beside one another of the
pool's array, the slots 32 entries apart (ADR 0021's amendment). An evaluation takes the
buffer of its slot's first place, as before, one of the three others when that is empty, and
makes one only when the four are; its release puts the buffer in the first empty place and
frees it only when the four are filled. Two threads of a slot so keep a buffer each, and an
evaluation inside a host function keeps its own beside the outer one's. The look in the other
places and the search for an empty one are methods apart from `acquire` and `release`: with
the loop inside `release`, the rows against Java objects read 2 to 7% more at the median in a
first run of five rounds (rounds unchanged, none marked).

The probe again, the M1, the same threads on one slot before and after, and on slots of their
own:

| Result, threads | Buffers made | One place a slot | Four places | On slots of their own |
|---|---:|---:|---:|---:|
| A boolean, 2 | 2 | 335 ms | 334 ms | 323 ms |
| 4 | 4 | 346 ms | 346 ms | 335 ms |
| 8 | 0.2% of the evaluations | 895 ms | 594 ms | 503 ms |
| 5 KiB, 2 | 4 | 858 ms | 801 ms | 775 ms |
| 4 | 7 | 1,516 ms | 939 ms | 842 ms |
| 8 | 8% of the evaluations | 5,665 ms | 1,931 ms | 1,318 ms |

Up to four threads of a slot make a buffer each, and one more each when it grows to the reply.
What they still take above slots of their own, 3 to 12%, is the cache line they share: each
evaluation writes the slot's entries twice. Eight threads on one slot, which chance does not
give, are more than its places, and make buffers still. With the harness's tasks and numbers
apart, the M1 counts 11 and 0 buffers made for the pool of 200 threads, 42 and 23 for virtual
threads, where it counted 110 and 302, 326 and 1,060.

Under Linux (WSL on the Ryzen, in use, 16 processors), the probe with results of 5 KiB: two
threads on one slot 1,224 → 1,136 ms (1,137 on slots of their own), four 1,543 → 1,339 (1,339),
eight 3,594 → 2,196 (1,925); with a short result eight read 953 → 838 (815). The lock costs
less there, as #48 and #49 found, and the same buffers were made: 57% of the evaluations for
four threads with 5 KiB, 7 buffers after.

**The harness on the M1** (macOS 27.2.1, idle, thermal pressure nominal; `java-compare ab` of
the package with one place a slot and of the package as committed, `functions --engines
jlens`, nine rounds), the two new pools, an evaluation of the 49 rules against a list of one
item in µs and a round in ms:

| | Before | After | |
|---|---:|---:|---:|
| A result of 5 KiB, 200 threads: median | 178.4 | 179.5 | +0.6% |
| 95th percentile | 497.9 | 492.5 | −1.1% |
| a round | 32.57 | 32.62 | +0.2% |
| virtual threads: median | 151.1 | 154.9 | +2.5% |
| 95th percentile | 391.8 | 381.8 | −2.6% |
| a round | 32.83 | 32.83 | +0.0% |
| With the host function, 200 threads: median | 160.6 | 160.6 | −0.0% |
| 95th percentile | 489.6 | 496.0 | +1.3% |
| a round | 51.88 | 52.44 | +1.1% |
| Java objects, 200 threads: median | 131.9 | 134.1 | +1.7% |
| virtual threads: median | 131.6 | 138.0 | +4.8% |
| a round | 35.57 | 35.79 | +0.6% |

No row is marked, of the 75 of that table or the six of the first. The harness's tasks seldom meet on a slot, so what
1,024 slots showed at the 95th percentile of the rules that give 5 KiB on 200 threads (−4.6%
and −5.1%) reads −1.1% here and −3.2% in the first run of five rounds: within what the runs
spread (6 and 10%). The rows against Java objects read +0.4% to +1.7% at the median on the
fixed pools and +4.8% on virtual threads, with 95th percentiles within −0.9% and +0.9% and
rounds within −0.2% and +0.6%; the runs of the new package spread 6 to 8% there, those of the
old 2 to 3%.

**The other cases** (the M1, the same two packages, five rounds each): `rules --engines jlens`,
the 2,000 rules in a row and in turn on one thread within −0.3% and +0.1%, and on 1 to 8
threads within −0.5% and +1.1%; `cases --engines jlens`, the 36 rows of `benches/cases.json`
within −1.4% (`path` against a `Document`, 0.202 → 0.199 µs) and +1.7% (`index into 10,000
items`, 0.357 → 0.363 µs); `cases --engines jlens,jlens-objects`, the same against Java
objects, 36 rows within −1.9% (`object constructor`, 99.9 → 98.1 µs) and +2.1% (`index in a
variable`, 1.126 → 1.150 µs). None marked.

**Under Linux on four processors** (WSL on the Ryzen, in use; `taskset -c 8,10,12,14`, eight
rounds, `functions --engines jlens`): no row marked; the medians of the second table within
−1.0% and +0.3%, its rounds within −1.8% and +2.8%, the first table within −0.7% and +0.4%.
The 95th percentiles read −9.4% to +3.0%, their runs spreading up to 496% on that machine.

**Left.** Threads of one slot that evaluate at once write one cache line, 3 to 12% on the M1
for up to four of them, and more than four of a slot at once still make buffers; a place for
each thread of a slot would need the slot to know its threads. The buffers kept may now be
16 MiB (64 slots of four buffers of up to 64 KiB), where they were at most 4 MiB: a slot has a
second only once two of its threads were in evaluations at once. Logs: `~/workspaces/logs` on
the M1, `040-50` (in a row, against 1,024 slots), `040-50b` (numbers apart, against 1,024
slots, and the probe with one place), `040-50c` (four places, the loop inside `release`) and
`040-50d` (as committed), with the scripts `m040-50{,b,c,d,f}.sh`; `~/g1-filter-50` (in a
row) and `~/g1-filter-50c` (as committed) in WSL.

## #52: the stack's floor in a host function's call back

`HostCaller::apply` reads the floor of the stack the call back runs on, `stacker`'s limit once
more after `Callable::call`'s own look at it, and `call_host` puts back the floor and the depth it
found, a load and a store each for every host call.

`cargo xtask java-compare functions` has no rule whose host function calls back, so it reads the
second alone. A probe in Rust reads both (`callback_probe.rs`: `[1..100000].(…)`, the fastest of
15 evaluations, 20 runs of each build in alternation on the M1, macOS 27.2.1, idle), the median in
ns:

| | Before | After | |
|---|---:|---:|---:|
| A host function that calls a lambda back | 144.9 | 149.0 | +2.8% |
| A host function that gives a number | 75.6 | 75.9 | +0.3% |
| A lambda, no host function | 49.3 | 49.3 | +0.1% |

A call back takes 4 ns more, on the smallest one there is.

**The other cases**, on the M1, before `call_host` put the depth back too (the floor alone).
`java-compare ab … functions --engines jlens`, five rounds: no row marked. The rules that call the
host function read −4.1% to −0.2%, with medians and rounds alike; the others −7.1% to +5.2%, the
ends of runs that spread 31% and 7%, on a path that did not change (the medians against Java
objects +4.2% to +5.2%, their rounds −3.2% to −1.7%). `cargo xtask ab HEAD .`, ten rounds,
`evaluate`: every case within −2.8% (`path`, −0.4% fastest) and +1.3% (`strings`, −0.2% fastest).
Logs: `~/workspaces/logs` on the M1, `040-52` and `040-52b`, with the scripts `m040-52{,b}.sh` and
the probe.

## #53: WebAssembly where V8's stack runs out

**How V8's stack relates to the module's** (Node 24.24 on the Ryzen, ten shapes of recursion,
audited or not, first runs and after 300 to 400). V8's stack left was read with the probe below, by
bisection, at each look. The code that takes 32 KiB of the stack in linear memory takes 37 to 61 KiB
of V8's: 1.2 to 1.9 bytes for each, so `engine.rs` counts 2. At the default `maxDepth` of 500 at
least 406 KiB of V8's 984 are left, but for calls back: one into the module (`$apply($f, …)`)
takes 4.5 to 5 KiB of V8's stack and next to nothing in linear memory, which is why nested entries
are counted.

**The probe.** `Reflect.apply(Array.isArray, undefined, items)` puts every item on V8's stack, or
throws a `RangeError` that JavaScript catches: 0.45 µs for 4 KB, 1.6 for 16, 3.2 for 32, 6.4 for 64
and 13 for 128. An evaluation that stays within 256 KiB of the module's stack never asks.

**How deep an evaluation fits** (`$f := function($n) { $n <= 0 ? 0 : … }` with `maxDepth` at
100,000; the deepest call that gives a value, by bisection, in a process for each cell). The levels
are the least `maxDepth` that depth needs, after 400 runs and audited, the lowest of the four:

| Body | First runs | After 400 | Audited, first | Audited, after 400 | Levels |
|---|---:|---:|---:|---:|---:|
| transform | 250 | 234 | 226 | 226 | 909 |
| order-by | 394 | 339 | 315 | 315 | 950 |
| `$n = 0 ? 0 : 1 + $f($n - 1)` | 468 | 347 | 312 | 312 | 1,253 |
| object, group | 452 | 355 | 343 | 343 | 1,034 |
| filter | 464 | 390 | 425 | 355 | 1,070 |
| `[$f($n - 1)]` | 562 | 433 | 390 | 390 | 1,175 |
| `$f($n - 1) + 1` | 565 | 440 | 402 | 402 | 1,211 |

Every failure was `D1011`. Before, the same recursions overflowed V8's stack from 660 levels on
(the guide's table then, whose function had no condition: two levels a call).

**The package before and after** (the M1, macOS 27.2.1, idle, Node 24.23; `e842665` against the
code as committed but for `Sink::reserve`, which then made room at once for a long level without
a limit; seven processes of each in alternation, 50 ms a case; median in µs):

| | Before | After | Median | Fastest |
|---|---:|---:|---:|---:|
| A host function given a function | 23.95 | 3.77 | −84.3% | −84.6% |
| A call back | 25.08 | 4.91 | −80.4% | −80.4% |
| 1,000 calls back in one evaluation | 953 | 934 | −2.0% | −1.4% |
| A host function | 2.71 | 2.62 | −3.3% | −3.2% |
| 1,000 calls of a host function | 935 | 897 | −4.1% | −4.3% |
| An evaluation in a host function | 4.30 | 4.20 | −2.2% | −3.1% |
| An evaluation that throws | 9.02 | 7.13 | −20.9% | −21.6% |
| `evaluateJson`, a small text | 1.16 | 1.15 | −1.3% | −1.0% |
| Compiling | 1.82 | 1.83 | +0.5% | +0.5% |
| A path, a small object | 2.17 | 2.16 | −0.5% | +1.1% |
| A sum of 2 items | 4.57 | 4.68 | +2.4% | +0.8% |
| A path against a `Document` | 0.60 | 0.60 | +0.2% | +2.3% |
| Recursions of 50 and 160 calls | 15.2, 47.6 | 15.1, 47.8 | −0.0, +0.5% | +0.1, +0.8% |

Arrays of 1,000 to 1,000,000 items without a timeout (numbers, strings, dates, objects of which one
field is read or all): every median within −1.9 and +0.8%, every fastest within −0.9 and +1.1%.

What a first version cost, and why it went: a check of each text in Rust (`JsValue::as_string`)
took 0.2 µs a call of `evaluateJson` (+17%) and is now in the generated module; an array of the
arguments for each host call, +11 to +27%, is now made only past three arguments or for a function;
and reading every array past 4,096 items in parts, +3 to +5%, is now for a timeout, or past 2^20.

**A long array under a timeout** (`ints.mjs`, ns an item, the fastest of 0.5 s, twice each, the same
machine), read in parts of 4,096 past 16,384 items:

| | 20,000 items, before | After | 200,000 items, before | After |
|---|---:|---:|---:|---:|
| `$sum($)`, integers | 38.1 | 41.3 | 41.6 | 49.7 |
| `$sum($)`, decimals | 90.0 | 93.1 | 101.1 | 112.8 |
| `$count($[$ = 'a'])`, strings | 115.8 | 120.7 | 116.3 | 121.2 |
| `$sum(price)`, objects | 138.9 | 132.3 | 149.8 | 138.8 |

Copying the items costs 4 to 8 ns each; `slice` in place of a loop saved about 1, and parts of
16,384 nothing.

**Five million items without a timeout** (`five.mjs`, the code as committed, the fastest of six,
two processes each alike): `$sum($)` of integers 48.8 → 51.6 ns an item, with the module's memory at
313 → 197 MB; a sparse array under `$count($[$ = 1])` 69.9 → 78 ns, 299 → 197 MB. The text is no
longer held whole. Room made at once for all the items took 85 MB, but it trusts the length a
source tells, a Python or Java host's too. The six small and host cases of the table above, run
again on the code as committed against the one above, read −0.2 to +2.1% in the fastest rounds,
with nothing changed on their path: the placement's share.

**The core** (`cargo xtask ab HEAD .` on the M1, ten rounds, the same code). `document`: −4.1% to
+1.7%; `evaluate`: −3.8% to +2.8%; `source`: −1.8% to +3.6%, where `strings` and `recursion`, the
two at +3.6%, read +0.5 and +0.1% in a second run. An evaluation has two more cells to set, and
nothing else on its way without a timeout.

**Size.** 755 KiB gzipped, 1.9 more than before, of a budget of 760.

## #54: pictures and `$clone` of a text, within the limits

**Long texts** (the release CLI on the Ryzen under Windows, one run each; texts of 10 MB,
`--max-string-length 10` unless said; the peak of the memory committed, the input alone taking
29 MB, and the time of the whole process, which reads the input in 25 to 50 ms):

| | Before | After |
|---|---:|---:|
| `$formatNumber(1, "0,0,…0")` | 297 MB, 337 ms | 29 MB, 93 ms |
| The same under `--timeout 50` | `U1001` after 340 ms | `D1012` after 82 ms |
| `$formatNumber(1, "#,#,…0")`, which gives "1" | 219 MB, 362 ms | 29 MB, 91 ms |
| `$formatNumber` of eight pictures whose options give three signs of 10 MB | 368 MB, 139 ms | 29 MB, 26 ms |
| `$formatInteger(1, "aa…0")` | 757 MB, 492 ms | 29 MB, 41 ms |
| `$parseInteger("1", "aa…0")`, which gives 1 | 799 MB, 570 ms | 29 MB, 159 ms |
| `$fromMillis(120, "[f::…0]")` | 1,395 MB, 982 ms | 29 MB, 109 ms |
| The same under `--timeout 50` | `U1001` after 982 ms | `D1012` after 82 ms |
| `$fromMillis(120, "[Y][Y]…")` | 1,481 MB, 743 ms | 29 MB, 240 ms |
| `$fromMillis(120, "[ Y][ Y]…")` | 1,481 MB, 630 ms | 51 MB, 219 ms |
| `$toMillis("2018", "[Y][Y]…")`, which gives nothing | 1,481 MB, 742 ms | 29 MB, 232 ms |
| `$clone(?)` of a million items (2 MB), `--max-array-length 10` | 176 MB, passed | 14 MB, `U1001` |
| The same without a limit | 176 MB, 92 ms | 77 MB, 59 ms |

**Short pictures** (a probe that links both cores, `$map` over 5,000 numbers, the fastest of 60
rounds taken in turn, on the Ryzen under Windows; ns a call, the lambda's call among them):

| | Before | After | |
|---|---:|---:|---:|
| `$formatInteger(…, '#,##0')` | 1,382 | 1,167 | −15.5% |
| `$formatInteger(…, 'w')` | 1,698 | 1,754 | +3.3% |
| `$fromMillis(…)` | 8,283 | 3,734 | −54.9% |
| `$fromMillis(…, '[D1o] [MNn] [Y]')` | 3,431 | 2,019 | −41.2% |
| `$toMillis('2018-03-23', '[Y0001]-[M01]-[D01]')` | 5,595 | 4,508 | −19.4% |
| `$parseInteger('1,234', '#,##0')` | 1,406 | 1,171 | −16.7% |

`$formatNumber` read from −0.4 to +4.1% with `'#,##0.00'` in five runs of the same code or of one
that changed only the dates, so it was built again with its functions and blocks aligned, in two
runs that agree within 1%:

| Aligned | Before | After | |
|---|---:|---:|---:|
| `$formatNumber(…, '#,##0.00')` | 1,295 | 1,291 | −0.3% |
| `$formatNumber(…, '#,##,##0.00')`, irregular groups | 1,302 | 1,352 | +3.9% |
| `$formatNumber(…, '#,##0.0%')`, negative | 1,245 | 1,248 | +0.2% |
| The same with a `minus-sign` | 1,372 | 1,300 | −5.3% |
| Ten pictures in turn, more than are kept | 2,805 | 2,501 | −10.8% |

**The same texts.** Both cores, linked in one program, gave the same value or the same error for
36 million random calls of the five functions, half of them under a limit of 0 to 39 bytes, with
options that share characters with the digits among them, but for the `U1001`s that were false
before: a marker whose text is shorter than its digits, and an invalid one.

**Size.** 757 KiB gzipped, 2 more than before, of a budget of 760.

## #55: work the limits do not count, and the same count with and without a tracer

**The review's cases** (a probe on the Ryzen under Windows, one run each: the outcome and the time
under the limit the review gave, without a tracer; under a tracer the first four failed before
too):

| | Limit | Before | After |
|---|---:|---:|---:|
| `[1..100].($s = "…")`, texts of 200 KB | 1,000 | passed, 1 ms | `U1006`, 2 ms |
| `$count(items[code = "…"])`, the same | 1,000 | passed, 2 ms | `U1006`, 1 ms |
| `[1..500]{"…": 1}`, a key of 200 KB | 5,000 | passed, 2 ms | `U1006`, 1 ms |
| `[1..1000][$arr]`, 10,000 numbers and a text | 5,000 | passed, 0.2 ms | `U1006`, 0.2 ms |
| `[1..2000]{$k: 1}`, a key of 1 MB | 10,000 | passed, 41 ms | `U1006`, 5 ms |
| `$merge` of 100 objects of 12 keys of 1 MB | 1,000 | passed, 96 ms | `U1006`, 10 ms |
| `$sift` over the same | 5,000 | passed, 199 ms | `U1006`, 15 ms |
| `$replace`, 1,000 matches at one offset inside a pair, 800 KB | 15,000 | passed, 890 ms | passes, 4 ms |
| The same, each match behind the last | 15,000 | passed, 1,370 ms | `U1006`, 134 ms |
| `$m.next()` 1,000 times over 4 MB | 20,000 | passed, 4,596 ms | `U1006`, 294 ms |

**The core** (`cargo xtask ab 2cef9399 .` on the M1, medians of nine or ten rounds). The whole
workload read −2.9% to +2.2% in `evaluate`, and −1.8% to +3.2% in `source`, where the most was
`index in a variable`: a predicate that gives one number now picks its item without an array for
the number and a list for the position, which more than pays for the count. A first form counted a
transform's keys one by one, and made it 3% slower; they are counted together, as they are copied.
The final code, and the forms it touches, which the workload does not have:

| | `evaluate` | `source` | `document` |
|---|---:|---:|---:|
| `index in a variable` | −8.2% | −5.1% | −9.4% |
| `transform` | +0.1% | +0.6% | +0.1% |
| `recursion`, whose path did not change | +0.8% | +0.2% | +1.2% |
| `$merge(items)` | −2.2% | −0.5% | −3.5% |
| `items.$sift(function($v, $k) { $k != 'tax' })` | +0.1% | +2.1% | +0.4% |
| A transform that deletes two fields | +2.2% | +1.8% | +2.2% |
| `group-by` * | −2.5% | −2.3% | −2.0% |
| `items[[0..19]].code` of 10,000 * | −2.7% | −2.8% | −6.2% |
| `items.(type = 'electronic')` * | +0.9% | +0.6% | +1.0% |
| The same with texts of 31 bytes, compared * | +0.9% | +1.1% | +0.7% |
| `$count(items[type = 'electronic'])` * | +0.9% | −0.5% | −0.9% |
| An object of ten fields for each item * | −1.6% | −1.7% | −2.5% |
| `$replace` of each word by a function, 20 KB * | +0.1% | −0.6% | −0.5% |
| `$split` by a regular expression, 20 KB * | −0.4% | −0.3% | −0.3% |

\* Measured before the transform's keys were counted together, the only change after.

**Size.** 758 KiB gzipped, 1 more than before, of a budget of 760.

## #56: the memory a regular expression takes to compile

**The patterns** (a probe on the Ryzen under Windows: `jlens-regress` with an allocator that counts
the bytes asked for, one compilation each; V8 is Node 24's):

| Pattern | Size | Peak before | After | Time before | After |
|---|---:|---:|---:|---:|---:|
| `[\p{C}…]`, 50,000 times, `u` | 244 KB | 653.2 MB | 0.0 MB | 547 ms | 576 ms |
| The same with `v` | 244 KB | 0.0 MB | 0.0 MB | 566 ms | 565 ms |
| `\p{C}…` outside a class, 50,000 times, `u` | 244 KB | 397.7 MB | 7.1 MB | 388 ms | 186 ms |
| The same with `iu` | 244 KB | 397.7 MB | 7.1 MB | 8,826 ms | 8,669 ms |
| `[\p{C}a]…`, 40,000 times, `u` | 312 KB | 318.7 MB | 6.2 MB | 604 ms | 450 ms |
| 25,000 different `[\p{C}xy]`, `u` | 317 KB | 483.6 MB, 143 kept | 65.6 MB, `S0302` | 789 ms | 296 ms |
| 65,000 names below 254 groups | 631 KB | 268.0 MB | 14.9 MB | 478 ms | 95 ms |
| 100,000 names below 254 groups | 1 MB | 405.7 MB, `S0302` | 14.9 MB, `S0302` | 689 ms | 53 ms |

V8 compiles 10,000 `\p{C}`, or 10,000 different `[\p{C}xy]` (166 MB at the peak), and refuses 30,000
and 14,000 with `Stack overflow`: the cap of 2^23 ranges, 11,300 such classes, refuses none that it
takes. Small patterns compile in −6 to +6% (twelve of them, 2 to 14 µs).

**The engine's benchmark** (aligned, on the M1, the median of four rounds alternated, `a` is
`aaba537`): with no interrupt, searches −1.3 to +0.9%; with one, −2.3 to +0.7%; compiling a date's
pattern −5%, an e-mail's level, `\p{L}`'s +3.4% (2.9 → 3.0 µs). The loop over one character
(`words`) reads +0.7 and −0.5%. Through jlens (`cargo xtask ab aaba537f .`, ten rounds): `regex` −0.6%,
0.0% with a timeout; `regex over a long text` +0.5 and +0.2%; `path`, whose code did not change,
+0.4%.

**The same matches.** Both engines, linked in one program, gave the same matches, groups or errors
for 0.7 million random patterns of classes and groups, and 7.9 million of nested groups and
alternatives with four names, 0.37 million of them valid with a name used twice. With the engine's
debug assertions, where a chunk of the loop over one character is 32 iterations and an entry 75,
72,000 random patterns of such loops gave the same with an interrupt, without one and in the
engine before, and the same with and without one under a random limit of 1 to 12 entries.

**Left: compiling asks no limit.** Under a timeout of 50 ms, the fourth pattern above stops at 9.3 s,
and 11,000 different classes with `iu` (96 KB of characters) at 2.4 s: closing a property's ranges
over case takes some 0.18 ms. It is #64.

**Size.** 760.2 KiB gzipped, 2 more than before, past the budget of 760: raised to 800, as 0.40's two
reviews left fixes in every part of the module and the items left add more. A map of the same type as the
emitter's where a set was, and paths as indexes where they were counted references, took 0.9 KB
back.

## #58: the text of an audit's nodes, and a function called back in Java

On the M1, `f867a55` against the change.

**A long text under parentheses** (a string of 1 MB in 240 of them; `jlens eval --audit json
--audit-level full`, the whole process, the last two of three runs alternated): 320 and 330 ms
before, 10 and 10 after, at the same 26.2 MiB. At `decisions`, which records one node, 10 ms both.

**The shipping rule** (`cargo bench -p jlens-core -- audit`, four seconds each):

| | Before | After | |
|---|---:|---:|---:|
| No tracer | 58.9 µs | 57.9 µs | −1.8% |
| `decisions` | 391.5 µs | 383.0 µs | −2.1% |
| `full` | 4.04 ms | 3.87 ms | −4.1% |

No code of an evaluation without a tracer changed, so its −1.8% is the code's placement, and about as
much of the others may be. The text is made once an evaluation, from the comments the lexer
kept, where each node made its own.

**A function called back** (a host function that calls the function it was given 20,000 times, the
median of 60 evaluations, four runs alternated): 187 to 188 ns a call before, 183 to 189 after. One
of the outer evaluation, called from a host function of an evaluation nested in it: 190 to 191 ns
before, 223 to 246 after, as it runs with the outer evaluation's host, bound for the call.

## #61: a schema in several documents

On the Ryzen, `jlens check` with a schema of 2.3 MB (16,000 fields, each an object of two) whose
field `first` leads to a chain of small documents; the whole process, three runs alternated, one
for the last base; memory at its peak.

| Documents | Before | After |
|---|---:|---:|
| 1 | 226 to 257 ms, 116 MiB | 184 to 206 ms, 113 MiB |
| A chain of 30 | 2.7 s | 187 to 220 ms |
| A chain of 120, each referred to twice | 21.1 s, 618 MiB | 319 to 336 ms, 188 MiB |

The base read the schema and every document found again after each answer. The same questions are
now answered by a walk over the schemas a load reads, which looks at each once, and one read at
the end.

**The same schemas.** A property compares the load with the old loop, kept in the tests: the same
questions but for their order within a round, the same schema and report, or the same error
(100,000 cases). The library and the base's, linked in one program, over 52,000 random schemas of
recursive and chained definitions: none that the base loads is refused, those of the keywords a
load reads give the same schema, and each that is loaded is written back as one that loads, where
15 of the base's were not.

**Nothing looked at outside.** `jlens lsp --untrusted` on Linux under `gdb`, which stopped at each
system call that takes a path, on a workspace with an absolute link and a relative one out of it: it
read the links themselves and nothing past them.

## #62: a boxed primitive told as `JSON.stringify` tells it

Each object and array the WebAssembly package reads was asked whether it is an `instanceof`
`Number`, `String`, `Boolean` or `BigInt`, which is wrong for a boxed primitive of another realm and
for what only inherits from those prototypes. Two forms were tried, each against the package built
before the change, on the M1 (Node.js 24.23.0, each package in a process of its own, alternated, five
rounds; µs per evaluation, the median):

| Case | Before | The tag of each object | | The prototypes first | |
|---|---:|---:|---:|---:|---:|
| A path into a small object | 2.13 | 2.16 | +1.8% | 2.14 | +0.5% |
| 12 objects, one in another | 7.37 | 7.48 | +1.4% | 7.31 | 0.0% |
| 1,000 plain objects, 3 fields each | 767 | 791 | +3.1% | 766 | −0.3% |
| 1,000 of a class, 3 fields each | 770 | 792 | +2.9% | 774 | +0.1% |
| 1,000 with no prototype, 3 fields each | 761 | 793 | +4.2% | 772 | +1.3% |
| 1,000 arrays of 2 | 219 | 220 | +0.2% | 220 | +0.2% |
| Control: 1,000 numbers | 123 | 121 | −1.5% | 124 | +1.0% |

The percentages are of the "before" of the same run; the column shows that of the first. The first
form asked `Object.prototype.toString` of every object. The second, kept, asks the four
`instanceof` as before and one more, of `Object`: only what they do not clear goes to
`JSON.stringify` itself, given the object by a `toJSON` and asked for no key, which writes `{}`
for what boxes nothing (220 ns on the Ryzen, however large the object). An object with no
prototype is told by its tag, which spares it that.

## #63: the Java package's buffers grow in `long`

`Reader` and `Writer`, which write a level of the host's objects and the variables, ask for room
before each value. The sum and the comparison are in `long` now, as two texts of 1.2 GB passed 2 GiB
as a negative `int`. The JAR of `2ff998f` against the one with the change, on the M1
(`java-compare ab`, engines `jlens` and `jlens-objects`, five rounds; the median of each against
the other's):

| What | Java objects | A `Document`, or JSON text |
|---|---:|---:|
| The spike's documents, 1,000 items, 6 expressions | −1.5 to +2.0% | −6.2 to +0.2% |
| `benches/cases.json`, 17 cases, but for the one below | −4.9 to +1.5% | −7.8 to +1.3% |
| `filter + aggregate`, objects converted before | +10.7% | −0.7 to −0.5% |

No difference was one that every run agreed on. The largest ones, all in favour of the new JAR, are
of `$` and `object constructor`, whose runs vary by 4 to 24% with either JAR.

`filter + aggregate` was run again, after the two cases that precede it, eight rounds: +4.3%
(56.2 → 58.7 µs), the runs of the old JAR 15.0% apart and those of the new 13.1%. Both have fast runs
and slow ones, so the median follows how many of each a series has. The case before it, which reads
the same level, gave −5.1%. Thirteen rounds do not tell whether the change moves the odds of a slow
run; #14's measure has the case again.

## #64: compiling a regular expression within the limits

**The stops.** `jlens eval --timeout 50`, a release build on the Ryzen under Windows, the time of the
whole process less that of `/b/` (8 ms), the best of three; before, on `68007d8` (#56):

| Pattern | Size | Before | After | With no limit, after |
|---|---:|---:|---:|---:|
| `\p{C}` 50,000 times, `iu` | 244 KB | 9.3 s | 52 ms | 165 ms |
| 11,000 different `[\p{C}xy]`, `iu` | 150 KB | 2.4 s | 52 ms | 641 ms |
| 250 groups around `a.` 500,000 times | 1 MB | | 102 ms | 162 ms |
| `[a]\|` 250,000 times, `i` | 1 MB | | 63 ms | 161 ms |
| `a` 1,000,000 times, `i` | 1 MB | | 61 ms | 337 ms |

A step stands for 6 to 90 µs, whatever the pattern: what takes longest between two questions is
freeing the tree of a pattern of 1 MB, 5 to 31 ms.

**Compiling, on the M1** (the fork alone, `lto = "fat"`, before is `fd2ca89`; the best of up to five):

| Pattern | Flags | Before | After |
|---|---|---:|---:|
| `\p{C}` 50,000 times | `iu` | 6,512 ms | 198 ms |
| The same | `u` | 150 ms | 152 ms |
| 11,000 different `[\p{C}xy]` | `iu` | 1,935 ms | 736 ms |
| The same | `u` | 532 ms | 532 ms |
| `[^\p{C}]` 40,000 times | `iv` | 5,691 ms | 206 ms |
| `[\p{L}--\p{Lu}]` 20,000 times | `iv` | 3,650 ms | 162 ms |
| `[\0-\uffff]` 50,000 times | `i` | 945 ms | 11 ms |
| 250 groups around `a.` 500,000 times | | 984 ms | 81 ms |
| `a` 1,000,000 times | | 67.5 ms | 73.8 ms |
| `a\|` 500,000 times | | 140.5 ms | 135.8 ms |

Seventeen short patterns, the best of four runs of each build in turn: the three with a property and
`iu` or `iv` −79 to −82% (`/\p{L}+/iu` 164 → 30 µs), the two with classes under `i` −30 and −43%
(an e-mail's 6.9 → 4.8 µs), and the other twelve +2.1 to +12.9%, 14 to 400 ns (`/abc/` 674 → 688 ns,
`/^\d+$/` 746 → 842, `/(error|warn|info|debug): (.*)/i` 7.4 → 7.8 µs): the counting, and the walk that
now finds the sequences to join from the root down.

**The evaluator** (`cargo xtask ab fd2ca89 .`, ten rounds, on the M1): `evaluate` −1.9 to +1.8% at the
median and −1.0 to +1.2% in the fastest rounds, `regex` −1.9 and −0.3%; `source`, which compiles the
expression and its pattern each time, −1.6 to +2.3% and −0.9 to +2.1%, `regex` +0.2 and +0.4%.
The two cases furthest up, run again with twenty rounds: `path` −1.0 and +0.3%, `names over items` +0.4
and −2.4%, where `fd2ca89` against itself reads −1.0 and +1.0%, +0.6 and +0.5%.

**The stack** a level of nesting takes to compile (release, x86-64): 1.9 KiB, 1.8 before, of the 4 that
`regex_compile_headroom` counts; in a debug build 7.0, 6.9 before, of 10. With 4,096 alternatives at each level, the group the
last, 3.0 (760 KiB for 254 groups), as before; in a debug build 13.6, 13.0 before, which passed the 10:
it is 20 now.

**The same programs.** The engine before and after wrote the same program, or the same error, for
55,920 patterns: the corpus's and random ones, 21,529 of them valid.

**Size.** 774.7 KiB gzipped, of the 800 of the budget.

## #65: where a match may begin

**The engine alone, on the M1** (`cargo bench -p jlens-regress --bench engine`, aligned, with the
features jlens builds it with; before is `975d824`, after the four ports and the walk over balanced
alternations; the median of three rounds alternated, each on a copy of its program):

| Case | Pattern | Before | After | With an interrupt, before | After |
|---|---|---:|---:|---:|---:|
| word boundary, literal | `\bstatus\b` | 101.9 µs | 5.8 µs | 137.6 µs | 5.8 µs |
| start of a line, literal | `^2026`, `m` | 73.4 µs | 5.0 µs | 78.0 µs | 5.1 µs |
| start or a space | `(?:^\|\s)id=` | 202.4 µs | 36.1 µs | 206.5 µs | 35.7 µs |
| optional sign, digits | `-?\d+` | 219.9 µs | 117.3 µs | 233.0 µs | 126.8 µs |
| alternation of words | `\b(?:fox\|dog\|cat)s?\b` | 146.0 µs | 31.0 µs | 154.0 µs | 31.2 µs |
| words | `\b\w+\b` | 181.7 µs | 163.7 µs | 183.1 µs | 164.9 µs |
| digits | `\d+` | 103.4 µs | 103.4 µs | 104.5 µs | 104.5 µs |
| words around a sign, no match | `\w+@\w+` | 188.9 µs | 188.9 µs | 194.2 µs | 194.3 µs |

The last row is the median of fifteen rounds: two builds of the after read one round in fifteen 17%
slower, and three rounds had drawn two of them. The other fourteen searches and the compilations move
by −1.6 to +2.6%. The first four rows, `digits` and `words around a sign` are new in `engine.json`.

**The two patterns the trial on the Ryzen found slower** (`\w+@\w+` +27%, `\d+` +8%) compile to the
same program and run the same instructions: under callgrind on x86-64, a search of the text above
takes 4,579,315 and 2,080,473 before and after, where `\bstatus\b` goes from 2,259,400 to 115,180
and `-?\d+` from 5,079,822 to 2,621,005. What the trial read was where the build had put the code.

**The evaluator** (`cargo xtask ab 975d824 .`, ten rounds, on the M1): `evaluate` −2.6 to +0.2% at the
median and −2.2 to +0.5% in the fastest rounds; `source`, which compiles the expression and its
pattern each time, −2.1 to +1.8% and −1.6 to +1.4%, `regex` +0.5 and +1.3%.

**The steps.** `$contains($pad("", 1000000, "c "), /\bstatus\b/)` takes 192 steps, the visits of the
text it goes over, where it took 1,168 (1,046 in 0.39.0). `find` in `regex.rs` counts the bytes from
the start of a search to the end of its match, whatever the engine skips of them.

**The stack** to compile 254 nested groups, x86-64, each group the first or the last of the
alternatives of the one around it (the headroom kept is 1,080 KiB, and 5,208 in a debug build):

| Alternatives | | Release, before | The ports | After | Debug, before | The ports | After |
|---:|---|---:|---:|---:|---:|---:|---:|
| 1 | | 448 KiB | 448 KiB | 448 KiB | 1,476 KiB | 1,476 KiB | 1,476 KiB |
| 4,096 | last | 820 KiB | 492 KiB | 492 KiB | 3,724 KiB | 1,476 KiB | 1,480 KiB |
| 4,096 | first | 756 KiB | 908 KiB | 452 KiB | 3,428 KiB | 4,352 KiB | 1,480 KiB |
| 16,384 | last | 936 KiB | | 560 KiB | 4,264 KiB | | 1,480 KiB |
| 16,384 | first | 880 KiB | | 528 KiB | 4,000 KiB | | 1,480 KiB |

Upstream walks the right arms of a chain without recursing. Past 64 terms the fork's alternatives are
a balanced tree, whose left arms still recursed, with a larger frame than before: the fork walks both.

**Size.** 775.6 KiB gzipped, of the 800 of the budget, 774.7 before.


## #14: the plan's code checked whole, and the release measured

Measured on 2026-12-23 on the M1 against v0.39.0, at `be058dd`, whose library code is that of
`3e58909` (the two commits after it change tests). Thermal pressure nominal at each step; Rust
1.100.1, Node.js 24.23.0, OpenJDK 25.0.5.1, Python 3.14.11 (3.14.10 for 0.39). One new version since
0.39: `jsonatapy` 2.3.4 (2.3.2). jsonata-js 2.3.3 is the control; jsonata2js 0.1.2, `jsonata2py`
0.1.3, jsonata-python 0.7.2 (run once as a control), jsonata-java 0.9.11 and jsonata-jvm-compiler
1.0.7 have not changed. Scripts and logs: M1 `~/workspaces/logs/m040-14.sh`, its steps named in its
header, and `m040-14/`.

**What the checks found**, before any measure:

- **Three counts of steps that depended on what was not the expression.** The step properties, run
  longer, met an evaluation whose count changed with a tracer after an error: what a lazy value read
  before the error was counted on one path alone (`spent_by`, `264d268`). They also met a transform
  under an audit, whose walk over the value it stores counted the items of the input that the input
  had not read yet, a count that followed the order of the reads: it counts no item of the input,
  read or not (`3e58909`; `Value::is_input`).
- **Two tests that asked for a time.** `guardrails_stop_a_regex_being_compiled` asked a compilation
  that steps stop to end in 2 s, which CI's macOS runner on Intel did not (run 51324755123, the only
  job that failed on `e7ddc47`): the bound is now asked of the timeout alone (`0b6e8e3`). The step
  properties compared a run that had ended for its timeout, on a loaded machine (`be058dd`). After
  the measures, the same runner failed two of `jlens-regress`'s, which ask a compilation for a
  second: 1.17 and 1.37 s, where the M1 takes 0.25 and 0.34 in a debug build (0.19 and 3.2 at
  v0.39.0). Their bound now follows the machine (`assert_quick`): on the M1's efficiency cores the old
  tests fail five times and the new ones pass, and on v0.39.0's code the new ones still fail.
- Reading the files of the row found no defect.

**The checks**, on the final code. On the Ryzen: `cargo test --workspace`, `cargo xtask wasm-test`,
`java`, the Python suite, `stack-check`, `gen-docs --check`, `doc-check`, `cargo doc`, fmt and
clippy; `cargo xtask differential --cases 20000` (seed 1798029753222622700; and 1798027102320763200
on `e7ddc47`) with no difference; `regex-differential --cases 20000` (seed 1798027147517631800) with
none, but the four patterns of V8's known bugs. `jlens-schema`'s `results` (two runs of 500,000
cases of each property), `asking_is_loading_again` (100,000) and `a_chain_of_definitions_loads`
(2,500, twice). On the M1: the core's `robustness.rs` (107 tests) and `reads` (11) with
`PROPTEST_CASES=100000`, in 1,175 s; the step properties 5 × 60,000 and 3 × 120,000 cases;
`cargo test --workspace`. The fuzz workflow on `e7ddc47` (run 51326999279) and on `be058dd` (run
51404551824), every target green.

**The sizes.** The module, built with `cargo xtask wasm`: 2,064,695 bytes, 775.8 KiB gzipped (737.9
for 0.39.0, +5.1%; the budget is 800), 569.5 KiB with brotli at quality 11, 657.2 at quality 5;
`jlens.global.js` 1,101.5 KiB gzipped, 781.1 with brotli; `jlens.js` 9.2 KiB gzipped; the npm
package unpacks to 5.0 MB. The WebAssembly guide's tables have these numbers. The JAR of the seven
targets, from CI's artifact of `e7ddc47` (run 51324755123): 13,685,218 bytes against 12,683,117 on
Maven Central (+7.9%). The wheel for macOS on ARM: 1,464,439 bytes against 1,393,133 (+5.1%).

**The comparisons**, 0.39.0 against `be058dd`:

- **Natively**, `cargo xtask ab v0.39.0 HEAD`, 10 rounds, twice in each mode, then twice built
  aligned. Aligned, `evaluate` −7.3 to +1.4%, `document` −10.6 to +1.4%, `source` −5.8 to +1.8%;
  plain, no case more than 3.0% slower (`transform` against a `Document`, +1.2% aligned). Faster in
  each: `index in a variable` (−5.5 to −10.6%, #55), `number formatting` (−5.4 to −7.8%), `max and
  min` (−1.8 to −7.2%), `shipping rule` (−1.9 to −5.2%), `filter + aggregate` (−1.8 to −5.0%).
  `regex over a long text` is 1.1 to 1.6% slower in each. The two cases that index one item, which
  #28 left slower, are level (`index into 10,000 items`, −1.6 to +1.1%) and faster, so nothing is
  left to follow. The 2,000 rules in turn: 3.77 → 2.20 µs, −36.5 to −43.6% (#44); in a row, level.
- **Python**, `python.py ab`, two comparisons of five rounds, on Python 3.14.11: with Python
  values −8.2 to +2.0%, marked faster `path` (0.57 → 0.54 µs), `number formatting`, `recursion` and
  the two indexes; against a `Document` −9.0 to +2.1%, marked faster `names over items`, `filter +
  aggregate`, `number formatting`, `recursion`, `shipping rule`, `index in a variable` and `max and
  min`. The slowest in both, `regex over a long text`, +1.4 to +2.1%, as natively.
- **WebAssembly**, `compare.mjs --pkg --engines jsonata-js`, four processes of each build
  alternated: `evaluate` −3.7 to +2.3%, `evaluateJson` −3.4 to +3.1%, against a `Document` −3.1 to
  +2.8% (`regex over a long text`, +2.3 to +3.1%, the slowest in the three), jsonata-js within
  +3.8%. 0.39.0's module, built again and run beside it, reads up to 3.7% slower than in its own
  table, and jsonata-js up to 3.0%: the day, not the code.
- **Java**, `cargo xtask java-compare ab`, OpenJDK 25.0.5.1:
  - `cases`, five rounds: every case level or faster. Over Java objects `path` 0.875 → 0.701 µs,
    `names over items` −5.1%, `max and min` −6.3%, the indexes −13 and −15%; against a `Document`
    `number formatting` −9.1%, `index in a variable` −9.9%; `regex over a long text` +1.8%.
    `filter + aggregate` over Java objects, which #63 saw in two groups of times: 20 rounds, 54.4
    (53.9 to 55.8) → 52.6 µs (51.9 to 53.2), one group in each.
  - `documents`, five rounds: `items[0].name` −15.6%, `$count` −23% and `$` −33.6% over Java objects.
    One case read slower, `$sum(items.price)` over 100,000 Java objects, +14.3% with a spread of
    16.7%: alone, ten rounds, it is level (19.2 ms in both). It takes 14.4 ms when the part of 1,000
    items ran before it in the JVM and 19.2 when it did not.
  - `threads`: JSON text −2.7 to +6.9%, Java objects +0.4 to +2.5%, more being better.
  - `rules`, 2,000 of them, five rounds. One thread, a `Document`: 1.657 → 1.627 µs in a row, 3.400 →
    1.827 in turn (−46%, #44); built aligned 1.605 → 1.609 and 3.376 → 1.827, so where #45 left
    the code costs one thread nothing. Java objects: 3.17 → 2.96 and 5.10 → 3.54 µs. In turn on 1, 2, 4
    and 8 threads, evaluations a second +83, +101, +114 and +67% (8 threads: 1.44 → 2.39 million);
    over Java objects 8 threads make 4.2 times as many in a row (361,000 → 1.51 million) and 3.7
    times in turn (359,000 → 1.33 million; #48).
  - `functions`, which 0.39.0 cannot run (`Read.union` is new): against the JAR before #47, three
    rounds, a round of 140 tasks on 8 threads whose rules call a Java function 541 → 55 ms, on 40 626 →
    53, on 200 613 → 54; one thread 303 → 272. Against the JAR before #50, nine rounds, a round of tasks
    takes 1.9 to 8.1% more: followed below.
**Six numbers that looked like regressions**, each followed: five are not the code's, and the last
is left without its cause (`m040-14b.sh` to `m040-14m.sh`, logs in `m040-14/bis/`, `rulesone/` and
`fixed/`):

- **`Document::new`** read 46.9 µs in the native table's three copies, where 0.39.0's table has 39.
  Alone, the same program reads 40.5 µs; the program of the same commit built in another directory
  reads 40.8 in its whole run and 40.7 alone; 0.39.0's reads 39.6 and 39.3. Twelve commits of the
  plan, alone, 40.0 to 41.5. So +3%, and the rest is what the cases before it left in that program's
  memory: the page has 41 µs.
- **`audit/full`** reads 3.93 ms where 0.39.0's program reads 3.78 (+4%), built aligned too.
  Bisected to #42's `c40ff00`, which touches the parser of JSON text alone, code an audit does not
  run. In a program of its own (1,000 audits, `/usr/bin/time -l`), 59.56 million instructions an
  audit for 0.39.0, 59.80 before #42 and after it, 58.73 now (−1.4%), and 3.78 to 3.81 ms for
  0.39.0, 3.84 to 3.91 now: placement in criterion's program. `decisions` 454 → 391 µs (−14%) came
  with #30's `c47cda3`.
- **`names over items`** against a `Document` in criterion's program, 1.71 → 1.91 µs, between
  `40ef60d` and `de967a7`; built aligned 1.70 → 1.75, and `cargo xtask ab` −0.8 to +1.0%: placement,
  as `transform`'s 169 → 174 µs, which came with `c40ff00` and `f73e649`.
- **The interrupt on `γράμματα` with `i`** costs 20% (22.4 → 27.0 µs), 1% in 0.39.0's build.
  Bisected to #26's `5e091c0`, whose count is in arms this case does not take. #26's own logs, with
  the dependencies of that day, read the case 29.7 µs with an interrupt and without one, before the
  change and after it. It is one of three times the compiler gives that loop.
- **`functions` since #50**, a rule that filters 141 items, no host function. Natively, 14 commits
  from 0.39.0 to `be058dd`: 2.527 to 2.536 million instructions an evaluation (+0.3%, from #54's
  `2cef939`) and 137 to 145 µs with no trend, 139.8 and 139.6 at the ends. In the JVM
  (`/usr/bin/time -l`, a run of 10,000 evaluations taken from one of 30,000), 1.99 to 2.05 million
  in eight JARs, 2.05 in 0.39.0's and 2.03 in the final one. The time follows the build: 0.39.0 128
  µs, #48 119, #50 119, before #52 124, after it 118, final 125; built aligned 122, #50 127, final
  120, the order reversed. In the harness's own first table, four JVMs each, the same two aligned
  JARs read the other way: the final one 8 to 10% above #50's without the host function, −1 to +4%
  with it.
- **`rules` over Java objects**, one thread: the final JAR's runs spread 16 to 19% in
  `java-compare`, with a median of 2.96 µs in a row against 0.39.0's 3.17, but built aligned 3.40
  against 3.14. The same table alone, 16 JVMs each, eight of them with the `Document`'s part first:
  2.92 to 3.00 µs in all (3.13 to 3.26 for 0.39.0; #48 brought it to 2.9). What sets the slow runs
  off in the harness was not found.

**The tables.** Natively, `bench-table`, three copies within 1.8%, but `Document::new` (above).
Python: three runs of jlens and `jsonatapy`, one of jsonata-python, within 1.8% of its column;
`jsonatapy` 2.3.4 against 2.3.2: `regex` −20%, `regex` converted once −23%, `transform` with Python
values +30% (517 → 671 µs), the others within 9%; `python.py limits` gives 2.3.2's answers.
WebAssembly: above. Java: two JVMs, the faster of each time, jlens up to 5% apart but the times of a
microsecond or less; jsonata-java within 10% of its columns (`path`, `names over items` and the
index into 10,000 items 9% slower, `recursion` from JSON text 9% faster), jsonata-jvm-compiler
within 9% but `transform` (27 → 34 µs) and the index in a variable (6.8 → 35 µs, which 0.38's run
read too); both keep their columns, as their versions have not changed. From JSON text jlens reads 1
to 6% above 0.39.0's table, as the others do; against 0.39.0's JAR on the same day it is level. The
regular expression engine, aligned, three runs of each variant: `alternation of words` 137 → 29.4 µs
and compiling the e-mail pattern 8.6 → 6.6 µs (#65), the others within 4% of 0.39.0's table. The
interrupt costs 5.2% over the 17 cases of that table, where it cost 3.1% (4.4% without the two cases
of a literal with `i`), and 4.7% over the 23.

## #66: the release on x86_64

On the Ryzen, left idle (2026-12-24), v0.39.0 against `82373ec`, whose library code is the one #14
measured on the M1 (`3e58909`; the commits after it change tests and documents). Rust 1.100.1,
Windows 11 and Ubuntu 26.04 under WSL 2, Python 3.14.11. Nothing found asks for a change.

**Natively**, `cargo xtask ab v0.39.0 HEAD` under Windows, 10 rounds, twice in each mode, plain and
built aligned: twelve comparisons. The medians:

| Case | Plain | Aligned | Instructions |
|---|---:|---:|---:|
| 2,000 rules in turn | −25.8 to −33.4% | −24.4 to −30.5% | — |
| index in a variable, the fastest rounds | −6.2 to −12.8% | −4.5 to −10.5% | −5.5 and −7.9% |
| number formatting | −6.1 to −7.6% | −4.5 to −6.5% | −2.7 and −2.9% |
| filter + aggregate, the fastest rounds | −2.7 to −7.2% | −4.4 to −6.9% | −5.1 and −7.7% |
| max and min | −7.1 to +0.4% | −3.0 to −14.8% | −4.4 and −7.4% |
| shipping rule, the fastest rounds | −1.4 to −6.9% | −7.2 to −9.5% | −4.3 and −6.2% |
| `path` against a `Document` | −4.7 and −5.8% | −2.8 and −3.9% | −2.7% |
| recursion | +2.3 to +3.6% | −5.2 to −5.7% | −5.4% |
| regex over a long text | −1.2 to −2.5% | +3.6 to +5.3% | +0.8% |
| distinct items, `evaluate` | +3.7 and +4.0% | +1.1 and +1.2% | −0.9% |
| transform against a `Document` | +1.4 and +1.5% | +3.9 and +4.2% | +1.1% |

A program is now and then slow for whole rounds there, on either side (`path` with `evaluate`, +28.7%
at the median of one comparison, −1.4% in its fastest round, −1.8% in the next one), so three rows
have the fastest rounds. The last column counts an evaluation's instructions with `evaluate` and
against a `Document`, under callgrind in WSL (40 evaluations less 20, a probe of each revision over
`cases.json`): every case runs as many as in 0.39.0 or fewer, within 0.1%, but two.

**The numbers that read slower**, followed one by one, each case alone in its process, 40 rounds:

- **`transform`**: +1.6 to +2.7% in every form, with the system's allocator, built aligned and with
  `mimalloc` on both sides, and 1.1% more instructions: work. It came with #29 (3.08 → 3.12 million):
  the text of the strings and of the keys a result writes counts toward the steps
  (`Value::write_spending`), where strings of 8 MiB went out within 200 steps. Kept: it is what
  makes the limit hold.
- **`regex over a long text`**: 0.6% more instructions came with #55 (2.027 → 2.039 million), which
  counts the bytes each of the 1,560 searches goes over. The sign of the time follows the build.
- **`distinct items`** with `evaluate`: +5 to +6% alone, with fewer instructions and as many
  allocations (1,046): Windows' heap. With `mimalloc` on both sides, +0.3 and +1.0%.
- **`recursion`**: the plain build's placement. Aligned −5.5%, and the plain one with `mimalloc` too.
- **`object constructor`** and **`index into 10,000 items`** (+0.3 to +1.5% alone): as many
  instructions, within `ab`'s noise.

**Python under Linux**, `python.py ab`, five rounds, twice plain and twice aligned: no number is marked
slower. Marked faster: `object constructor` (−3.9 to −7.7%), `shipping rule` (to −8.0%), `filter +
aggregate`, `max and min` (to −12.9%, aligned, against a `Document`), `index in a variable`, `number
formatting`, `group-by`, `strings`, `path`, `tuples`, `names over items` with Python values and,
aligned, `regex over a long text` (−6 to −7.5%). `names over items` against a `Document` reads +5.2 and +6.4% plain, +1.4 and +1.9% aligned,
with 1.5% fewer instructions, and level natively: placement, as #13 explains it for this wheel.

**An evaluation's fixed cost**, which #13 cut, read again with a probe of `evaluate_document` on
`orders-200.json` (a counting allocator, the median of 15 samples of 200,000 evaluations, six
processes of each revision alternated under Windows; the instructions under Linux):

| Revision | `1` | Instructions | `customer.name` | Instructions |
|---|---:|---:|---:|---:|
| 0.37.0 | 139 ns | 1,008 | 229 ns | 1,498 |
| 0.38.0 | 156 ns | 1,092 | 250 ns | 1,603 |
| 0.39.0 | 164 ns | 1,141 | 251 ns | 1,652 |
| `93eb68a`, after #13 | 155 ns | 1,093 | 251 ns | 1,604 |
| `82373ec` | 162 ns | 1,115 | 257 ns | 1,588 |

The probe is not #13's, so its counts are 66 or more higher; what #13 cut is the same (48). Since
#13, `1` took 22 instructions back and `customer.name` lost 16 more; the times of one revision spread
by 10%, so between 0.39.0 and now they say level. The allocations are the same in all: one and two.

## #15: the release's compiler, Rust 1.101.0

Rust 1.101.0 came out on the release's day (2026-12-24), after #14 and #66 had measured with
1.100.1; CI and the `Release` workflow build with the newest stable. On the M1, idle,
`cargo xtask ab 9f5d8f2 01375d5`, ten rounds, A built with 1.100.1 and B with 1.101.0 (each program
names its compiler: `strings -a <program> | grep rustc/`); the library's code is the same in both.

- Against a `Document`: from −1.1% (`max and min`) to +1.1% (`index in a variable`, −0.3% in the
  fastest rounds).
- With `evaluate`: from −3.1% (`index in a variable`) to +0.5% (`number formatting`); the fastest
  rounds from −1.9 to +1.4%.

So the tables of 1.100.1 stand. The module is smaller: 2,055,384 bytes, 771 KiB gzipped (775.8 with
1.100.1) and 567 with brotli; `jlens.global.js` 1,106 KiB gzipped (1,101.5) and 780 with brotli.

## #70: the stack and the memory a regular expression takes

**V8's stack** (Node 24.24, the package built without either guard; the least free stack on which
`$contains(v, /…/)` works, found by calling it with thousands of arguments on the stack; KiB, by levels
nested, in the optimizing compiler, whose frames are the larger):

| Pattern | 32 | 64 | 128 | 253 |
|---|---:|---:|---:|---:|
| `/a/`, or any number of groups, classes and lookarounds side by side | 41 | 41 | 41 | 41 |
| groups, loops or modifiers | 41 | 41 | 59 | 115 |
| groups with loops, `(b?…c?)+` | 41 | 41 | 70 | 137 |
| lookarounds | 41 | 41 | 73 | 143 |
| classes within classes, `v` | | | | 72 |
| groups of 8 alternatives | 46 | 69 | 115 | 205 |
| groups of 200 | 83 | 129 | 221 | 401 |
| groups of 200, with loops | 95 | 152 | 267 | 492 |
| groups of 4,096, with loops | | | | 713 |
| a match alone, of lookaheads | | | 59 | 117 |

So up to 0.56 KiB for each level and 0.16 for each alternation above the deepest term, some
log2(alternatives) at each level. Of the stack in linear memory, 253 levels take 158 KiB (groups) and 170
(lookarounds) to compile, and 14 to match. The guard asks V8 for 16 KiB, 0.75 for each level and 0.19 for
each alternation, and the 48 of margin that every question has.

**How deep in calls.** The deepest `$f(n)` in which a pattern compiles and matches is 163, the depth the
evaluator has there without one, in 0.39.0 and now, in both compilers, for: 2,000 groups side by side; 250
nested groups, loops, lookarounds or classes; 250 groups of 3 or 8 alternatives; 50 and 120 groups of
200. For 250 groups of 200 alternatives, 163 in 0.39.0 and 140 now: the guard asks 626 KiB where the
pattern takes 401. Before #70, 100 groups side by side failed outside any call.

**The native stack** (x86-64, KiB, with the features jlens builds the engine with), of the 1,076 that
the guard asks to compile 253 levels in a release build and the 5,188 in a debug one:

| Pattern, 253 levels | Release | Debug |
|---|---:|---:|
| groups, loops or modifiers | 462 | 1,467 to 1,619 |
| lookarounds | 521 | 1,597 |
| classes, `v` | 279 | 1,761 |
| groups of 4,096 alternatives, without and with loops | 488, 559 | |
| a match of 201 lookaheads | 95 | 6,829 |

**The memory of a pattern** (the Ryzen, a counting allocator, one compilation each, MB):

| Pattern | Size | Peak before | After | Time before | After |
|---|---:|---:|---:|---:|---:|
| `(?:(?:(?:.........){5}){5}){5}`, repeated | 655 KB | 2,152 | 39 | 3,466 ms | 142 ms |
| the same | 120 KB | 448 | 11 | | |
| `[\p{C}\P{C}]`, repeated, `u` or `v` | 1 MB | 998 | 14 | | |
| 65,535 groups within 253 loops | 132 KB | 409 | 16 | | |

Patterns written by hand hold 60 to 125 bytes for each of theirs, before and after. The budget of
nodes that unrolling copies is 2^16: 2^18 held 54 MB for the first row, and 2^12 made a list of 20,000
codes, each with two counted loops, some 20% slower to search. Ten usual patterns with `{n}` search as
fast.

**The groups of a match** (`jlens eval` on the Ryzen, the whole process):

| `$count($match(…))` | Limit | Before | After |
|---|---|---:|---:|
| 1,000 matches of 65,500 groups | 5,000 steps | 1.9 s, 2,594 MB | `U1006`, 0.15 s, 129 MB |
| the same | 50 ms | `D1012`, 0.50 s, 661 MB | `D1012`, 0.07 s, 71 MB |
| 250 groups one within another over 2 MB | 10,000 steps | 0.18 s, 515 MB | `U1006`, 0.02 s, 12 MB |
| the same | 50 ms | 0.18 s, 515 MB | `D1012`, 0.07 s, 172 MB |

**On the M1**, the engine alone (`cargo bench -p jlens-regress --bench engine`, aligned, the median of five
rounds alternated, each on a copy of its program): with an interrupt, searches −2.3 to +2.0% but for
`lookbehind`, +5.1%; with none, −0.3 to +3.1% and +4.1% (+2.5% in the fastest rounds). `lookbehind`
runs 0.8% more instructions with no interrupt, in as many cycles, and 3.8% more with one: nothing was
added on its path, and it is how the compiler shares registers in the matcher's one large function. With
the clearing of groups in a function of its own that goes away, and loops around groups, more common,
take 3 to 9% more. Two rows are new in `engine.json`, `loop around a group` (+1.6 and +1.4%) and
`loop around groups in turn` (+3.1 and −1.0%). Compiling seventeen patterns, −0.3 to +2.2% but for `/abc/`
(+5.8%, +0.4% in the fastest rounds) and an e-mail's (+3.7%, 0.2 µs).

**The evaluator** (`cargo xtask ab`, eight rounds): `evaluate` −1.6 to +1.4% at the median. `document` and
`source` read +0.3 to +2.4% in every case, those with no pattern too, whichever side goes first, and
level in the fastest rounds (`regex` +1.6 to +2.0%): the program's file. Counted instead (a fixed number of
evaluations, `/usr/bin/time -l`), `regex` runs 0.1% fewer instructions in 0.9% fewer cycles, and
`$replace(text, /(\w)(\w*)/, 'x')` 1.4% more of both: its two groups are counted at each match.
`$match` with the same pattern runs 1.8% more instructions, and with no group in it 0.3% fewer.

**On Windows** (`cargo xtask growth`, twelve runs of each side at 1,000 and 4,000 items): its 266 rows
are level at the median (+0.2%), and no regular expression grows faster than its input. The slowest
rows, on paths the change does not reach, read 11 to 15% slower (`$not` of an array, a long comment
compiled) and 1 to 8% with functions and loops aligned. They run as many instructions as before, within
0.01% (callgrind); compiling a long pattern runs 0.2% more, and `$match` with no group 0.3% fewer.

One full run read `$each` against a `Document` 15 times slower at every size, and `$filter` by index and
`$map` with the array 12 and 9 times; none of 64 later runs of either side did. The seven cases tried
make the same allocations before and after, and it is Windows' heap: a program with no jlens in it that
holds blocks of one size, and allocates and frees one more, takes 2.3 to 3.3 µs for the pair, and not
0.04, at one number of blocks held in every few hundred to two thousand. The command line, the C API and
the Python package allocate with mimalloc. A row of `growth` that jumps so at every size is to be run
again before it is followed.

**Size.** 773 KiB gzipped, of the 800 of the budget, as before.

## #71: the text of `$eval` within the limits

**What the tree of a text takes** (`$eval` of 4 MB of text by the command line on the Ryzen, the whole
process; the text is a function that nothing calls, so that all of it is the parse's). Before, neither
6,000 steps nor a timeout of 100 ms stopped it:

| The text repeats | Before | After, no limit | 6,000 steps | 100 ms |
|---|---:|---:|---:|---:|
| `1,` in an array | 616 ms, 710 MiB | 531, 581 | 82, 117 | 133, 205 |
| `a,` | 818, 714 | 711, 638 | 84, 117 | 131, 205 |
| `'a',` | 335, 369 | 306, 305 | 81, 117 | 129, 117 |
| `a.b,` | 861, 510 | 814, 434 | 64, 54 | 136, 134 |
| `{'k':1},` | 556, 624 | 489, 488 | 90, 105 | 148, 180 |
| `λ(){1},` | 434, 258 | 420, 243 | 94, 59 | 141, 81 |
| `{1}` in a template | 537, 631 | 473, 490 | 97, 133 | 129, 133 |
| `$a,` in a function's parameters | 363, 541 | 316, 433 | 92, 117 | 131, 205 |
| `n` in a signature | 459, 909 | 444, 905 | 49, 76 | 183, 469 |
| the letters of one string | 42, 72 | 23, 41 | 27, 41 | 24, 41 |
| the letters of a comment | 59, 77 | 48, 62 | 48, 62 | 46, 62 |

A step of the parse holds some 9 KiB of tree, and 14 of a signature's parameters, where a step of
copying strings or items holds 16 or more, and takes 5 to 12 µs. Dropping what the parse had made
takes the 30 to 80 ms past the timeout.

20 MB of numbers under a timeout of one second: 3.4 s and 4,417 MiB before, 1.1 s and 1,468 now. Within
25,000 steps: 3.5 s and 4,417 before, 0.3 s and 408 now.

**The errors.** One raised inside calls of `$eval`, each quoting the one within, with no limit set, as
the command line prints it: 66 KB at 15 levels, before and now; at 24 levels, 33.6 MB before, with
210 MiB held. It is 66 KB now at 16 levels and at 40, and 1 KB within a `max_result_size` of 1,000 bytes.

**What was quadratic** (`cargo xtask growth`, the exponent from 16,000 to 64,000, and the time at the
last): a function of many parameters whose body reads as many variables, 2.45 and 13.5 s before, 1.03 and
0.10 s now; the modifiers of one parameter, 2.18 and 89 ms, 1.00 and 2.5 ms.

**Compiling, on the M1**: a program that links the core of each side and compiles each text for 21
samples of 4 ms, the median; the median of seven rounds alternated, each on a copy of its program. The
instructions are the difference of two fixed numbers of compilations (`/usr/bin/time -l`).

| Compiled | Before | After | Time | Instructions |
|---|---:|---:|---:|---:|
| `customer.name` | 498 ns | 468 ns | −5.9% | −5.8% |
| the benchmark's other expressions | 0.77 to 3.2 µs | 0.74 to 3.1 µs | −2.7 to −9.5% | |
| the shipping rule | 18.6 µs | 18.1 µs | −2.2% | |
| a rule of 0.9 KB | 25.2 µs | 23.8 µs | −5.6% | −4.8% |
| 1,000 numbers | 95 µs | 91 µs | −4.3% | −3.8% |
| 1,000 names | 177 µs | 161 µs | −9.0% | −5.6% |
| 1,000 strings | 169 µs | 144 µs | −14.8% | −6.6% |
| 1,000 strings that are not ASCII | 139 µs | 131 µs | −5.9% | +1.2% |
| 300 objects | 345 µs | 320 µs | −7.2% | −2.9% |
| 300 functions | 255 µs | 238 µs | −6.4% | −1.2% |
| 300 functions with a signature | 306 µs | 298 µs | −2.6% | +2.3% |
| 300 blocks | 365 µs | 341 µs | −6.7% | −3.8% |
| 300 templates | 297 µs | 288 µs | −3.0% | 0.0% |
| a sum of 500 terms | 161 µs | 150 µs | −7.2% | −4.5% |
| 200 parentheses nested | 44.4 µs | 42.8 µs | −3.6% | −3.9% |
| a string of 26 KB | 85 µs | 52 µs | −38.6% | −23.2% |
| a comment of 26 KB | 40 µs | 9 µs | −76.5% | −75.8% |
| `$eval` of a short text, 1,000 times | 818 µs | 717 µs | −12.4% | −7.8% |
| `$eval` of a rule, 100 times | 418 µs | 384 µs | −8.1% | −6.0% |
| `$eval` of 2,000 numbers | 360 µs | 338 µs | −6.1% | −5.1% |

The count costs an addition and a comparison for each token and each node. The parser's node, 96 bytes
where it took 128, as a function's signature is boxed, and the table of a UTF-16 position for each
byte, which an ASCII text no longer makes, give back more than that.

**The same trees.** A program that links both cores compared, over the expressions of the suite, the
book and the fuzz corpora and texts made of pieces of them, 1,860,915 in all, the whole tree (its
`Debug`, positions, frames and parameters included), the errors and the warnings of a parse and of one
that recovers, and what `$eval` gives of each: none differs.

**The evaluator** (`cargo xtask ab` on the M1, eight rounds): the medians read −0.4 to +3.5% in
`evaluate`, −0.6 to +4.9% against a `Document` and −0.5 to +2.1% from the source, the fastest rounds
−1.4 to +1.9%, −0.5 to +3.5% and −1.1 to +1.1%, and no case runs what the change touches. Seven of them
counted, a fixed number of evaluations in each of the first two modes, run −0.1 to +0.2% of
instructions in −0.3 to +2.8% of cycles (`recursion` the most). With functions and loops aligned, 0.0 to
+0.3% in −0.6 to +0.8%: it is where the code was placed, not what it does.

**Size.** 777 KiB gzipped, of the 800 of the budget; 773 before.

## #72: a schema whose branches list many fields

**What a load took** (on the Ryzen, one load by a program that counts what it allocates: its time, and
the most it held). An object has ten fields of its own, strings, unless the row says otherwise, and the
objects are branches of one `anyOf`:

| The schema | KB | Before | After |
|---|---:|---:|---:|
| 400 objects, any other field | 128 | 1,571 ms, 1,097 MB | 24 ms, 15 MB, read whole now |
| 400 objects, the other fields strings | 133 | 1,594, 1,097 | 73, 17 |
| 400 objects, the other fields described | 135 | 1,690, 1,097 | 77, 17 |
| 400 objects with a pattern that matches every name | 140 | 1,570, 1,097 | 178, 16 |
| 800 closed objects | 236 | 1,632, 31 | 33, 30 |
| 400 closed objects with one pattern, the same | 141 | 620, 16 | 15, 16 |
| 800 closed objects with a pattern each | 285 | 2,608, 32 | 235, 32, simplified now |
| 160 objects of one field, with a pattern each that runs out of steps | 26 | 1,116, 23 | 85, 1, simplified now |
| 800 open objects beside one of 800 fields | 35 | 534, 436 | 4, 3, read whole now |
| 1,600 open objects beside one of 1,600 patterns | 111 | 1,959, 3 | 113, 3 |
| 800 required fields over 800 patterns | 29 | 1,944, 1 | 52, 2 |
| 3,200 arrays beside a tuple of 3,200 positions | 97 | 3,408, 11 | 89, 7 |
| 3,200 `items` of `allOf` beside such a tuple | 144 | 1,738, 5 | 105, 5 |
| 3,200 objects of strings in `allOf` beside one of 3,200 patterns | 271 | 1,975, 3 | 127, 3 |
| 1,600 conditions on the items of a tuple | 93 | 757, 11 | 80, 11 |
| 1,600 conditions (`dependentSchemas`) with a pattern each | 156 | 757, 6 | 132, 6 |

At twice the size, such a load took three to six times as long before, and takes twice as long now, up
to documents of 4 MB.

**What the budget counts.** On the Ryzen, copying a value takes 550 to 1,165 ns, testing a name against a
pattern 73 to 85 (260 to 270 for one that is a class repeated), 1,024 steps of a match 6.2 to 7.9 µs,
and compiling a pattern 2.4 µs for 4 characters and 6.4 for 24. So a value counts as 128 steps, a test as
16 and the steps of its match, a pattern as 256 and 32 for each byte. The steps of a match come from the
matcher (`Regex::find_from_counted`), as most end before the first question of an interrupt; the
evaluator's searches do not go through it.

**What a union takes longer over.** It tests each pattern once on every name that the branches list,
where the load before stopped at the pattern that settles a name. On the Ryzen, 40 fields beside a branch
of 40 patterns that run out of steps take 41 ms (1.5 before), and 800 beside 800 patterns whose first two
match every name 52 (3.9 before). The budget ends it, at some 80 ms for a small schema, which is then
listed under `simplified`. The fields that one object requires still stop at that pattern. Of the 29 real
schemas below, three test names at all in a load: OpenAPI 3.0, 121 tests (131 before), and those of AWS
CloudFormation and SAM, none (92 and 406 before).

**On the M1**, the median of nine rounds alternated, each on a copy of its program (three for those of
10 ms and more):

| Schema | Before | After | Time |
|---|---:|---:|---:|
| 400 open objects, 142 KB | 565 ms, 1,046 MB | 6.6 ms, 15 MB | −98.8% |
| 400 objects, the other fields strings, 147 KB | 564 ms, 1,046 MB | 30.9 ms, 16 MB | −94.5% |
| 400 closed objects, 130 KB | 119 ms | 5.0 ms | −95.8% |
| 400 closed objects with one pattern, 156 KB | 203 ms | 5.5 ms | −97.3% |
| 400 closed objects with a pattern each, 157 KB | 204 ms | 40.8 ms | −80.0% |
| 400 required fields over 400 patterns, 15 KB | 153 ms | 5.1 ms | −96.7% |
| 1,600 arrays beside a tuple of 1,600, 106 KB | 268 ms | 29.1 ms | −89.2% |
| Azure Pipelines, 1.6 MB | 1,621 ms | 328 ms | −79.8% |
| AWS SAM, 18 MB | 1,313 ms, 155 MB | 242 ms, 161 MB | −81.6% |
| AWS CloudFormation, 7.4 MB | 562 ms | 131 ms | −76.6% |
| the session events of GitHub Copilot's SDK, 1.3 MB | 22.6 ms | 12.6 ms | −44.2% |
| Renovate, 2.4 MB | 398 ms | 393 ms | −1.2% |
| Vega-Lite, 1.8 MB | 34.1 ms | 33.5 ms | −2.0% |
| four open objects of eight fields | 69.5 µs | 50.7 µs | −27.1% |
| four with a pattern | 53.3 µs | 42.4 µs | −20.4% |
| four closed | 44.8 µs | 38.3 µs | −14.6% |
| one required field over a pattern | 2.1 µs | 2.2 µs | +1.3% |

Eighteen more, of 0.6 KB to 1.1 MB (the repository's, two metaschemas, those of `package.json`, GitHub's
workflows and actions, Compose, Cargo, TypeScript, ESLint, GitLab, OpenAPI 3.0 and Kubernetes among them),
take from 1.9% less time to 1.0% more; the nine of them counted run −2.5 to +0.8% of instructions.

**The same answers.** A program that links both loads compared them, the whole schema (its `Debug`) and the
report, over 433,354 random schemas and 29 real ones, those of the table among them: none differs. With a
budget of a few copies, a schema that the new load does not simplify is the one that the old gives with no
budget. Past such a budget, over 22 expressions for each schema, it gives 557 warnings that the whole
schema does not, where the old load gave 623, and 97,698 of the 108,194 that the whole schema gives,
98,775 before. Reduced, nearly all of the 557 come from schemas whose parts contradict each other (a
position that is an object, under `items` that are arrays), which the whole load reads as either; the
others, from a tuple's position left without the `items` or the condition that opens it, as before.

**What real schemas take of the budget**, for #75 (on the Ryzen, 27 of the 29). The copies: 672 at most,
Vega-Lite's, and 0.1 for each value of the documents at most, OpenAPI 3.0's. What `$ref`s read again, for
each value of the documents: 298 in Vega-Lite's, which is past the budget, so that 109 definitions are kept
and it loads in 60 ms; 6.8 in ESLint's (53 KB, within the least budget); 3.2 in Renovate's, 2.7 in Cargo's,
1.9 in GitLab's, 1.3 in Azure Pipelines', 1.1 in CloudFormation's; less than 1 in the others but
Dependabot's (1.6). With another budget:

| Values for each of the documents' | Renovate | Azure Pipelines | Vega-Lite | CloudFormation | SAM |
|---|---:|---:|---:|---:|---:|
| 16, as now | 688 ms, 266 MB | 705, 55 | 60, 11 | 269, 118 | 477, 162 |
| 16, up to 500,000 | 463 ms, 180 MB | 707, 55 | 60, 11 | 265, 118 | 475, 162 |
| 4 | 248 ms, 93 MB | 202, 20 | 36, 8 | 267, 118 | 476, 162 |
| 1 | 71 ms, 22 MB | 25, 8 | 26, 6 | 126, 43 | 478, 162 |

None is simplified in any. The language service was asked, at up to 1,187 paths of each of eight schemas, for
completions, a hover and the warnings of four expressions. Up to 500,000 values, all are the same (Renovate's,
SAM's and CloudFormation's asked, the others have the budget they had). With 4 and with 1, types and
completions come in another order in places, as those of a kept definition come after the shape's own;
with 1, Renovate's hovers lose the title of the whole schema; and with 4, `steps.task` of Azure Pipelines'
is no longer a string but unknown.

**An older test met the edge of the stack.** `shapes_that_repeat_their_parts_within_the_budget` went from
0.2 to 1.9 s on Windows for one of its six loads, in a debug build, with as much work as before: the
recursion ended right past the stack's guard, so that each of its last 46,883 calls opened a segment of
the stack and closed it (18 before). In a release build the same load takes 58 ms, not 33, on a thread
whose stack is within some 50 KB of one size. Its limit is 8 s now, as that of the new tests. An
evaluation meets the same edge, before and after this change: one that calls a function 20,000 times at
the bottom of a recursion takes 3.2 ms on the Ryzen under Windows and 1.4 on the M1, but 700 and 140 at
one depth of the 700 tried (297 with a stack of 1 MB there, 370 here): 35 µs a segment under Windows,
7 under macOS. It is among the roadmap's candidates.

## #73: what idle threads hold, and the slots of the WebAssembly module's table

**The variants.** A thread's cache may point weakly to the object itself (`naive`), or to a share of
the thread's own, a count of owners that no other thread writes, for what freeing leaves whole (`share`)
or for the buffers too (`all`, the final code). A probe over the C API's exports, in Rust, evaluates
`customer.name` against a document into the scratch buffer (`same`), with bindings and options too
(`full`), against its JSON text in the scratch buffer (`json`), and 2,000 rules in turn, each thread from
a rule of its own, without (`turn`) and with bindings and options (`turnfull`). On the M1 (idle,
`caffeinate -i`), nanoseconds an evaluation, all threads together, the median of five rounds of fresh
copies of each program, in turn:

| | Threads | Before | `naive` | `share` | `all` |
|---|---:|---:|---:|---:|---:|
| `same` | 1 | 178.8 | 178.6 | 175.5 | 176.2 |
| | 8 | 35.3 | **224.4** | 34.5 | 35.4 |
| `full` | 1 | 186.8 | 185.4 | 182.9 | 183.1 |
| | 8 | 36.6 | **254.0** | 36.3 | 36.7 |
| `json` | 1 | 580.0 | 587.5 | 581.7 | 576.7 |
| | 8 | 111.1 | **221.1** | 112.3 | 113.8 |
| `turn` | 1 | 229.4 | 229.5 | 224.6 | 226.7 |
| | 8 | 45.9 | 48.4 | 44.9 | 45.6 |
| `turnfull` | 1 | 231.0 | 233.2 | 227.8 | 229.8 |
| | 8 | 46.4 | **246.8** | 46.6 | 46.7 |

Nine rounds more of `same`, `json` and `turn` put `all` within −1.8% and 0.0% of the code before. The weak
pointer to the object brings back what 0.26 #10 took away: every thread writes one count, twice an
evaluation. Only `turn` hides it, where the threads are at different rules.

**Instructions an evaluation.** On the M1 (`/usr/bin/time -l`) `same` 2,675 → 2,689, `full` 2,824 →
2,850, `json` 8,796 → 8,819. On x86_64 (callgrind in WSL) 2,618 → 2,636, 2,720 → 2,750 and 8,729 →
8,773, two of them atomic for each object found. The two forms in turn count up to 30% more in one
process than in the next, in every build, so they say nothing here.

**On the Ryzen** (Windows 11, in use; 25 rounds, one thread): `same` 319 → 331 ns (+3.8%), `full`
330 → 342 (+3.5%), `json` 973 → 982 (+1.0%). Zen 2 takes some 5 ns for each atomic instruction, which
the M1 does not show. On 8 threads the rounds spread more than the difference (the fastest of seven:
56.1 → 56.2, 56.3 → 57.5 and 168 → 170 ns).

**Through the Java package**, on the M1 (`cargo xtask java-compare ab`, five rounds, `rules --engines
jlens`): what #45 gained stays.

| 2,000 rules against a `Document` | Before | After | |
|---|---:|---:|---:|
| In a row, µs | 1.597 | 1.559 | −2.4% |
| In turn, µs | 1.792 | 1.772 | −1.1% |
| In a row, 1 thread, evaluations a second | 607,029 | 612,196 | +0.9% |
| In a row, 2 threads | 1,168,528 | 1,180,862 | +1.1% |
| In a row, 4 threads | 2,211,432 | 2,254,144 | +1.9% |
| In a row, 8 threads | 2,850,709 | 2,839,831 | −0.4% |
| In turn, 1 thread | 535,467 | 540,736 | +1.0% |
| In turn, 2 threads | 1,030,697 | 1,033,842 | +0.3% |
| In turn, 4 threads | 1,869,509 | 1,881,426 | +0.6% |
| In turn, 8 threads | 2,459,245 | 2,461,119 | +0.1% |

The other cases (`cases --engines jlens`, three rounds): 36 rows, none marked, from −2.2% (`index into
10,000 items` against a document, 0.353 → 0.345 µs, with a spread of 8.0%) to +1.7% (`index in a variable`,
0.411 → 0.418, 9.0%); `path` against a document 0.207 → 0.208 µs. The JAR measured reserved the room of the
shares by doubling it, where the final code reserves it exactly, which only the first look at an object does.

**The memory.** Six threads in turn, each idle once it has evaluated with a hundred `Bindings` of 20,000
texts, which the application then closes and makes again for the next (Java on Windows, MB after each):

| | 1 | 2 | 3 | 4 | 5 | 6 |
|---|---:|---:|---:|---:|---:|---:|
| `NativeMemory`, before | 225 | 450 | 643 | 868 | 1,061 | 1,286 |
| `NativeMemory`, after | 191 | 224 | 256 | 288 | 321 | 352 |
| The process, 0.39.0 | 842 | 887 | 876 | 896 | 924 | 927 |
| The process, before | 855 | 1,081 | 1,275 | 1,501 | 1,695 | 1,920 |
| The process, after | 852 | 885 | 918 | 950 | 984 | 1,015 |

The code before gave 354 MB, and the process 1,018, when each thread made one more call after the
closing, so an idle thread holds nothing of jlens's now. What still grows by 32 MB a thread is
the segment that mimalloc 2 keeps for each (#39), where 0.39.0 had mimalloc 3 on Windows.
`tests/idle_memory.rs` goes from 101 to 139 MiB over its eight threads, where it went to 363; on Linux
and macOS it stays at 384, where it went to 640.

**What a thread keeps** of each live object it found, by the allocator's count over 200,000 to 400,000
expressions and 4 or 8 threads: 65 to 73 bytes, where it was 57 to 71.

**The slots of the WebAssembly module's table**, counted before and after a call. Of 107 forms of call that
succeed, `new LanguageService()` kept three, four forms of its options one each, and `schemaReport` one in
each of two forms: none now. Of 242 calls given something wrong, or nothing, 97 kept one or more, where 17
do in 0.39.0: the same 17 now. The case of the JavaScript suite counts them over 122 forms, and first for
a function that the module holds, so that a count that sees nothing fails. The `.wasm` stays at 782 KiB
gzipped.

Logs and scripts of the M1: `~/workspaces/logs/040-73`.

## #74: the analysis of what an expression reads

The analysis runs once for each expression: at `compile` in the C API and in Java, at the first
`evaluateJson` or `evaluate_json` in WebAssembly and Python. A program that links the core before
(`0a241209`) and after times `Expression::reads` in turns, the shortest of the rounds; microseconds on
the M1:

| | Before | After | |
|---|---:|---:|---:|
| The suite's 1,978 expressions | 1,500.7 | 1,507.6 | +0.5% |
| 178 of them with `@`, `#` or `%` | 209.9 | 210.5 | +0.3% |
| `Account.Order@$o.Product{...}` | 4.3 | 4.4 | +1.9% |
| 20 groups, one inside another, that read each other's labels | 86.4 | 97.8 | +13.2% |
| 160 of them | 1,502.5 | 1,752.7 | +16.6% |
| 160 of them whose keys are fields of the item | 1,908.2 | 1,896.4 | −0.6% |
| 80 functions in groups | 1,750.2 | 1,212.7 | −30.7% |

Three more runs read the suite at −0.1 to +0.3%.

**The square of the depth.** For each scope around it, a read looked at every function being defined
around it, and a definition copied that list. The first form of the fix put the groups in the same list, and
160 of them took 4.5 times as long. The scopes and the list are now followed outwards together. Under 240
levels, on the M1, in milliseconds:

| | Text | Before | After |
|---|---:|---:|---:|
| 20,000 reads of a variable under functions | 101 KB | 1,449.5 | 19.5 |
| 20,000 functions under functions | 297 KB | 10.9 | 3.4 |
| 20,000 reads under groups | 101 KB | 52.5 | 58.1 |
| 20,000 functions under groups | 296 KB | 4.1 | 4.1 |

**The wrong answers.** The same program evaluates random expressions whole and cut by their reads. Of
919,000 of them, 385,000 around paths of tuples, 1,168 differed before and none does. The review's draft, which
analyses twice, left four wrong in 1.2 million around paths of tuples, gets two forms written by hand wrong (a
filter on a path's first step, a function in nested groups) and reads the whole input 3 to 5% more often.

The program, on the M1: `~/workspaces/logs/040-74`.

## #75: what a schema's load may read again

**Where a ceiling changes a real schema.** The budget of a load is 16 values for each of its documents'
and at least 100,000; it is now at most half a million over theirs. What the largest schemas read over
their own values, and what a lower ceiling changes, asked at up to 1,187 paths for completions, a hover
and the warnings of four expressions:

| Schema | Its values | Read over them | Under a lower ceiling |
|---|---:|---:|---|
| Vega-Lite, 1.8 MB | 25,145 | 30,828, with 109 definitions kept (7.5 million whole) | at 365,000, 34 completions in another order and 31 hovers; at 275,000, 57, 51 and 3 warnings |
| Azure Pipelines, 1.6 MB | 25,230 | 313,809 | at 305,000, 1 completion, 12 hovers and 13 warnings; at 275,000, 2, 24 and 26 |
| Renovate, 2.4 MB | 47,988 | all it is given, as it leads back to itself | nothing, down to 152,000 |
| AWS CloudFormation, 7.4 MB | 152,300 | 16,599 | nothing |

AWS SAM's (18 MB), FHIR's (3.3 MB), Kubernetes' and the session events of GitHub Copilot's SDK read fewer
values than they have, and 20 others have the least budget. The OpenAPI descriptions of GitHub, Stripe and
Kubernetes (4 to 14 MB), read from each of their components in a sample, take 36,143 values at most. So the
ceiling leaves Vega-Lite's a third more than it needs. The copies that shapes make of their own parts have
the same ceiling in a pool of their own; the most a real schema takes there is 1,176 (AsyncAPI's).

**What weighed nothing.** The peak of `jlens check --schema` on Windows, of memory committed, and its time,
0.39.0's and now:

| The schema | KB | Before | After |
|---|---:|---:|---:|
| 16 `$ref`s to an object of 30,000 fields | 341 | 1,113 MB, 0.60 s | 586 MB, 0.36 s |
| 30,000 `$ref`s, with `required` beside, to one of 100 fields that leads back to itself | 1,397 | 2,540 MB, 2.65 s | 812 MB, 0.94 s |
| 1,000 to an object that requires 1,000 fields and lists none | 34 | 2,210 MB, 4.15 s | 19 MB, 0.03 s |
| 1,000 to one of 1,000 fields whose schema is `true` | 38 | 2,208 MB, 0.79 s | 21 MB, 0.03 s |
| 1,000 to one of 1,000 patterns whose schema is `true` | 38 | 1,290 MB, 0.57 s | 22 MB, 0.02 s |
| 4,000 to one that requires its one field 8,000 times | 143 | 55 MB, 0.59 s | 33 MB, 0.03 s |
| 1,000 to one with a keyword of the application's of 100 KB | 124 | 237 MB, 0.12 s | 25 MB, 0.03 s |

The command holds the schema twice, its own and the language service's. The first two spend the budget
as they may: their shapes are what half a million values make.

**What a value holds.** A `Shape` is 528 bytes and a field 576 in its map. A map of fields took room for as
many as its table of hashes has places, three for one field, and kept it: a clone does the same. The room is
exact now, but where a few fields join more of them: made exact at each level of a chain of `$ref`s with a
field beside each, it moved them all at each, 40% slower. The same schemas on both sides, that read again
half a million values, on the Ryzen by the count of what the load allocates:

| What the `$ref`s lead to | Before | After | Bytes a value |
|---|---:|---:|---:|
| 1 field | 697 ms, 408 MB | 578, 195 | 893 → 427 |
| 15 fields | 364, 456 | 298, 256 | 1,006 → 565 |
| 100 fields | 292, 297 | 245, 265 | 650 → 580 |
| 15,000 fields | 443, 507 | 195, 267 | 1,121 → 589 |
| 1,000 fields required, not listed | 2,037, 478 | 189, 271 | not counted → 590 |
| a chain of 60 fields, one inside another | 623, 793 | 542, 284 | 1,750 → 627 |
| a chain of 60 patterns | 367, 623 | 275, 252 | 2,706 → 557 |
| a chain of 30, each with `then` | 880, 523 | 829, 267 | 1,155 → 590 |
| a chain of 30 `anyOf` of 8 objects | 772, 220 | 663, 128 | 516 → 300 |
| a chain of 60 fields, with a keyword beside the `$ref` | 986, 1,033 | 813, 342 | 1,718 → 607 |
| closed tuples, 30 one inside another | 282, 268 | 260, 268 | 438 → 521 |
| such tuples of a chain of fields, 10 MB: both pools | 2,263, 1,906 | 1,870, 842 | 2,031 → 898 |

(The bytes of the closed tuples grow as the budget they are divided by went down.)

**Long lists of required names** were walked in order for each name. On the Ryzen, twice the names took five
times as long, and take twice now: 40,000 names in each of two branches of `anyOf` (681 KB) 10,116 ms → 22, in
the schema and in a branch of `allOf` 10,313 → 17, over `additionalProperties` (340 KB) 2,444 → 21, and 60,000
of `properties` (2 MB) 4,935 → 80. Those of `enum`, `const` and `examples` are walked so still: two `enum`s of
32,000 values in `allOf`, 540 KB, take 5.4 s.

**On the M1**, the least of 27 rounds, alternated in three passes:

| Schema | Before | After | Time | Memory once loaded |
|---|---:|---:|---:|---:|
| Renovate | 351.7 ms | 225.9 | −35.8% | 264.2 → 134.3 MB |
| Azure Pipelines | 324.3 | 305.3 | −5.9% | 45.4 → 45.0 |
| AWS SAM | 240.8 | 238.2 | −1.1% | 4.7 → 4.6 (161.5 → 124.2 at its peak) |
| AWS CloudFormation | 126.4 | 124.5 | −1.5% | 4.2 → 4.2 (117.5 → 86.0) |
| Vega-Lite | 32.5 | 30.7 | −5.5% | 10.8 → 8.2 |
| FHIR | 24.9 | 24.2 | −2.8% | 14.5 → 11.7 |
| SARIF | 14.1 | 13.9 | −1.4% | 12.2 → 9.0 |
| the session events | 12.5 | 12.3 | −1.6% | 2.0 → 1.8 |
| AsyncAPI | 11.7 | 11.5 | −1.7% | 2.3 → 1.5 |

GitLab's, ESLint's, Cargo's, GitHub's workflows, OpenAPI 3.0, a metaschema and Kubernetes', of 4 ms and
less, are within 0.1 ms.

**The same answers.** A program that links both loads found the same schema and report in 27 real schemas of
28, and in 324,910 random ones of 324,911; the other two spend the budget beside their `$ref`s and are cut
where each load's weights say. Renovate's keeps 14 definitions where it kept 16, and at 900 paths gives the
same completions, hovers and warnings; the random one, the same warnings. With a budget of a few copies for
the shapes, none of 325,740 loads is simplified by one side alone, and their warnings are the same.

**Two things tried and left.** Counting a text under `const` as a value, as one of an `enum` counts, and not by
its bytes alone, made Vega-Lite's keep three more definitions, so it weighs as before. And the names that a part
of a schema requires, handed up as a set and not as a list, are 48 bytes more in the frame of each level: a
chain of 56 `items` or more then opened a segment of the stack at each call on the 1 MB that Windows gives a
main thread, and took 220 ms where it takes 65. The sets are made in functions apart from the recursion.

The program, on the M1: `~/workspaces/logs/040-75`.

## #76: the names an expression binds itself

`Reads::locals` comes from the analysis of the reads, which runs once for each expression, at `compile` in the
C API and in Java. #74's program, with the core before (`5f7e0e94`) and after in turns, the shortest of the
rounds, in two runs; microseconds on the M1:

| | Before | After | | The second run |
|---|---:|---:|---:|---:|
| The suite's 1,978 expressions | 1,502.0 | 1,518.6 | +1.1% | −0.6% |
| 178 of them with `@`, `#` or `%` | 209.8 | 211.5 | +0.9% | +0.5% |
| 20,000 reads of 500 names that nothing binds | 11,411.8 | 11,493.1 | +0.7% | +1.5% |
| 20,000 reads of 500 names assigned in branches | 13,236.2 | 13,383.8 | +1.1% | +1.2% |
| 160 groups, one inside another, that read each other's labels | 1,726.0 | 1,756.0 | +1.7% | +1.8% |
| 80 functions in groups | 1,203.0 | 1,237.3 | +2.8% | +3.0% |

**The reads that are noted.** The first form noted every name read that no scope had: the suite took 2.2% more
and the 20,000 reads of names that nothing binds 10%. Only a name the expression binds somewhere can be one of
its own, so a read is noted where the analysis already gives up on such a name, and nowhere else.

**The module.** The `.wasm` went from 785 to 791 KiB gzipped, of a budget of 800: collecting names into a
`BTreeSet<String>` brought a stable sort of texts, and `retain` the removal from a tree, 12 KB of code. Put in
the set one by one they take it to 786, for the 1 or 2% above in expressions that bind tens of names.

## #77: the texts a schema's load repeats

**What had a copy for each place.** A schema writes a text of 100 KB once, and 2,000 places need it. The peak
of `jlens check --schema` on Windows, of memory committed, with the load before (`3345a4da`) and after, and
after at twice the text and the places:

| The text, and what needs it | KB | Before | After | Twice both |
|---|---:|---:|---:|---:|
| an `$id`, `$ref`s to a place under it | 153 | 469 MB | 24 MB | 31 MB |
| the same, `$ref`s that lead to nothing | 148 | 1,372 | 76 | 100 |
| the same, `$ref`s to documents not given | 154 | 1,406 when stopped at 10 s | 61, in 0.06 s | 80 |
| the same, `$anchor`s | 181 | 475 | 29 | 39 |
| the same, schemas with an `$id` of their own | 173 | 261 | 56 | 88 |
| the same, each with a `$ref` back to itself | 204 | 743 | 88 | 164 |
| the name of a definition, `$ref`s to it | 237 | 465 | 25 | 31 |
| the name of a field, open tuples under it | 153 | 482 | 65 | 96 |
| the same, other schemas under it and one open tuple elsewhere | 147 | 469 | 25 | 28 |

Before, twice both took four times the memory: 1.8 GB for the first, 307 KB of schema. The documents not
given took their time in comparing each with every other, for the list of those to give and for the warnings.

**On the M1**, the least of 45 rounds of both loads in one program (21 for the five largest), alternated in
three passes:

| Schema | Before | After | |
|---|---:|---:|---:|
| Azure Pipelines | 302.99 ms | 302.55 | −0.1% |
| AWS SAM | 237.10 | 235.72 | −0.6% |
| Renovate | 226.09 | 220.44 | −2.5% |
| AWS CloudFormation | 124.67 | 122.63 | −1.6% |
| Vega-Lite | 30.76 | 30.53 | −0.7% |
| FHIR | 24.00 | 23.09 | −3.8% |
| SARIF | 13.99 | 13.93 | −0.4% |
| the session events | 12.30 | 12.21 | −0.7% |
| AsyncAPI | 11.25 | 10.62 | −5.6% |
| Stripe's OpenAPI | 7.46 | 7.12 | −4.6% |

Kubernetes' takes 6% less, Cargo's 12% and the other 16, of 3.4 ms and less, up to 9% less: a `$ref` that is a
fragment makes no URI any more. (Renovate's is of 100 rounds in a process of its own, four times the same. After
the others in one process it took 3 to 4% more, by the state of the heap: 228.40 → 236.66.)

**The same answers.** The schema, the report and the schema written back of 28 real schemas are the same, but for
one name in Renovate's, `#'2` where it was `#''`. So are those of 100,262 loads of random documents, that lead to
one another by `$id`s, `$anchor`s and `$ref`s of every form, given at once or asked for, and the questions those
loads ask, but for such names in 494. Two that spend the budget beside their `$ref`s were not compared, as a name
weighs in it and is shorter now.

## #79: what a schema's load reads again

**What was not counted.** A definition past the budget, reached by a `$ref` with a keyword beside it; a part
that `$ref`s lead to inside another that they lead to; and the chain of `$ref`s that a place with a keyword
beside its own begins. `jlens check --schema` on Windows, the peak of memory committed and the time, before
(`29465c94`) and after:

| The schema | KB | Before | After |
|---|---:|---:|---:|
| 16 definitions that each refer twice to the next, the first beside `required` | 2 | 180 MB, 0.34 s | 10 MB, 0.02 s |
| the same, 20 of them | 2 | 2,779 MB, 4.8 s | 12 MB, 0.02 s |
| 60 objects, one inside another, `$ref`s to each, 10,000 fields in the last | 278 | 734 MB, 0.73 s | 40 MB, 0.04 s |
| the same, 30,000 fields | 806 | 2,244 MB, 2.2 s | 81 MB, 0.07 s |
| the same under `items`, `allOf` or `additionalProperties`, at most | 820 | 2,244 MB, 2.2 s | 81 MB, 0.07 s |
| the first of them, each `$ref` beside `required` | 280 | 730 MB, 0.73 s | 54 MB, 0.05 s |
| 20,000 places beside `required`, a chain of 20,000 `$ref`s from each | 1,588 | 87 MB, 17.1 s | 95 MB, 0.17 s |
| the same places, two `$ref`s that lead to each other, 20,000 others | 1,773 | 99 MB, 11.5 s | 126 MB, 0.18 s |

**On the M1**, the least time of two passes of 16 rounds of both loads in one program, 8 for the four largest:

| Schema | Before | After | |
|---|---:|---:|---:|
| Azure Pipelines | 289.3 ms | 290.9 | +0.5% |
| AWS SAM | 233.2 | 233.0 | −0.1% |
| Renovate | 218.5 | 219.2 | +0.3% |
| AWS CloudFormation | 120.3 | 118.7 | −1.3% |
| Vega-Lite | 28.91 | 29.41 | +1.7% |
| FHIR | 21.88 | 22.13 | +1.2% |
| SARIF | 13.52 | 13.52 | +0.1% |
| the session events | 11.42 | 11.54 | +1.0% |
| AsyncAPI | 10.20 | 10.25 | +0.5% |
| Stripe's OpenAPI | 6.23 | 6.46 | +3.7% |

Kubernetes' takes 0.05 ms more, 3.9%, and the other 17, of 3.2 ms and less, from 0.03 ms less to 0.02 more. What
is new is one look for each schema, by its address, at whether a `$ref` leads to it: with clocks in the CLI, 0.04
to 0.75 ms.

**The program that measures.** That of #75 and #77 loads with the new code second, while what the old one gave is
still in memory, and reads up to 2.7 points more on that side. This one drops each result before the next load
and turns the order at each round: with the same code on both sides it reads 0.4% at most. It has one call of
each load, too, so that the compiler may put all of a side in it: the index of the documents, which did not
change, took up to 78% more on one side, and the same once its functions were pinned on both.

**A build's own time.** On the M1, `jlens check` with this code takes 10 to 15% more over some large schemas:
Kubernetes' 6.9 → 7.9 ms, FHIR's 43 → 48. It is of the build: with the same memory and pages and less than 1%
more instructions, 10 to 20% more cycles, which go away with clocks in the crate that calls the loader, or with
one function always inlined, and stay with padding in the CLI's own. On the Ryzen the two are level. The
release's binary is another draw, to be measured.

**What was tried and left.** The first form asked whether a place refers to its definition in a function around
the one that reads it, two frames more for each level: 62 `items` one inside another then opened a segment of the
stack at each call on the 1 MB of Windows' main thread, 45 ms where they take 20. It is asked in the reading
itself. One table by address, not two, looks as often. A cheaper hash than the standard library's for them took
1 to 3% off, but a document may choose how far apart its values lie, and so which of them would collide.

**The same answers.** 28 real schemas load the same. So do 96,657 random ones at the limits of depth and, of 22,726
loads of #77's random documents, the 22,705 where neither budget ran out; of the other 21, 17 keep other
definitions. Definitions say less than copies (ADR 0024): in a budget made small on purpose, 0.88% of 52,679 random
schemas have a warning that the whole load does not give, 0.80% before.

**The module.** The `.wasm` goes from 788 to 791 KiB gzipped.

## #78: a name read before the expression binds it

The analysis of the reads gave up on a name that it found in no scope and that the expression binds somewhere;
it now takes the name for the built-in's or the application's. #74's program, with the core before (`1f1d1fc4`)
and after in turns, the shortest of the rounds, in two runs; microseconds on the M1:

| | Before | After | | The second run |
|---|---:|---:|---:|---:|
| The suite's 1,978 expressions | 1,523.0 | 1,529.4 | +0.4% | +0.2% |
| 178 of them with `@`, `#` or `%` | 211.6 | 211.9 | +0.1% | +0.1% |
| 20,000 reads of 500 names that nothing binds | 11,481.5 | 11,431.6 | −0.4% | −0.2% |
| 20,000 reads of 500 names assigned in branches | 13,318.3 | 13,314.9 | 0.0% | −0.1% |
| 160 groups, one inside another, that read each other's labels | 1,757.5 | 1,758.3 | 0.0% | +0.4% |
| 80 functions in groups | 1,218.6 | 1,220.9 | +0.2% | +0.6% |
| 6 rules that read a name before they bind it | 9.6 | 9.0 | −6.1% | −5.6% |
| 20,000 calls of `$count`, bound after them | 11,367.9 | 10,121.9 | −11.0% | −10.8% |
| 20,000 reads of a variable, bound after them | 1,948.1 | 3,268.2 | +67.8% | +72.2% |
| 20,000 calls of `$count` under 240 functions, bound after them | 28,445.8 | 45,804.7 | +61.0% | +60.8% |
| the same under 240 groups | 59,285.7 | 58,033.9 | −2.1% | −2.0% |

**What takes more.** A read of such a variable notes the application's, as a read of any other of its variables
does, where giving up noted nothing: 0.16 µs a read, not 0.10. And a call of a variable named after a built-in is
looked up twice where the variable may hide the built-in, once to know that it may and once for its value: under
240 functions, 2.3 µs a call, not 1.4 (20,000 lookups, then 40,000, of 242 scopes each). In a rule it is one more
look at two or three scopes.

**The same answers.** The program evaluates random expressions whole and cut by their reads. Of 1.02 million that
compile, 557,000 of them with variables named after built-ins, none differs, before or after; 331,000 read the whole
input before, and 163,000 do now. In one run of 393,000, the analysis had not given up before on 265,504, and its
answer is the same in each. The suite's expressions are all read as they were.

The program, on the M1: `~/workspaces/logs/040-78`.

## #81: what #70 to #79 changed, checked and measured again

On `a164b735`, whose library is #78's, and the changes below; every program built by Rust 1.101.0, as the release
will be.

**A schema's load looked at every schema twice.** `jlens check` took 15% more time over FHIR's schema than 0.39.0's,
with 20% more instructions, in a schema whose branches do not multiply. #61's walk, which finds the documents that a
schema's `$ref`s miss before the load reads it, looks at each schema that the load will read, and was taken where no
document is missing too, as in nearly every schema. #61 had measured schemas that miss one, and #14 no load at all.
It is now taken only while a `$ref` leads to a document that is not there. Millions of instructions of the whole
process, under callgrind in WSL:

| Schema | 0.39.0 | Before #61 | After it | `a164b735` | Now |
|---|---:|---:|---:|---:|---:|
| FHIR | 427.3 | 434.1 | 561.9 | 536.8 | 433.0 |
| Vega-Lite | 474.9 | 485.9 | 534.9 | 508.3 | 471.0 |
| Kubernetes | 40.0 | 40.7 | 46.0 | 44.5 | 44.0 |

On the M1, with the command built as the release builds it, the least of 12 runs of each in turns, the whole process
in ms; the output is the same in all:

| Schema | 0.39.0 | Before #79 | `a164b735` | Now | Against 0.39.0 |
|---|---:|---:|---:|---:|---:|
| Azure Pipelines | 1,342.5 | 300.7 | 302.1 | 301.9 | −78% |
| AWS SAM | 1,128.8 | 304.6 | 308.5 | 279.8 | −75% |
| AWS CloudFormation | 485.2 | 154.4 | 154.2 | 142.4 | −71% |
| Renovate | 421.4 | 284.1 | 284.5 | 277.0 | −34% |
| the session events | 26.1 | 20.9 | 21.1 | 19.1 | −27% |
| AsyncAPI | 16.7 | 15.2 | 15.0 | 14.7 | −12% |
| SARIF | 22.5 | 21.9 | 21.9 | 21.7 | −4% |
| Vega-Lite | 40.6 | 41.7 | 42.3 | 39.5 | −3% |
| FHIR | 37.4 | 42.6 | 42.9 | 36.8 | −2% |
| Stripe's OpenAPI | 28.5 | 29.1 | 29.3 | 29.3 | +3% |
| Kubernetes | 6.7 | 6.9 | 7.0 | 6.9 | +3% |

The 10 to 15% that #79's build took more over some of them are not in the release's: 1.3% at most. They were that
build's.

**A form the differential did not know.** `($n / 0).s.(null)` is `D1001` in jlens and undefined in jsonata-js, which
raises an overflow only where the infinity is written or tested: the documented difference, where the harness
expected an infinity in the answer. It now also expects one of which the answer shows nothing, when jlens gives that
answer with a number near the largest in the place of the operator.

**The checks**, on the final code. On the Ryzen, `cargo test --workspace` (5,759 tests) and `jlens-regress` under
`utf16` (168); the properties in release, the core's and the packages' at 100,000 cases, the steps' at 120,000,
those of a result's type at 1,000,000 and the memory of `$eval` at 4,000; `cargo xtask differential --cases 20000`
(seeds 1798243616660166000 and 1798244024701262200) and `regex-differential` (1798243665092186600) with no
difference, but five patterns of V8's known bugs; `wasm-test`, `java` (162 tests), the Python suite, and the
repository's other checks. On the M1, `cargo test --workspace`: 5,754 tests.

**A test that a loaded machine failed.** With five groups of tests at once, the audit in full of a loop that appends
to a string took 6.0 s, past its bound, 30 times the evaluation alone and 2 s; alone it takes 1.0 s, 15 times. The
two tests with that bound now time the evaluation and its audit in each of up to three tries.

**Limits that CI's Intel Mac passed**, found by the push (#15). In a debug build there, `[1..10000000] ~> $count()`
took more than the 10 seconds that the suite gives it, for the first time. The code had not changed: 8.7 billion
instructions at `3ad750b` and now, 0.6 s on the M1. Beside 30 busy processes on the M1's slow cores the case failed
5 times of 5, and passes 5 of 5 now that a debug build has ten times the suite's limits, but for the cases that a
limit has to stop. `cargo test` had stopped at that program, so most tests of #70 to #79 had not run on Intel. The
59 programs, built for it, ran on the M1 with 8 at a time, about as slow as that runner, and with 16 and 24. Two
loads of #72 and #79 passed their 8 s with 16; they and the others like them now have as much longer as the machine
is slower, as `jlens-regress`'s tests do. With 24, a test of `reads` passed its 1 s: it now compares ten analyses
with one of the same length. Two of different lengths do not do: the shorter fits between two turns of a busy
machine, and the longer read 37 times it, where alone it is 4.

**The evaluation**, on the M1, idle, `cargo xtask ab`, ten rounds:

- `3ad750b` against `a164b735`, twice in each mode, plain and built aligned: −3.8 to +3.7% at the median. Only
  `regex` read slower plain in every mode (+0.2 to +3.7%), and −1.9 to +1.6% aligned, with 0.2 to 0.3% fewer
  instructions: placement. `names over items` from the source read +1.8 and +2.3% aligned and level plain. 2,000
  rules in turn take 0.5 to 2.2% less.
- 0.39.0 against `a164b735`, once in each mode. Aligned, `evaluate` −7.0 to +0.8%, against a `Document` −10.1 to
  +1.4%, from the source −9.1 to +1.1%; plain, no case more than 1.8% slower. Faster in each: `index in a variable`
  (−6.2 to −10.1%), `number formatting` (−6.0 to −7.6%), `max and min` (−1.7 to −5.5%), `shipping rule` (−1.6 to
  −4.6%), `filter + aggregate` (−2.3 to −4.0%). `transform` (+0.8 to +1.6%) and `regex over a long text` (+0.5 to
  +1.0%) are slower in each, as #66 counted. 2,000 rules in turn: −37.8 to −45.3%.

**On x86_64** the evaluation was counted, not timed (callgrind in WSL, a fixed number of evaluations of each case):
against `3ad750b`, within 1%, but `names over items` against a `Document` +2.7%, `index in a variable` against one
+1.7%, `strings` +1.6% and `path` against a `Document` −9.1%; against 0.39.0 at most +1.9%. No case allocates more.
So the Ryzen had nothing to time.

**The tables.** `bench-table`, three copies: within 3% of #14's, but `names over items` against a `Document`, 1.95 →
1.74 µs, which #14 had put down to placement, and the compile times, 0.52 → 0.49 µs and 19.1 → 18.4 (#71).
`Document::parse` read 74.3 µs there, marked, where the page has 68: in a program of its own, 1,188,000 instructions
and 65.2 to 66.2 µs at `3ad750b` and now, with Rust 1.100.1 and with 1.101.0, so the page keeps its number. The
regular expression engine, aligned, three runs of each variant: without an interrupt every case within 2% of #14's,
or a nanosecond; compiling the e-mail pattern 6.6 → 6.8 µs; the interrupt costs 3.7% over the 25 cases, two of them
new with #70, and 3.9% over 0.39.0's 17, where #14 read 5.2.

**The sizes.** The module 2,093,487 bytes, 791 KiB gzipped (0.39.0's 737.9: +7.2%; the budget is 800), 580 with
brotli at quality 11 and 668 at 5; `jlens.global.js` 2,858,824 bytes, 1,129 KiB gzipped and 797 with brotli; the npm
package unpacks to 5.1 MB. The JAR of the seven targets, from CI's artifact of `225cb478` (run 51873132992):
13,999,257 bytes, 2.3% over #14's and 10.4% over 0.39.0's.

**The dependencies** still inside the three days' cooldown on 2026-12-24: `install-action` 2.91.7 is past it and
came (`a164b735`); `thiserror` 2.0.24 is inside until 2026-12-26 12:18 UTC and fixes nothing jlens meets.
jsonata-js's main branch, its release and `regress` have not moved.
