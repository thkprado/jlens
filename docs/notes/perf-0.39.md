# Performance notes: 0.39

How the measurements of roadmap 0.39 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, whose table the tag keeps in
[the roadmap](https://github.com/thkprado/jlens/blob/v0.39.0/docs/src/architecture/roadmap.md#039-the-outside-review-of-b683818);
[the roadmap's history](../src/architecture/roadmap-history.md#039) sums it up.

## #12: `jlens-regress` counts a loop's stack growth, and caps the stack

**What changed on the path.** A loop's iteration (`LoopAgain`) checks the depth of the backtrack
stack against `MAX_BACKTRACK_STACK`, interrupt or not, and with an interrupt charges a step for
each entry the stack grew by since the last iteration. The executor reads the stack's flag once
per match. None of the engine benchmark's cases iterates a loop other than a loop of one
character, so on them the work is the same as before: what moves is how the code is built.

On the M1, `jlens-regress`'s engine benchmark built aligned with jlens's features
(`--no-default-features --features std,prohibit-unsafe,index-positions`), each variant and mode
in a target directory of its own, the median of three rounds alternated (`a b`, `b a`, `a b`);
`a` is `308b734`, before #12. Script `~/workspaces/logs/m039-12.sh`, logs in
`~/workspaces/logs/039-12*` (one directory per variant). Each variant against `a`:

| Variant | Geomean, no interrupt | with one | Cases past ±5% |
|---|---:|---:|---|
| v1 `e74375d`: every failure charges the pushes since the last step | +0.4% | +1.5% | no interrupt: `lookbehind` +11.2%; with: `backreference, no match` +10.6%, `alternation of words` +6.3% |
| v2 `76bdb58`: growth charged at each iteration only, from a local | +1.2% | +0.7% | no interrupt: `lookahead` +12.6%, `lookbehind` +9.4%; with: `backreference, no match` +9.6%, `captures` -10.0% |
| v3: the depth a field of `Poll` (`usize`) | +17.4% | +0.5% | no interrupt: every literal and class case, `literal` +74%, `anchored, short text` 42 → 77 ns |
| v4: as v3, `u32` beside the countdown | +17.5% | +1.1% | as v3; with: `lookahead` +8.9% |
| v5: as v3, its save around a lookaround with an interrupt only | +17.6% | +0.6% | as v3 |
| v6 `7e687ab`: the depth a field of `MatchAttempter` | +0.6% | +1.0% | no interrupt: `lookbehind` +9.2%; with: `lookahead` +7.7% |
| v6 again, the final run | +0.9% | +0.4% | no interrupt: `lookbehind` +11.3% |

Each round's numbers were steady (within 1% of each other), so the variants differ in how the
compiler builds the backtracker, not in noise. A field added to `Poll` slowed every search
without an interrupt by ~35 ns, whatever its size, though no code without an interrupt reads it.
A local live across the attempt's loop cost the backtracking cases with an interrupt. The plain
`lookbehind` stayed at +9 to +13% in every variant, whose only change on its path is the check
per match (200 matches, 20 µs): left as a lead, likely placement.

`cargo xtask ab 308b734 7e687ab --rounds 10` on the M1, `evaluate` mode: every case's median
within -0.9% and +2.0%, `regex` -0.4% and `regex over a long text` +0.8%; with `--timeout
60000`, within -1.7% and +0.6%, `regex` -1.4% and `regex over a long text` -1.7%.

The step counts change only for loops whose stack grows: `$contains("aaaaaaaaaaaaaaaaaa!",
/^(a+)+$/)` takes 1,604 steps, 772 before (v1 counted 2,372). `((()×10000)){1025}` over `""` with
`max_steps(100)` now fails with `U1006` in a few ms; it ran 2 s and took 1.7 GiB before.

## #29: the application sets the backtrack stack's limit

**What changed on the path.** The depth check of #12 compares with a field of `MatchAttempter`,
set from the `Searcher`, instead of the constant; each search of jlens sets it once. Same method
as #12 (`~/workspaces/logs/m039-29.sh`, logs in `~/workspaces/logs/039-29`), `a` is `fd105ed`
(#13), `b` is `f8769ca`.

| Engine benchmark, aligned | Geomean | Cases past ±5% |
|---|---:|---|
| no interrupt | -0.1% | `lookbehind` -7.3% (the lead #12 left, back) |
| with one | +0.0% | none |

`cargo xtask ab fd105ed f8769ca --rounds 10`, `evaluate` mode: every median within -4.7% and
+1.5%, `regex` +1.5% median and +0.4% fastest, `regex over a long text` -0.6%; with `--timeout
60000`, within -5.0% and +1.7%, `regex` +1.7% median and +0.0% fastest. `tuples`' -4.7%/-5.0% is
on its median only (fastest -0.1%/-0.9%): side A's rounds, not the change.

## #14: the evaluator counts the work of its bulk operations

**What changed on the path.** The array constructor and a step's flattening copy a spliced array
a chunk of 1,024 items at a time, each chunk a `visit`; a step allocates room for no more results
than the steps left; the tuple steps, the index stage and a tuple path's last read count a visit
per tuple; a group-by reads its items where they are (it copied them) and counts one each; `*`
reads the values where they are; an order-by counts its index. A rope's creation turns on a check
at each step (the `watched` flag the cancellation token uses), so an evaluation without one pays
nothing. `cargo xtask ab 9fb0e21 c80a60a --rounds 10` on the M1 (`~/workspaces/logs/m039-14.sh`,
logs in `~/workspaces/logs/039-14`):

| Mode | Medians | Notes |
|---|---|---|
| `evaluate` | -2.7% to +1.6% | `group-by` -2.6%, `distinct items` -2.7%, `recursion` +1.6% (+1.7% fastest) |
| `document` | -3.4% to +1.9% | `group-by` -3.4%, `path` +1.9% (+0.9% fastest), `recursion` +1.5% |
| `evaluate`, timeout | -2.7% to +2.4% | `index in a variable` +2.4% (+0.1% fastest), `recursion` +0.0% |

`recursion` is +1.5% in two modes and level with a timeout, on a path the change does not touch
but through the step's capacity; within the floor of `ab` against itself.

The review's cases on the Ryzen (`jlens eval`, 2 million items read from a file, ~170 ms of it
parsing): under 500 steps and 10 ms, four copies (`[$a, $a, $a, $a]`), `[1..8].$a`, `$a@$x.$x`,
`$a{}`, `[[$big]].*` and the order-by stop with `U1006` or `D1012` in the parse's time; the rope
case (`$h` of 128 MiB) after its first comparison, ~200 ms, one read of two strings within the
size limit, where it took 518 ms to finish. With a timeout alone, `$a{}` and `-1 in $` finish
within 10 ms.

## #15: `$distinct`, order-by, cut input and `&` within their limits

**What changed on the path.** `DeepHasher` counts each array's items and each object's fields as
visits when it reaches them, a `Visits::add` per array or object, where it summed them and the
caller added them once per item. An order-by's later terms start their keys at the items reached
and count the slots they add; the first term keeps `KEYS_AT_ONCE`. `&` and template strings add
lengths with `checked_add`. `cargo xtask ab bd83fb0 de9c17b --rounds 10` on the M1
(`~/workspaces/logs/m039-15.sh`, logs in `~/workspaces/logs/039-15`):

| Mode | Medians | Notes |
|---|---|---|
| `evaluate` | -2.1% to +1.1% | `distinct items` +0.1%, `strings` -2.1% (-0.3% fastest), `recursion` +1.1% (+0.3% fastest) |
| `document` | -2.9% to +1.1% | `distinct items` -0.9%, `strings` -2.9% (-0.4% fastest) |
| `evaluate`, timeout | -2.3% to +0.8% | `index in a variable` -2.3%, `distinct items` -0.2% |

`distinct items` hashes objects through their first fields, not `DeepHasher`. Two cases added to
the M1's `cases.json` for the run alone (`m039-15b.sh`) take the hasher: `$distinct(items.[productName,
quantity])` -0.2% (`evaluate`) and -0.5% (`document`), and `items.[[productName], [quantity,
unitPrice]]`, three counts per item where there was one, +0.8% and +0.7% (+1.1% fastest).

The review's cases on the Ryzen (release `jlens eval`, ~45 ms of it the CLI's start): the
`$distinct` of a value holding one array along 2^25 paths stops with `U1006` under 500 steps in
88 ms and with `D1012` under 10 ms in 64 ms, where it took 852 ms; `[1..4096]^(0, …)` with 4,000
tied terms peaks at 9.7 MiB under 10,000 steps (12.4 MiB under 100,000), where it took 245 MiB.

## #16: date pictures in linear time, and a day without a month

**What changed on the path.** `format_fraction`, which every `$fromMillis` writing milliseconds
runs (the default ISO 8601 picture included), writes its digits and separators into one `String`,
where it made a `String` per digit and joined them. `group_digits` changes only for separators in
front of the digits, and `parse_iso8601` adds a check of two groups. No case of `cases.json` takes
dates, so four were added to the M1's for the run alone (`~/workspaces/logs/m039-16.sh`, log in
`~/workspaces/logs/039-16`): `cargo xtask ab 41a8dcf 27f5e68 --rounds 10 --mode evaluate`, each
over the 200 items of `orders-200.json`.

| Case | Median | Fastest |
|---|---|---|
| `items.$fromMillis(1700000000000 + quantity * 1234567)` | -1.0% (715 -> 707 µs) | -1.1% |
| `$fromMillis` with `'[D01]/[M01]/[Y0001] [H01]:[m01]:[s01].[f001]'` | -1.6% (614 -> 604 µs) | -1.6% |
| `$formatInteger(quantity * 1234567, '#,##,##0')` | -0.3% | -0.4% |
| `$toMillis('2020-01-25T10:00:00.123Z')` | -0.5% | +0.3% |

The review's cases on the Ryzen (release `jlens eval`, ~11 ms of it the CLI's start): a
`$formatInteger` picture of 200,000 separators in front of 200,000 `#` takes 73 ms, where it took
1.8 s, and a fraction picture of 400,000 separators 35 ms, where it took 0.5 s.

## #17, #18 and #19: signatures, then audits that keep their costs

**What changed on the path.** #17 moved the array check of every signature into `array_arg`, and
#18 touched it again; #19 adds to `apply` one test of the tracer before the trampoline's loop, and
to the traced path only, a test of the node's `untraced` flag. Two cases were added to the M1's
`cases.json` for the run alone (`~/workspaces/logs/m039-19.sh`, log in `~/workspaces/logs/039-19`):
`t19 tail calls`, 500 calls through the trampoline, and `t19 array args`, `$append` and
`$distinct` over arrays of the 200 items. `cargo xtask ab 9f9abd7 7adb471 --rounds 10 --mode
evaluate`, before #17 against #19: every case within -1.9% and +1.1% of its median, at the M1's
floor (`recursion` -1.9%, `filter + aggregate` +1.1%, `shipping rule` +0.7%, `t19 tail calls`
+0.4%, `t19 array args` -0.1%).

**The audit.** The criterion group `audit` (the shipping rule over the 200 items), 9f9abd7 saved
as the baseline, 7adb471 against it:

| Level | Before | After | Change |
|---|---:|---:|---:|
| no tracer | 59.2 µs | 59.7 µs | +0.7% |
| `decisions` | 809 µs | 369 µs | -54.4% |
| `full` | 3.92 ms | 3.87 ms | -1.4% |

At `decisions`, a node not recorded no longer makes its source snippet, its strings or its value's
capture. On the Ryzen (release test build), a recursion of 20,000 levels that builds a string
takes 92 ms at `decisions` and 88 ms at `full`, 64 ms without a tracer, where both levels took
20.5 s: each level past the tree's depth moved the nodes recorded below it to its parent.

## The size budget of the `.wasm`

CI run 47611565927 failed on #19's 1c624f8: the gzipped `.wasm` was 737,290 bytes, 10 over the
720 KiB budget (737,450 built locally, with binaryen 132 from npm, as CI builds it). #20 adds
2,834 bytes (740,284): the audit's values serialized a level at a time on a grown stack, and the
drops of JSON values and audit trees without recursion; making `explain`'s text the one exception
in wasm32, where `grow` does nothing, saved 856 of them, not worth a path of its own. The growth is
the plan's code, not a new dependency, and #21-#28 fix more of the same kind: the budget is now
760 KiB, the headroom the raises of 0.34, 0.36 and 0.38 left.

## #21: the schema reader within a budget

The review's three schemas that repeat a part at each level now load in 20 to 33 ms on the
Ryzen, release build (`shapes_that_repeat_their_parts_within_the_budget`, 25 and 31 levels),
where a closed tuple 19 levels deep took 830 ms and 25 levels ran out of memory. A copy now
walks its shape first, to count it against the budget, and `anyOf` no longer clones the fields
and items of its branches, which `merge` then threw away. Loads of real schemas, before and
after (best of 5 rounds, each 5 to 5,000 loads):

| Schema | Size | Before | After |
|---|---|---|---|
| `fixtures/cli/order.schema.json` | 2.4 KB | 22.7 µs | 23.1 µs |
| `lifecycle-diagnostics.schema.json`, bundled with VS Code 1.148 | 16 KB | 279 µs | 212 µs |
| `session-events.schema.json`, the same (223 `anyOf`) | 1.2 MB | 24.7 ms | 17.6 ms |
| `api.schema.json`, the same | 3.3 MB | 6.07 ms | 6.09 ms |

The four write back to the same JSON Schema before and after, and none is reported. The gzipped
`.wasm` is 740,544 bytes, 260 more than #20's.

## #31: the release measured

Measured on 2026-12-10 and 11 on the M1 against v0.38.0, in three passes: at `5cc6e67`, which
found two regressions; at `6b79794`, with the first fixed; at `a16f58c`, with the second fixed,
for what it touches (JSON text in WebAssembly and Java, the native table). Thermal pressure
nominal at each step; Rust 1.100.1, Node.js 24.23.0, OpenJDK 25.0.5.1, Python 3.14.10. New
versions since 0.38: jsonata-js 2.3.3, the control, which replaces 2.3.0 (#7, #37, #53), and
`jsonatapy` 2.3.2; jsonata2js 0.1.2, `jsonata2py` 0.1.3, jsonata-python 0.7.2 (run once as a
control), jsonata-java 0.9.11 and jsonata-jvm-compiler 1.0.7 have not changed and were not run
again but where noted. Scripts and logs: M1 `~/workspaces/logs/039-31/` (`m039-31.sh`, its steps
named in its header; `m039-31b.sh` for the aligned runs), with the passes in `fix/`, `fix2/` and
`fix3/`.

**#24's check of a key's text.** The first pass found reads from a `Source` slower: `cargo xtask
ab v0.38.0 HEAD --mode source` `names over items` +33.9% and `max and min` +23.1%, `path` +6.9%;
Java over its own objects `max and min` +32.7%, `names over items` +25.8% and the other cases that
read the items +6 to 12%; WebAssembly `evaluate` +5 to 13%. Bisected on the Ryzen (`--mode source
--rounds 5`) to #24's `af2b9ab`: against its parent, `names over items` +12.2%, `max and min`
+27.0%. `Object::read_field` asked `key.contains('\u{FFFD}')` at every field read, a search for a
three-byte character that the compiler does not reduce to a byte search, about 40 ns a read. A
test of the byte `0xEF`, which every encoded U+FFFD starts with, first: against `5cc6e67`
`names over items` -9.8%, `max and min` -14.2%; `ab v0.38.0 <fixed> --mode source` on the Ryzen,
every case within ±3.5% (`cfb0184`).

**`drop_json`.** #20 made `drop_json` drop every array and object from a list, which the results
of WebAssembly's `evaluateJson` and the bindings go through: the object constructor's 200 records
of three fields took 18% more to drop than with serde_json's drop (a native probe on the Ryzen).
An array or object that holds none drops as before, a level deep: +3% (`6b79794`). The probe also
showed #39 and #40's cost on the drop of a `Document`: parsing and dropping a cut input of 10,000
items, interleaved, 2.74 ms for v0.38.0 and 2.80 ms at `6b79794` (+2%); a batch drop of kept
documents of 10,000 items, 1.14 → 1.50 ms (Windows heap, noisy), the price of drops that never
overflow a small stack.

**#15's map of a cut object.** The second pass found Java's `$sum(items.price)` from the JSON
text of 100,000 items +13.8% (23.2 → 26.4 ms), marked. A native probe on the Ryzen (the spike's
document, `parse_cut` then `evaluate_document` then the drop, timed apart): v0.38.0 37.0, 3.4 and
7.2 ms, `6b79794` 40.6, 4.5 and 10.5 ms; `items[0].name`, whose cut keeps the names, 10.4 → 14.0 ms
to drop. Bisected over nine commits of the plan to #15's `de9c17b`, which let a cut object's map
grow from empty, so that its first field reserves three slots, not one: every object of the
document larger, and slower to walk and to free. Room for the fields of the `Read`, up to eight,
keeps #15's bound (1,000 fields over 100,000 empty objects) and gives 38.0, 3.4 and 7.2 ms back
(`a16f58c`). On the M1 after it, Java's case -0.5%, and WebAssembly's `evaluateJson`, which was
+3.4% on `path` and +4.1% on the indexes, within -1.4 to +2.6%.

**The comparisons**, on `6b79794` but where noted:

- **Natively**, `cargo xtask ab v0.38.0 HEAD`, 10 rounds, twice in each mode: `evaluate` -2.3 to
  +4.1% (`path` +4.1 and +3.7%, `recursion` +3.6 and +3.7%, `max and min` +3.6 and +3.5%),
  `document` -3.7 to +3.7% (`recursion` +3.3% in both, `max and min` +3.6 and +3.7%), `source`
  -1.5 to +6.7% (`shipping rule` +6.1 and +6.7%, `recursion` +4.4 and +3.5%); `regex over a long
  text` -1.3 to -3.7% in every mode. Built aligned (`m039-31b.sh`, the plain programs moved
  aside), once in each mode: every case within ±2.5% (`shipping rule` +0.4% with `source`,
  `recursion` -1.4% and -1.0%, `regex over a long text` -2.2 to -3.0%), but `names over items`
  with `source`, -11.7% on a spread of build A's rounds and -0.6% by the fastest. The plain
  build's 3 to 7% is its layout.
- **criterion's own cases**, run alone at `a16f58c`, each build after the other, twice
  (`m039-31t.sh`): `evaluate_document/path` 106.6 and 113.1 ns for v0.38.0, 109.1 and 107.4 ns
  for HEAD, where the table's three copies read 116 ns; `evaluate/recursion` 233.0 and 233.2 µs
  against 241.2 and 240.9 µs (+3.4%, the layout of the aligned `ab`'s -1.4%); `max and min`
  against a `Document` 12.52 against 12.89 and 12.85 µs (+2.8%).
- **Python**, `python.py ab`, two comparisons of five rounds: with Python values `path` +9.7 and
  +10.4%, the index into 10,000 items +7.9 and +7.8%, the index in a variable +3.9 and +5.3%,
  marked; every other case within ±3% (`transform` -2.3%, `regex over a long text` -2.4 and
  -3.7%). Against a `Document`, `transform` -4.1% and `regex over a long text` -3.3 and -3.7%,
  every other case within ±3%. The fixed cost on the Ryzen, wheels of v0.38.0 and HEAD built with
  `maturin build --release` and `timeit` of `customer.name` (best of seven), alternated: 840 and
  841 ns against 875 and 876 ns; HEAD without #46's two checks after the evaluation (the host's
  fatal exception, the reading's), 853 and 867 ns. Half of the 0.05 µs is those checks, the rest
  the layout or the eleventh keyword argument; left as it is.
- **The environment's size.** Three runs of the table and two of jlens alone gave `regex` with
  Python values 69 to 71 µs, where `ab` gave 58.3 → 58.6 µs and eight runs of the same command by
  hand 58 to 60 µs. The difference was the variable `L`, exported by the script's caller: with it,
  70.6 µs, without it, 59.9 µs, and with a longer value 59.2 µs; v0.38.0's build gave 60.4 and
  59.2 µs with the two values. The environment's size moves the initial stack, and one case of
  one build with it (a known trap of measurement, Mytkowicz et al., 2009). The table's runs were
  made again without the variable.
- **WebAssembly**, `compare.mjs --pkg --engines jsonata-js`, four processes of each build
  alternated: `evaluate` `names over items` +4.3% and `max and min` +4.2% (+5.0 and +4.2% on
  `a16f58c`), `filter + aggregate` +2.5%, `shipping rule` +2.4%; against a `Document` every case
  within ±3% (0.38's leads: `group-by` -2.4%, 57.1 → 55.7 µs, `max and min` +0.2%), but the
  index into 10,000 items, 0.95 → 1.00 µs, the table's resolution. `evaluateJson`, at
  `a16f58c`, -1.4 to +2.6%. jsonata-js 2.3.3, the control, within ±1.9% (`6b79794`) and ±3.5%
  (`a16f58c`). Natively `source` is level built aligned, so the 4% of `evaluate` is the module's
  own layout or the JavaScript helpers; not looked into further.
- **Java**, `cargo xtask java-compare ab`, five rounds, once: the cases every one within ±5%
  (`shipping rule` from JSON text +4.3%), Java objects within ±2.8%; 0.38's leads, `regex over
  a long text` over Java objects -2.4% and `transform` -2.8%. The documents at `a16f58c`: marked,
  `items[price > 98].id` against a `Document` of 1,000 items +5.6% (40.7 → 43.0 µs; +3.7% on
  `6b79794`), which a native probe on the Ryzen gives 2% faster (77.1 → 75.5 µs); every other
  case within ±5%. The threads -0.3 to -0.8%.
- **`$distinct`** over objects that differ early, 0.38's lead: `distinct items` +2.4 to +2.7%
  plain, +0.6% (`evaluate`) and +0.7% (`document`) aligned.

**The tables**, at `a16f58c` but Python's (`6b79794`, the same wheel code). Natively,
`bench-table`, three copies within 2.6% (`regex`), `path` against a `Document` 116 ns in each,
where 0.38's table read 102 ns: run alone, level (above), so the table takes 0.11 µs. The audit
rows #19 and #20 left to the release: `decisions` 773 → 440 µs (13× → 7.4× without a tracer),
as #19 measured, a node not recorded no longer making its snippet; `full` 3.72 → 3.71 ms. Python: three runs of jlens and
`jsonatapy`, one of jsonata-python, within 3.7% of its 0.38 column; `jsonatapy` 2.3.2 within
3.3% of 2.3.0 but `regex over a long text` (94 → 117 µs) and the index in a variable converted
once (422 → 471 µs); `python.py limits` gives 2.3.0's answers. Java: two JVMs, the faster of
each time, jlens up to 9% apart but the times under a microsecond; jsonata-java within 9% of its
0.38 column (the index into 10,000 items 138 → 150 µs, `max and min` 67 → 72 µs, `sort + map`
447 → 414 µs), kept as its version has not changed. WebAssembly: jsonata-js 2.3.3 within 3.5% of
2.3.0's column but `regex over a long text`, 343 → 278 µs. The regular expression engine,
aligned, three runs without an interrupt and two with: the medians within 2% of 0.38's table but
`literal` (5.0 → 4.8 µs), `lookahead` (411 → 390 µs) and `lookbehind` (149 → 136 µs); compiling
the e-mail pattern 7.4 → 8.6 µs, `\p{L}+` 3.2 → 2.9 µs; the interrupt 3.1% over the 17 cases,
where it was 3.2%.

**The checks**, on the Ryzen, on `cfb0184` (the fixes found by them): the robustness properties
with `PROPTEST_CASES=100000` (99 in four crates: core 81, C API 10, language server 1, schema 7)
and the schema's `recursive`, `references` and `keywords`, all pass, but three schema cases, two
fixed (a union with a branch that accepts anything left a shape with fields and no type; a
definition no reference reached was kept) and one left for 0.40 #8 (the definitions of a
schema's cycles change on a second reading; an ignored test holds it). `cargo xtask differential
--cases 20000`: one difference (seed 1796945429926874600), `$fromMillis` over items with a timezone that is
not a number, D3150 at the first item in jlens, where jsonata-js writes the NaN date and fails
with T0411 on a later item; `timezone_nan` in `differential.rs` takes it, then no difference with that seed and with 1796945701857695900.
`regex-differential --cases 20000`: one difference (seed 1796945477373299700), `[\k<z>...]` in a
pattern with named groups, which V8 refuses; `jlens-regress` 0.35.4 refuses `\k` in a class too,
then no difference with that seed and with 1796945753813213800. The fuzz workflow on `5cc6e67`
(run 48672994304), every target green.

**The sizes**, on `cfb0184`. The module, built on the Ryzen with `cargo xtask wasm`: 1,981,895
bytes, 737.9 KiB gzipped (714.0 KiB for 0.38.0, +3.3%), 542.2 KiB with brotli at quality 11,
624.6 KiB at quality 5; `jlens.global.js` 1,059.9 KiB gzipped, 749.2 KiB with brotli; `jlens.js`
9.2 KiB gzipped; the npm package unpacks to 4.8 MB. `cargo xtask wasm` prints 740 KiB, under the
760 KiB budget. The WebAssembly guide's tables have these numbers. The JAR of the seven targets,
from CI's artifact of `5cc6e67` (run 48672673211): 12,674,826 bytes against 12,342,972 for 0.38.0
on Maven Central (+2.7%).

## #32: the release's x86_64 check, on the Ryzen

The plan changed the evaluation (#14, #15, #17, #19, #39 to #42) and the regex engine (#11 to
#13, #29, #44) measuring them on the M1 alone, so on 2026-12-11 the Ryzen 7 3700X, left idle,
compared `e4dc525` with 0.38.0: natively under Windows (`cargo xtask ab v0.38.0 HEAD`, 10 rounds,
twice in each mode, then twice built aligned in each mode, Rust 1.100.1), natively under Linux in
WSL (four cases, twice plain and twice aligned) and in Python under Linux (Python 3.14.8,
`python.py ab`, five rounds: twice, the second with 400 bytes added to the environment, then
once with both wheels built aligned). WSL's Rust was 1.99.0 until the last two items below, which
use 1.100.1.

- **Natively under Windows**, plain: with `evaluate` every case within −3.9 and +2.1% in its
  medians (`transform` −3.9 and −3.5%). With a `Document`, faster: `names over items` −6.0 and
  −6.6%, `transform` −4.1 and −4.9%, `filter + aggregate` −3.7 and −4.8%, the shipping rule −2.9
  and −3.2%; slower: `path` +4.5 and +3.3% (245 → 253 to 256 ns), the index into 10,000 items +2.0
  and +2.4%. From a `Source`: `max and min` +4.9 and +4.4% (fastest +3.8 and +4.0%); `path`,
  `group-by`, `regex` and the index in a variable move 9 to 24% in their medians, in opposite
  directions in the two runs (a slow stretch of one process; fastest within ±3.4%).
- **Built aligned**: `max and min` −4.1 and −4.7% with a `Document`, +2.5 and +2.8% from a
  `Source`, level with `evaluate`; `regex over a long text` −0.5 to −3.0% in every mode;
  `filter + aggregate` −7.6% with a `Document`. What stays: `path` against a `Document` +6.8 and
  +6.0% (234 → 248 and 250 ns), the index into 10,000 items +3.6 and +2.2%; with `evaluate` and
  from a `Source` both within ±2.4% by their fastest rounds.
- **The bisect**, aligned, `document`, 10 rounds, v0.38.0 against eighteen commits of the plan:

  | Commit | `path` | index into 10,000 |
  |---|---:|---:|
  | `a217f5d` (#7) | +0.8% | +2.2% |
  | `c80a60a` (#14) | +3.4% | −1.1% |
  | `de9c17b` (#15) | +5.1% | +0.4% |
  | `1dbb116` (#17) | −0.4% | +0.5% |
  | `e49ee7f` (#17) | +4.3% | −0.4% |
  | `33e5efa` (#18) | +3.8% | +0.8% |
  | `7adb471` (#19) | +3.4% | −0.7% |
  | `e0d58e2` (#20) | +3.0% | −0.4% |
  | `af2b9ab` (#24) | +4.7% | +0.7% |
  | `4f508d7` (#39) | +6.0% | +4.6% |
  | `cd304fe` (#40) | +6.8% | +2.5% |
  | `fefa9c1` (#41) | +8.1% | +0.0% |
  | `48f5d4d` (#41) | +6.4% | +1.6% |
  | `028c2f0` (#42) | +8.1% | +4.5% |
  | `05c9b03` (#40) | +7.6% | +0.3% |
  | `7f8aff4` (#40) | +6.4% | +3.7% |
  | `a19f9da` (#51) | +8.2% | +2.6% |
  | `a16f58c` (#31) | +6.4% | +5.2% |

  `path`'s 14 ns are steps of 2 to 5 ns: #14's counts of bulk work, #15, #39's drops on a small
  stack, #41's and #42's limits; `1dbb116` reads level between two steps, so part of each is still
  the layout. Natively under Linux `path` is level (below): a cost of the Windows build only,
  like 0.38's 20 to 50 ns over 0.37.0, on the shortest evaluations.
- **Natively under Linux**, `document`, 10 rounds: `path` +1.2% in both plain runs (166 → 168
  ns), −1.8 and −1.2% aligned; the index into 10,000 items +1.4 to +1.9% plain, +0.5 and +1.4%
  aligned; `max and min` −1.2 to −2.5%; `regex over a long text` +7.1 and +7.6% plain (157 → 168
  µs), +6.0% aligned in both (146 → 155 µs).
- **In Python**, with Rust 1.99.0: `recursion` −4.7 to −5.9% in both plain runs. Marked in both:
  `regex over a long text` +13.0 to +13.6% in each mode (156 → 177 µs, spreads under 0.5%);
  `path` against a `Document` +4.0 and +6.4% (0.50 → 0.53 µs) and the index into 10,000 items
  +4.2 and +5.0%; with Python values `max and min` +9.7 and +5.4%, `filter + aggregate` +4.1 and
  +4.7%, the shipping rule +5.4 and +4.4%. Built aligned: with Python values `max and min` +0.5%,
  `filter + aggregate` −0.4%, the shipping rule +0.5%, but against a `Document` `max and min`
  +15.0% and the shipping rule +8.1%; `regex over a long text` +12.0 and +11.5%; the fixed costs
  stay (`path` +4.8% against a `Document`, the index into 10,000 items +3.8 and +4.8%), #31's
  +0.05 µs a call.
- **The version-only control**: HEAD with its version text changed to 0.39.0 (`cargo update -w`),
  what the release builds. Natively under Linux, twice: against HEAD `regex over a long text`
  −3.5 and −2.8%, `max and min` +4.4 and +6.0%; against 0.38.0 the regex case +3.2% in both. Its
  wheel in Python: `recursion` level (+0.9 and −0.1%) where HEAD read −5%, `max and min` with
  Python values +12.8%, `regex over a long text` +9.9 and +9.5%.
- **The regex case alone in Python** (`evaluate_document`, samples of 200 evaluations, the best of
  nine, one process per wheel, alternated three or four times; each build steady to 1 µs):
  v0.38.0 156 to 158 µs; #11 `308b734` 167, #12 `7e687ab` 162 to 164, #13 `fd105ed` 147 to 148,
  #29 `f8769ca` 155 to 157, #14 `c80a60a` 149 to 150, #42 `028c2f0` 167 to 168, #43 `b491a49` 169
  to 171, #44 `ddb349d` 162 to 164, HEAD 177 to 178, the control 172. The plan's builds spread
  over 147 to 178 µs, two of them faster than 0.38.0, and the steps disagree with the native
  bisect under Linux (aligned, against v0.38.0: `e74375d` −8.1%, `fd105ed` +8.0%, `c80a60a`
  +10.1%, `fefa9c1` −0.6%, `028c2f0` −3.4%, `ddb349d` +5.8%, `a19f9da` −5.5%): the case follows
  its code's place in the build, as 0.30 found it bimodal in Linux LTO libraries.
- **With Rust 1.100.1** in WSL, the compiler of the release, v0.38.0 and the control rebuilt:
  the regex case alone 171 to 173 µs for v0.38.0, 165 to 167 µs for 0.39.0 (−2%); `python.py ab`
  −1.6 and −2.2%. With Python values most cases +3 to +8% (`max and min` +8.5%, `names over items`
  +8.1%, `recursion` +6.0%), on v0.38.0's spreads of up to 10%; against a `Document` within ±3%
  but `recursion` +5.4%, `number formatting` +4.3% and the index into 10,000 items +5.1%.

Nothing goes to the performance page, and nothing calls for a change before the release. The
cases that move in Python follow the build: the aligned wheels have the Python values level, the
control and Rust 1.100.1 turn `regex over a long text` from +13% to −2%, and the M1 has every
case within ±3% but the fixed costs (#31). Two leads for 0.40: the Windows build's cost on the
shortest evaluations against a `Document` (14 ns over 0.38.0 after 20 to 50 over 0.37.0), and why
the plain x86_64 Linux wheel is so sensitive to placement with Python values (+3 to +8% in every
plain run, level aligned). Logs and scripts: Ryzen WSL `~/jlens-0.39-32-logs/`.
