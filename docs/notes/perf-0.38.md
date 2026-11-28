# Performance notes: 0.38

How the measurements of roadmap 0.38 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan in [the roadmap](../src/architecture/roadmap.md).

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
`Array::item`'s new bounds check reverted kept it (+0.2% against #14). Left to #21, which
bisects #14's parts.
