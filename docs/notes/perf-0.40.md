# Performance notes: 0.40

How the measurements of roadmap 0.40 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, in [the roadmap](../src/architecture/roadmap.md#040-what-the-java-adoption-shows).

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
