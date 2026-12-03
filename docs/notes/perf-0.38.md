# Performance notes: 0.38

How the measurements of roadmap 0.38 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, whose table the tag keeps in
[the roadmap](https://github.com/thkprado/jlens/blob/v0.38.0/docs/src/architecture/roadmap.md#038-the-outside-reviews-fixes);
[the roadmap's history](../src/architecture/roadmap-history.md#038) sums it up.

## #4 and #14: signatures, drops of functions and frames

**What changed on the path.** #14 made functions and frames count in the depth of the drops,
released from a list past a hundred levels, which every call's frame goes through when it is
dropped. #4 replaced the backtracking match of a signature, run at every call of a function that
has one, built-in functions included, with a greedy pass that falls back to a table only when it
fails; it also gave the order-by one list of keys per term.

**Method.** On the M1, `cargo xtask ab 0d91388 HEAD` (the commit before #14 against #4), 10
rounds, in `evaluate` and `document` modes, then each step alone on the cases that moved
(`ab 0d91388 29a5e81`, `ab 29a5e81 HEAD`), and an aligned run (`-align-all-functions=6
-align-all-nofallthru-blocks=5`, the plain programs moved aside) for the one that stayed. Logs:
M1 `~/workspaces/logs/ab-038-4*.log`, `bisect2.log`, `aligned.log`, `probe.log`.

**A first version cost regex.** `$count(items[$contains(code, /^1[0-9]$/)])`, a signature check
per item, was +1.5% (10 rounds) and +3.4% (20 rounds) against a `Document` with #4's first
commit, where `strings` and `number formatting` stayed level: `Param::symbols` and
`Param::repeat` each scanned the pattern, twice per parameter where the old code scanned it once.
One pass (`Param::piece`) brought it to -0.1%.

**Results, `0d91388` against #4's final commit.** Evaluate mode: every case within ±1.1%
(`strings`, `number formatting` and `recursion` 1.1% faster). Document mode: within ±1%, but
`path` +2.0% (99 → 101 ns, the timer's steps at that size: a probe that changed nothing on its
path moved it by as much), `sort + map` +1.5% (neutral in each step alone: -0.2% for #14, -1.2% for
#4) and `names over items` +2.0%.

**`names over items` against a `Document`, from #14.** `$sum(items.quantity)`, 1.71 → 1.74 µs:
+2.0% for `ab 0d91388 29a5e81`, +0.1% for #4. Aligned it stays (+2.3%), so it is not placement;
the aggregate makes no call, so it is not the drops of frames on a call's path; and a probe with
`Array::item`'s new bounds check reverted kept it (+0.2% against #14). Found and removed by
#21, below: the drop of the root frame.

## #21: the root frame's built-ins

**Cause.** `Frame::builtin` keeps a fresh function in the root frame for each built-in an
evaluation calls, so that a second lookup finds it. Only the frame holds it, and since #14 a
function only one holder has counts as owned (`value::owned`): at the end of every evaluation that
called a built-in, the root frame's drop took the path of a deep one, a list allocated, the
thread-local depth read and the list walked. `$sum(items.quantity)` against a `Document`, 1.7 µs,
made 3 allocations per evaluation instead of 2 (288 bytes instead of 192); 30 ns is what an
evaluation that short shows, and every evaluation calling a built-in paid it.

**How it was found.** Variant commits of #14 on the M1, `ab 0d91388 vX --mode document --case
"names over items"`, ~2 min each: without `Function`'s drop, +2.0% (no change); without `Frame`'s
drop, +0.2%; without the `Function` arm of `owned`, +0.1%; without all three, +0.1%. A variant
without the arm has every function the size of #14's but `Frame::take_held` (+68 bytes), and
comment-only commits on `0d91388` and on #14 (other layouts, `path` moved by 25 KB and 536 bytes)
kept their times (+0.0% and +1.9%): the cost followed the code. The variants pointed at the
frame's drop and at `owned`; counting allocations (a scratch crate with a counting
`GlobalAlloc`, the commit as a path dependency) showed the extra one, and a print in the frame's
drop showed it once per evaluation, on a frame without parent holding one function: the root's.

**Fix, and two that were not kept.** `evaluate` empties the root frame's bindings when nothing
else holds it, before it drops, so the frame's drop finds nothing owned. Two fixes in the frame's
drop gave `names over items` back but cost `recursion`, whose frames that drop does not touch
(17 drops per evaluation, one past the quick test): `owned` false for a built-in, a host function
or a regex, +2.4% (document) and +2.9% (evaluate); the same test in the frame's drop alone
(`owned_deep`), +1.5% to +2.9% in six runs, plain, aligned and with a comment-only commit on top,
where a comment-only commit on `7d1128b` stayed within 0.6%. Its drop glue grew 260 bytes and no
function's stack frame changed; the cause was not looked for further.

**Results, `7d1128b` (#4) against the fix, M1.** Evaluate and document modes, 10 rounds: `names
over items` -1.4% and -1.8%, every other case within ±1.6% but `path` against a `Document`,
+4.0% (101 → 105 ns), and `index in a variable`, +2.4% there. With 20 rounds on those cases:
`path` +5.0%, `index in a variable` +1.7%, `names over items` -1.8%, `recursion` +0.2%; a variant
that skips the test when the root binds nothing read `path` +3.0%. Those 4 ns are the test at the
end of every evaluation; the 30 ns it saves go to every evaluation that calls a built-in.
`recursion`'s side A read 236-238 µs in some runs and 227-229 µs in others, with the same binary:
compare it within a run, never across runs. Logs: M1 `~/workspaces/logs/v21*.log`.

## #5: walks over shared values

**What changed on the path.** The walks of `$boolean`, `$keys`, `$lookup`, `$spread`, `*`, `**`,
`=`, `$string`, `$clone`, `$distinct`, `$merge` and `$sort` count their visits and poll the
evaluation every 1,024 (`value::Visits`); the aggregates' fast paths read the clock once per
1,024 items. A condition, a predicate, `and`/`or` and `=` reach this code at every evaluation,
mostly with scalars.

**Method.** On the M1, `cargo xtask ab fd94940 <commit>`, 10 rounds, `evaluate` and `document`
modes, then an aligned run (`-align-all-functions=6 -align-all-nofallthru-blocks=5`) of the cases
that moved. Logs: M1 `~/workspaces/logs/ab-038-5*.log`, `al5.out`.

**A first version cost the conditions.** With `5c42465`, `recursion` +2.3% and +2.4%, `filter +
aggregate` +1.9% and +2.7%, `tuples` +1.4% and +1.6%; `eval_inner`'s stack frame was unchanged
(0x2d0 in both). `ecab5f3` builds no walk state for scalars: `boolean` and `=` take the evaluation
as their poll and build the visits only for an array or an object, `=`'s set of pairs is made
when first needed, and a field step on a value that is not an array skips the walk's `Result`.
Plain, that left `recursion` at +2.5% and +1.7% and `filter + aggregate` at +2.2% and +1.8%, with
`distinct items` +2.7% in evaluate mode only.

**Aligned, it is placement.** `ab fd94940 ecab5f3`, aligned, both modes: `recursion` +1.3% and
+0.5%, `filter + aggregate` +1.3% and +0.4%, `tuples` and `distinct items` within ±0.5%, `names
over items` -0.5% and -2.9% (the faster field read of the aggregate's fast path). `recursion`
never reaches a walk; its one change is a fat pointer passed to `boolean` per condition.

## #22: the size limits while appending

A field over an array compares its result's length with `max_array_length` at each item it
appends, and writing a result divides the budget left once per object (`fields_within`). On the
M1, `cargo xtask ab 3c29280 f6333f1`, 10 rounds, `evaluate` and `document` modes, with Spotlight
indexing (`mds_stores` at 50%): every case within ±1.7% in both, `names over items` +0.3% and
-0.4%, `path` +1.7% and -2.8% (opposite signs, so no aligned run). M1
`~/workspaces/logs/ab-038-22-*.log`.

## #7: the C API's caches swept at every call

Every export now drops the expressions, bindings and options its thread found once they are
freed, as it drops the documents' conversions. A first version read each table's thread-local
cache at every call: three thread-locals and three atomic loads, and a thread-local is a call on
macOS. On the M1, `cargo xtask java-compare ab` 584cf61 against 190ef58, `cases`, five rounds:
no case past the 5% mark, but the four that take under 1.3 µs read slower, `path` +2.0%
(0.201 → 0.205 µs) and +3.8% over Java objects, `index into 10,000 items` +3.1% and +1.6%,
within their spreads (1.5-4.3%); every case from 9 µs on was level or faster.

The version kept sums the three tables' counts of removals (three atomic loads) and compares
the sum with one thread-local, reading the caches only when it changed. Against 584cf61 again:
`path` +1.5% and +2.5%, `index into 10,000 items` -1.9% and -0.5%, the rest within ±3% but
`object constructor`, +3.7-7.9% here and +0.2-0.7% in the first run, its spread 6-12% in both
(the noisiest case, as on every platform). M1 `~/workspaces/logs/ab07*.log`.

## #8: the WebAssembly package's input

The Wasm half (dec0650) adds a `charCodeAt` per string and key written to a level's text (a
trailing high surrogate becomes U+FFFD), a `toJSON` lookup per level read whole, and a clone of
an `Rc` per evaluation for the registered functions. On the M1, `compare.mjs --pkg --engines
jsonata-js`, bbfa0a1 against dec0650, four processes of each alternated, each on a fresh copy
of its package, medians: every case within ±1% in `evaluate`, `evaluateJson` and
`evaluateDocument` (`index in a variable` against a `Document` reads 1.1 → 1.2 µs, the
printed decimal), jsonata-js, the control, within 1.9%. The `.wasm` grew 1.4 KB (685 KiB
gzipped either way). M1 `~/workspaces/logs/038-08/` (`m038-08.sh`).

## #10: `jlens-regress` 0.35.3 and positions by index

On the M1, `jlens-regress`'s engine benchmark built aligned with jlens's features
(`--no-default-features --features std,prohibit-unsafe`), each variant and mode in a target
directory of its own, the median of three rounds alternated (`a b c`, `c b a`, `a b c`): `a` is
`45628fb`, before #10; `b` is `46a3b29`, with #10's fixes (a loop of one character and a
backreference charge their code units, `Poll::charge`); `c` is `b` with `index-positions`.

| | `b` against `a`, no interrupt | with one | `c` against `b`, no interrupt | with one |
|---|---:|---:|---:|---:|
| geometric mean of the 20 cases | 0.0% | -0.6% | +2.8% | +0.9% |
| `captures` (`user=(\w+) id=(\d+)`) | +0.4% | -2.1% | +14.8% | +12.4% |
| `lookbehind` (`(?<=the )\w+`) | +1.2% | +2.8% | +7.8% | -1.6% |
| `alternation of words` | +0.1% | +1.6% | +5.9% | +0.1% |
| `Unicode text` (`\S+`) | -0.1% | -0.7% | +6.2% | +1.7% |
| `backreference, no match` | 0.0% | -11.4% | +2.2% | +2.3% |
| `lookahead` | +0.1% | +2.6% | +3.1% | +2.4% |

Every other case moved less than 3% either way. The charges add a subtraction and a comparison
to each loop of one character and each backreference, with an interrupt only; without one the
code is the same, and `a` and `b` read the same to within 1.5%.

Through jlens, `cargo xtask ab` on the M1 (not aligned), 10 rounds, the two regular expression
cases, medians:

| | mode | `regex` | `regex over a long text` |
|---|---|---:|---:|
| `b` against `a` | evaluate | +0.8% | +0.4% |
| | evaluate, `--timeout 60000` | +0.8% | +1.4% |
| | document | +1.4% | +0.4% |
| | document, `--timeout 60000` | -0.5% | +0.3% |
| `c` against `b` | evaluate | -0.8% | -0.9% |
| | evaluate, `--timeout 60000` | -0.1% | -0.2% |
| | document | -0.8% | -0.7% |
| | document, `--timeout 60000` | -0.3% | +0.2% |

jlens turns `index-positions` on: through jlens it costs nothing on the cases `ab` has, and it
makes ADR 0009's claim true, that no `unsafe` path runs. Its cost is in the engine alone, on
patterns that read many positions (`captures`, 28 → 33 µs). A third variant, `d`, kept pointers
and made their arithmetic safe under `prohibit-unsafe` (`wrapping_add`, `wrapping_sub`, the
difference of addresses): +4.1% and +2.1% over the engine's cases in five more rounds against
`b`, and through jlens `regex over a long text` +2.1 to +3.6%, as LLVM no longer knows the
positions stay within the text. It was dropped. M1 `~/workspaces/logs/038-10/` (`m038-10.sh`,
`m038-10d.sh`).

## #16: `$max` and `$min` as `Math.max` and `Math.min`

No case of the workload used `$max` or `$min`, so #16 added `max and min`,
`$max(items.unitPrice) - $min(items.(unitPrice * quantity))`: the aggregate path of `eval.rs` over
200 numbers, then the function over a built array of 200. `cargo xtask ab` on the M1, 10 rounds,
`c3d76b8` (before #16) against each version, with `path` and `names over items` as controls:

| `max and min` | `evaluate` | `document` | `source` |
|---|---:|---:|---:|
| `6a48c1c`: NaN checks, then the larger by `a > b` | +2.9% (19.0 → 19.6 µs) | +4.0% | +3.2% |
| `1a80664`: NaN checks, then `f64::max`, a branch for zero | -0.8% (19.1 → 18.9 µs) | -1.5% | +0.2% |

`6a48c1c` against itself read -0.2%; the controls stayed within ±0.5%, but `source` `path`
+1.8% in the second run, where nothing on its path changed. The first version's cost is about
1.5 ns per number: choosing by `a > b` is a branch on the data, which mispredicts over
unsorted prices, where `f64::max` is one instruction on AArch64 (`fmaxnm`). The NaN checks and the
zero test are branches never taken on such data. `f64::maximum`, which is `Math.max` exactly, is
still unstable (Rust 1.100). Logs: M1 `~/workspaces/logs/m038-16.log`, `m038-16b.log`. x86_64 is
in #19.

## #23: drops in turn, the depth given back on an error, the result's skipped fields

#23 changed three paths every evaluation takes: arrays, objects and frames that hold an array,
object or function drop what they hold one at a time (`drop_in_turn`), `eval_inner` restores the
depth after its node however it ends, and writing the result counts the fields it leaves out.
`cargo xtask ab f9b1d2b <commit>` on the M1, 10 rounds, `evaluate` and `document`:

| Case | `a5ef72f` `evaluate` | `document` | `b439dc7` `evaluate` | `document` |
|---|---:|---:|---:|---:|
| `path` | +2.5% | +5.7% (105 → 111 ns) | +0.8% | +1.0% |
| `index into 10,000 items` | +1.7% | +4.1% | +1.3% | +2.1% |
| `index in a variable` | +2.5% | +2.1% | +0.6% | +0.0% |
| `distinct items` | +2.1% | -1.5% | +1.0% | -1.0% |

The other cases of the first run were within ±1% (`regex` `evaluate` -3.8% in its median, -0.3%
fastest). The first version's cost on the small cases was the root frame: it holds the input, an
array or object the document holds too, and every frame holding one went through `take_held`.
`b439dc7` takes that path only for a frame that holds alone an array, object, function or parent,
or holds two (one may be held twice): a single value held elsewhere too is freed, if ever, by
what else holds it, whose drop counts its own depth. The second run measured only the five cases;
what is left is about 1 to 6 ns. Logs: M1 `~/workspaces/logs/m038-23/`. x86_64 is in #19.

## #24: `jlens-regress`, third pass

On the M1, the engine benchmark as for #10 (aligned, jlens's features with `index-positions`,
the median of three rounds alternated), `a` being `d344d00`, before #24. The first version,
`1decfab`, returned from the walk of a loop of one character the iterations that matched before
it failed (`Result` in place of `Option`): with no interrupt, where the charge is compiled out,
`lookbehind` (`(?<=the )\w+`) read 169 → 190 µs, +12% in each of nine rounds, the other cases
within 1.5%. Each change alone told it: the parser's fixes kept 169 µs, the backtracker's alone
gave 190. The stack frames hardly changed (`run_lookaround` backward 0xf0 → 0x100 bytes); the
walk's code moved. `fb32886` keeps upstream's walk, and a loop that fails before its minimum
walks again, out of line and with an interrupt only, to count the code units it read:

| | no interrupt | with one |
|---|---:|---:|
| geometric mean of the 17 cases | +0.2% | +0.1% |
| `lookbehind` | 0.0% | -0.7% |
| `Unicode text` | +2.1% | -1.4% |
| `lazy` | -0.2% | +2.1% |

Every other case moved less than 1.2%. Through jlens, `cargo xtask ab d344d00 fb32886`, 10
rounds, the two regular expression cases, medians: within -1.3% to +0.6% in `document`, with or
without `--timeout 60000`, and in `evaluate` with it; `evaluate` without it `regex` -3.3% (-1.2%
fastest), `regex over a long text` -0.2%. Logs: M1 `~/workspaces/logs/038-24/`. x86_64 is in #19.

## #31: the core's limits, fourth pass

The fixes whose effect a test cannot show, measured with the release CLI on the Ryzen, the old
binary built from `bd08224` (peak working set sampled every 5 ms, so a short spike may be missed):

| Expression | Options | Before | After |
|---|---|---:|---:|
| `[1..1000000]^(1, …)`, twenty terms | `--max-steps 1100` | 197 ms, 511 MB | 30 ms, the range's array |
| `$append([1..1000000], [1..1000000])` | `--max-array-length 1500000` | 106 ms, 122 MB | 65 ms, 52 MB |
| `$uppercase($pad('', 3000000, 'ΐ'))` | `--max-string-length 7000000` | 147 ms, 61 MB | 118 ms, 27 MB |
| `$string([$pad('', 3000000, '\u0001')])` | `--max-string-length 4000000` | 149 ms, 64 MB | 30 ms, 8 MB |
| `$encodeUrlComponent($pad('', 3000000, 'é'))` | `--max-string-length 7000000` | 71 ms, 52 MB | 40 ms, 26 MB |
| a transform deleting 5,999 of 6,000 fields | | 72 ms, 9 MB | 25 ms, 4 MB |

Several changes are on common paths (the result's JSON, the field and step fast paths, `in`,
constant filters, order-by, `$distinct`, signatures), so `cargo xtask ab bd08224 <commit>` on the
M1, 10 rounds, `evaluate` and `document`. The first commit, `c12c00d`, was within ±1% but for:

| Case | `c12c00d` `evaluate` | `document` | cause |
|---|---:|---:|---|
| `index in a variable` | +2.5% | +7.0% (427 → 457 ns) | `items_or_self` copied the predicate's numbers to count them |
| `recursion` | +3.1% | +2.3% | the code of `in` and of a range, counted, inside the operators' `match` |
| `sort + map` | +1.6% | +1.9% | the keys of a term grown as the comparisons reach them |
| `distinct items` | +0.0% | +1.3% | a visit for each item, inside the loop |

`c5bcc07` counts the numbers without the copy and puts `in` and the range out of line
(`recursion` +0.2%, `index in a variable` +0.0% and +0.9%). `sort + map` stayed at +2.5%, and
counting the comparisons a step at a time (`ad22611`) did not move it. Bisected with two commits on
a scratch branch, each against `bd08224`: the new order-by without its count, +0.9% and +1.3%; with
its count and the old allocation, +0.1% and -0.1%. Growing a few hundred keys was the cost, so
`5828fa9` allocates up to 4,096 keys of a term at once (96 KB) and grows them past that, where the
growth is a small part of the comparisons. Its full run:

| Case | `evaluate` | `document` |
|---|---:|---:|
| `sort + map` | +1.1% | +1.3% |
| `recursion` | +1.3% | +1.1% |
| `index in a variable` | +1.8% | +0.7% |
| `regex over a long text` | +1.1% | +1.0% |
| `distinct items` | +0.9% | +2.9% |

and the rest within ±1%. `b0d012e` counts the items of `$distinct` once, before its loop:
`distinct items` -0.2% and -0.6%, `sort + map` +1.3% and +1.2%. Logs: M1 `~/workspaces/logs/m038-31/`. x86_64 is in #19.

## #32: `jlens-regress`, fourth pass

The compile times a test cannot pin, with the release build of `jlens-regress` on the Ryzen, before
(`31ce201`) and after (`dbe2d8a`), each pattern at two sizes to show its growth:

| Pattern | Size | Before | After |
|---|---:|---:|---:|
| `[[\p{RGI_Emoji}×n]--[\p{Basic_Emoji}×n]]` with `v` | 232 / 456 B | 147 / 512 ms | 10 / 17 ms |
| 8,000 / 16,000 literals of 21 bytes, `\|` | 176 / 352 KB | 54 / 155 ms | 38 / 83 ms |
| `(?<=a…a)`, 20,000 / 40,000 `a` | 20 / 40 KB | 89 / 340 ms | 3.0 / 4.9 ms |
| a class of 40,000 / 80,000 characters, descending | 80 / 160 KB | 37 / 150 ms | 0.5 / 1.1 ms |
| `[[…]&&[…]]`, 5,000 / 10,000 characters each, `v` | 40 / 80 KB | 15 / 60 ms | 0.4 / 0.8 ms |
| `[\p{L}×n]` with `vi`, 500 / 1,000 operands | 2.5 / 5 KB | 74 / 150 ms | 24 / 46 ms |

A debug build, which the tests run, took 2 to 84 s on the first six at the larger size. The
`vi` case stays at ~46 µs an operand, linear: the folding of `\p{L}` itself. 254 disjunctions of
2,000 terms nested (1 MB) compile in 445 ms, as a flat disjunction of as many terms does.

The matcher changed on its path (`5e92543`), so on the M1, `cargo xtask ab 31ce201 dbe2d8a`, 10
rounds: every case within ±1.8% in `evaluate`, `document` and `source`, the two regular expression
cases within ±1.3%. The engine benchmark, aligned, default features, two rounds alternated:
without an interrupt every case within ±2.2% (`literal` reads 5 or 8 µs a process, on both sides);
with one, `lookbehind` +7.1% and +4.6%, `lookahead` +5.2% and +2.6%, `Unicode text` +2.0% and +3.8%.
Each lookaround charged its groups, none in the usual one, and each one-character loop read the
interrupted flag after its walk, which a walk that matched never sets. `e2662ac` charges a
lookaround only when it saves groups and puts a loop's failure out of line. Three rounds alternated,
with an interrupt, medians against `31ce201`:

| Case | `dbe2d8a` | `e2662ac` |
|---|---:|---:|
| `lookahead` | +3.4% | +0.1% |
| `lookbehind` | +3.2% | -0.2% |
| `Unicode text` | +2.8% | +0.5% |
| `Unicode property` | +1.3% | -0.1% |
| `lines` | +0.7% | -3.6% |

and the other seven cases within ±1.4%. Logs: M1 `~/workspaces/logs/m038-32.log` and
`m038-32b.log`. x86_64 is in #19.

## #33: the strings Java sends

`String.getBytes` writes `?` for a lone surrogate, so `Native.utf8` looks for lone surrogates in
every string and key sent to the C API, JSON texts included. The first version, c01a4ba, scanned
the chars of a text whose UTF-8 was not as long as it (any non-ASCII), and the bytes of one that
was. On the M1, `cargo xtask java-compare ab` against 4100d04, `documents` and `cases`, five rounds:
every JSON text column +5-12%, marked (a 10 MB text: 21.9 → 23.5 ms, about 0.15 ns per byte),
`regex over a long text` +35-41% in three columns (20 KB of Greek, Japanese and Portuguese), and
`distinct items` and `names over items` over Java objects +8.6% and +8.8%.

A lone surrogate always becomes a `?`, so efc2734 first looks for a `?` byte, eight bytes at a time
(a long read through a `VarHandle`, the exact zero-byte test); with none the text is sent as it is.
With some, an ASCII-length text checks the chars at those indexes, any other scans its chars. Against
4100d04 again: JSON text columns +1-3% (the 10 MB text +1.3-2.6%), `regex over a long text` within
±1.2%; marked, `$` over 1,000 items as JSON text +5.9% (B's spread 5.3%; +1.7% over 100,000 items)
and `distinct items` over Java objects +5.5%, `names over items` +5.2% unmarked. A micro-test of
eight short keys on the M1: `getBytes` 5.2 ns, `utf8` 7.0 ns, and a plain loop under 16 bytes
9.7 ns, slower, so the extra ~1.8 ns a string stays.
The C API's and the CLI's changes are off the evaluation's path, as are Python's (a `str` with a lone
surrogate only) and Wasm's (one helper call per array read). Logs: M1
`~/workspaces/logs/m038-33-ab.log` and `m038-33b-ab.log`. x86_64 is in #19.

## #18: the release measured

Measured on 2026-12-02 on the M1 at `78aa491` against v0.37.0. Thermal pressure nominal at each
step; Rust 1.100.1, Node.js 24.23.0 (24.22.3 for 0.37), OpenJDK 25.0.5.1, Python 3.14.10. New
version since 0.37: `jsonatapy` 2.3.0 (a wheel now, no build from source); jsonata-js 2.3.0,
jsonata2js 0.1.2, `jsonata2py` 0.1.3, jsonata-python 0.7.2, jsonata-java 0.9.11 and
jsonata-jvm-compiler 1.0.7 have not changed, and ran once for the row #16 added, `max and min`.
Scripts and logs: M1 `~/workspaces/logs/038-18/` (`m038-18.sh run`, 2 h 25 min unattended;
`m038-18b.sh` for the aligned runs and the bisect, `m038-18t.sh` for criterion's `transform`).

- **Natively**, `cargo xtask ab v0.37.0 HEAD`, 10 rounds, twice in each mode: every case within
  ±3.1% but the shortest. `path` +1.7 and +2.5% (`evaluate`), +7.1% in both (`document`, 99 →
  106 ns), +3.9 and +4.2% (`source`); the index into 10,000 items +2.3 to +3.7%, the index in a
  variable up to +3.1%. Faster: `names over items` −2.8 and −2.9% and `group-by` −2.4 and −2.5%
  against a `Document`, `regex` −0.4 to −2.4%. Built aligned (the plain programs moved aside),
  `path` +7.0% (`document`) and +3.3% (`evaluate`), `index in a variable` +4.7% and +2.5%: not
  the layout.
- **The bisect of `path`**, aligned, `document`, 10 rounds, v0.37.0 against eleven commits of the
  plan: +1.0% at #4's `f17f03f`, +6.0% at #21's `45e42e5`, then +5.0 to +8.0% at every later
  commit (`ecab5f3`, `f6333f1`, `bbfa0a1`, `1a80664`, `b439dc7`, `bd08224`, `b0d012e`, `4100d04`,
  `5d75c4d`). It is #21's trade, measured there (+4.0 to +5.0%, the test that empties the root
  frame, 4 ns, for the 30 ns that every evaluation calling a built-in saves); the step's spread
  is the timer's at 100 ns. Left as it is.
- **Python**, `python.py ab`, two comparisons of five rounds: `regex` against a `Document` −4.2%
  in both, marked; every other case within ±3.2% (`index in a variable` against a `Document`
  −3.2% and −2.5%).
- **WebAssembly**, `compare.mjs --pkg --engines jsonata-js`, four processes of each build
  alternated: against a `Document`, `group-by` +4.9% (54.7 → 57.3 µs, every run of 0.38 above
  every run of 0.37.0) and `max and min` +4.4% (22.9 → 23.9 µs), `tuples` +3.3%; `regex` with
  `evaluate` −4.3% (118 → 113 µs), `number formatting` against a `Document` −4.8%; the index
  cases +0.1 µs, the table's resolution; every other case within ±3%. Natively these cases are
  level or faster, so not looked into further; a candidate for 0.39. jsonata-js 2.3.0, the
  control, within ±1.6% between the two sides.
- **Java**, `cargo xtask java-compare ab`, every part, five rounds, once: marked faster, `regex`
  against a `Document` −5.0% and `recursion` from JSON text −5.8%; marked slower, the shortest:
  `$` over Java objects +8.3% (1,000 items) and +9.8% (100,000), 0.52 → 0.56 µs, and
  `items[0].name` against a `Document` +5.6% (346 → 365 ns), at least the native fixed cost
  above; not looked into further. Every other case within ±5%; the threads −0.5 to −2.5%.
- **The tables.** Natively, `bench-table`, three copies within 3.0% (`strings`): `transform` with
  `evaluate` read 223, 224 and 227 µs, where 0.37's table read 189 µs and `ab` level (+0.3 to
  +0.9%). criterion's `evaluate` alone on that case, one build after the other, twice: 0.37.0
  186.2 and 184.8 µs, HEAD 186.7 and 186.6 µs. The table takes 187 µs: the whole run, not the
  code, made it slower (each copy runs every group before it). Python: three runs of jlens and
  `jsonatapy`, one of the rest; jsonata-python within 2.1% of 0.37's column. `jsonatapy` 2.3.0
  within 6% of 2.2.17 but number formatting (+9%, +11% converted once); `python.py limits` gives
  2.2.17's answers. Java: two JVMs, the faster of each time; jsonata-java within 4% of its 0.37
  column but `distinct items` (22 → 23 µs, two digits), `path` (8.3 → 7.7 µs) and the index into
  10,000 items (151 → 138 µs).
  jsonata-jvm-compiler's `index in a variable` read 34.7 µs in both JVMs, where its column, kept
  from 0.34, reads 6.8 µs: the version has not changed, so the column stays.
- **The regular expression engine**, aligned, three runs without an interrupt and two with: the
  first run with one read `literal` 8.3 µs, the second 5.1 µs (the faster kept, as in 0.37); the
  medians within 2% of 0.37's table but `literal` (5.3 → 5.0 µs); the interrupt 3.2% over the 17
  cases (geometric mean) where it was 2.8%, `lookahead` 425 → 436 µs and `lookbehind` +11.8%.

**The checks**, on the Ryzen, on `78aa491`: `cargo xtask differential --cases 20000` (seed
1796256531864610300) and `regex-differential --cases 20000` (seed 1796256589156448700), no
difference; the robustness properties with `PROPTEST_CASES=100000` (82 in four crates) and the
schema's `recursive`, `references` and `keywords` (33), all pass. The fuzz workflow on `5d75c4d`
(run 47000819920), every target green. A first differential run found one difference (seed
1796256291050604500), a call left of `??` in tail position of a lambda: jsonata-js evaluates that
side twice, the second as a tail call; a rule of `differential.rs` and an example in
`compatibility.md` (`78aa491`).

**The sizes**, on the final code. The module, built on the Ryzen with `cargo xtask wasm`
(`gzip -9` and brotli by Python's modules): 1,923,912 bytes, 714.0 KiB gzipped (673.8 KiB for
0.37.0's published module, +6.0%), 526.7 KiB with brotli at quality 11 (496.2, +6.1%), 605 KiB
at quality 5; `jlens.global.js` 1,022 KiB gzipped (973.8, +5.0%), 722.7 KiB with brotli;
`jlens.js` 9.2 KiB gzipped; the npm package unpacks to 4.7 MB (4.4). `cargo xtask wasm` prints
716 KiB, 4 KiB under the 720 KiB budget. The WebAssembly guide's tables have these numbers. The
JAR of the seven targets, from CI's `java-jar` artifact of `5d75c4d` (run 46999772505):
12,341,127 bytes against 11,865,130 for 0.37.0 on Maven Central (+4.0%).

## #19: the release's x86_64 check, on the Ryzen

The plan changed the evaluation (#4, #5, #14, #21, #23, #31) and the C API's Java side (#33)
measuring them on the M1 alone, so on 2026-12-03 the Ryzen 7 3700X, left idle, compared `ea54243`
with 0.37.0: natively under Windows (`cargo xtask ab v0.37.0 HEAD`, 10 rounds, twice in each
mode, then twice aligned in `document` and `evaluate` mode), in Python under Linux in WSL (Python
3.14.8, `python.py ab`, five rounds, twice, the second with 400 bytes added to the environment)
and in Java under Windows (`java-compare ab`, `documents` and `cases`, five rounds). In three of
the four `evaluate` runs a busy stretch moved B's or A's medians by 8 to 38% where the fastest
rounds stayed level; those runs are read by their fastest rounds.

- **Natively**, faster: `filter + aggregate` −3.5 to −5.2% in five of the six runs (−1.7% in the
  fastest rounds of the disturbed one; −5.0 and −5.5% aligned), `recursion` −2.3 to −3.0% in
  every mode, the shipping rule −2.7 and −2.8% with `evaluate`. Slower, the shortest cases: `path` +4.8 and +5.3% against a `Document` (228 →
  240 ns), +2.1 to +4.2% in the other modes' fastest rounds; the index into 10,000 items +1.3 to
  +3.8% and the index in a variable up to +3.5%. Against a `Document` only, `names over items`
  +5.8 and +4.8% (fastest −0.2 and +2.8%) and `distinct items` +5.2 and +5.0%. No other case
  past ±3.5% in both runs of a mode, in medians or fastest rounds, but `strings` against a
  `Document`, −14% in its medians (0.37.0 bimodal: its fastest round 76.3 µs, its median 89.3;
  −1.3 and −2.0% fastest). The regex engine's items (#10, #24, #32): `regex` and `regex over a
  long text` level in every mode, within ±1.0% in the medians (+2.4% in a fastest round) but
  `regex` from a `Source` in the second run, −15%, a slow stretch of 0.37.0's (fastest +1.4%).
- **Built aligned** (the flags of [the performance page](../src/architecture/performance.md)):
  `names over items` −1.5% in both runs, so its +5% was the layout; the rest stays. Against a
  `Document`, `path` +9.5 and +10.0% (222 → 243 ns), the index into 10,000 items +4.1 and +3.4%,
  the index in a variable +4.5 and +5.2%, `distinct items` +4.2 and +4.3%; with `evaluate`,
  `path` +4.6% in both fastest rounds (565 → 591 ns), the index cases +3.1 to +5.4%, `distinct
  items` −0.1 and −1.2%.
- **The bisect**, aligned, `document`, 10 rounds, v0.37.0 against fourteen commits of the plan,
  the four cases:

  | Commit | `path` | index into 10,000 | index in a variable | `distinct items` |
  |---|---:|---:|---:|---:|
  | `29a5e81` (#14) | +1.8% | +1.7% | +2.2% | +0.6% |
  | `f17f03f` (#4) | +4.5% | −0.7% | +0.2% | +0.2% |
  | `45e42e5` (#21) | +5.9% | −1.3% | +0.8% | +0.5% |
  | `5c42465` (#5) | +7.7% | +0.0% | +1.5% | +8.8% |
  | `ecab5f3` (#5) | +6.4% | −0.1% | +0.2% | +4.8% |
  | `f6333f1` (#22) | +5.9% | −0.7% | +0.4% | +4.7% |
  | `c3d76b8` (#15) | +5.5% | −1.3% | +0.9% | +4.8% |
  | `6a48c1c` (#16) | +6.8% | −1.5% | −0.8% | +3.5% |
  | `a5ef72f` (#23) | +9.4% | +1.7% | +2.9% | +4.4% |
  | `b439dc7` (#23) | +7.7% | +4.8% | +3.5% | +5.5% |
  | `bd08224` (#30) | +7.7% | +4.9% | +4.5% | +3.6% |
  | `c12c00d` (#31) | +7.2% | +2.4% | +8.5% | +3.7% |
  | `b0d012e` (#31) | +7.7% | +3.5% | +5.5% | +4.8% |
  | `7c472ec` (#17) | +10.4% | +2.9% | +2.5% | +5.0% |

  `path`'s 21 ns are steps of 3 to 6 ns: #14, #4, #21 (the trade the M1's bisect found) and #23's
  first commit, which `b439dc7` takes back in part. The index cases move at #23, where the M1
  had `b439dc7` take back all but 1 to 2%: on x86_64 it stays at 25 to 50 ns. `distinct items`
  moves at #5, `5c42465` +8.8% and `ecab5f3` +4.8%, where the M1 read it within ±0.5% aligned:
  `is_kept` compared objects with `deep_eq` and now with `deep_eq_walk`, which counts a visit for
  each field and keeps the pairs found equal. The case's 200 objects of six fields, all distinct,
  take 120 such comparisons while the first 16 are kept, then a table by their first fields that
  compares none. Natively it is level with `evaluate` and from a `Source`.
- **In Python**, the two runs agree. Marked in both: with Python values, the index into 10,000
  items +5.4 and +6.0% and the index in a variable +5.7 and +5.8%; `distinct items` +4.3 and
  +4.7%, and against a `Document` +3.4 and +4.3% (marked in the padded run). `regex over a long
  text` +5.8 to +8.9%, unmarked: 0.37.0's spread 9 to 17%, its runs at 155 µs or at 166 µs, HEAD
  steady at 166 to 169 µs, the case 0.30 found bimodal between 160 and 170 µs in Linux LTO
  libraries. `path` +4.5% marked in the first run, +1.4% in the second; `regex` against a
  `Document` −3.0 and −3.3%; every other case within +3.2%.
- **In Java**, once, against the 5% mark (`documents` and `cases`, both JARs built on the Ryzen,
  about 45 minutes with the harness's build). On the input converted once, the shortest cases' fixed cost again: marked, `path`
  +6.2% (357 → 380 ns), `items[0].name` +5.5 and +6.4% (1,000 and 100,000 items), the index into
  10,000 items +6.9%, `$` over Java objects +5.8 and +6.1% (0.82 → 0.87 µs; +8 to +10% on the M1
  in #18); the index in a variable +4.8 and +5.0%, unmarked. As JSON text, #33's scan: +0.3 to
  +4.4% (the 10 MB text +0.9 to +1.9%, 0.06 ns a byte; the M1 had +1.3 to +2.6%), but `path`
  +6.0%, marked (31.0 → 32.9 µs on 24 KB, 0.08 ns a byte), and the index cases' 299 KB +4.1 and
  +4.2% (64 µs, more than the scan; not separated). Also marked: `distinct items` over Java
  objects +5.2% (#33's M1 run had +5.5%), `transform` over Java objects +5.1% (+4.8% as JSON
  text, +3.7% converted), and `regex over a long text` converted +6.4% (198 → 211 µs, +2.0 to
  +4.1% in its other columns), where the native and Python runs are level or bimodal; one run,
  not repeated. Faster: `filter + aggregate` −0.9 to −3.2%, the shipping rule as JSON text −3.7%.

Nothing goes to the performance page, and nothing calls for a change before the release: the
shortest cases' 20 to 50 ns are the plan's limits and drops, each a few ns and measured on the M1
when it was made, which add up to more on x86_64; `distinct items`' 0.6 µs is the count of #5's
walk; the JSON texts' share is #33's scan. Three leads for 0.39, with #18's: the fixed cost of
an evaluation on x86_64 (`b439dc7`'s share above all), `deep_eq_walk` over objects that differ
early, and Java's `regex over a long text` and `transform`, measured again before anything else.
Logs and scripts: Ryzen WSL `~/jlens-0.38-19-logs/`.

## The size budget of the `.wasm`

CI run 46203138890 failed on 7d1128b: the gzipped `.wasm` was 697,818 bytes, 1,498 over the
680 KiB budget. Built locally (the same steps, sizes a few hundred bytes apart from CI's): 6390777
gave 678 KiB, #4's 08e3036 681.8 KiB (+3 KiB: the argument matcher of signatures, the limits on
group-by, `*`, `$zip` and ranges), f17f03f and #21's 45e42e5 within 100 bytes of it. The growth is
the plan's code, not a new dependency, and 0.38 #5-#12 add more limits of the same kind: the budget
is now 720 KiB, the same headroom the raises of 0.34 and 0.36 left. #5's walks brought it to
684 KiB (built locally). #31's code brought it to 703 KiB. The final code, 716 KiB (#18).
