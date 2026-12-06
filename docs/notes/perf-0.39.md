# Performance notes: 0.39

How the measurements of roadmap 0.39 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, in [the roadmap](../src/architecture/roadmap.md).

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
