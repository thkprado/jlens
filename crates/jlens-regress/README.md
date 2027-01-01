# jlens-regress

**This is a fork of [regress](https://github.com/ridiculousfish/regress) 0.12.0** (upstream
commit `aae35de`), made for [jlens](https://github.com/thkprado/jlens), a JSONata engine. It adds
a match that can be interrupted, and searches that keep their storage.

`Regex::find_from_interruptible(text, start, interrupt)` searches like
`find_from(text, start).next()`, and calls `interrupt` every `INTERRUPT_INTERVAL` steps of the
backtracker. When `interrupt` returns `true`, the search stops and returns `Err(Interrupted)`.
jlens uses it to stop patterns that backtrack catastrophically, such as `/^(a+)+$/`, within an
evaluation's timeout or when it is cancelled. Without an interrupt, the backtracker compiles to
the upstream code. The design is in jlens's
[ADR 0009](https://github.com/thkprado/jlens/blob/main/docs/src/adr/0009-bounded-regex.md).
`Regex::find_from_counted` searches the same way and also returns the steps the search took, for a
caller of many short searches, few of which ask the interrupt.

`Regex::with_flags_interruptible(pattern, flags, interrupt)` compiles a pattern the same way: it
calls `interrupt` every `INTERRUPT_INTERVAL` characters read, nodes visited or ranges merged, and
returns `Err(Interrupted)` when it returns `true`. A pattern of 1 MB takes some 0.1 to 0.5 s to compile,
and up to some 6 s when it names large sets throughout, as `[\p{L}\p{L}…]` does.

With the `utf16` feature, `find_from_utf16_interruptible` and `find_from_ucs2_interruptible`
search `&[u16]` text the same way, as `find_from_utf16(text, start).next()` and
`find_from_ucs2(text, start).next()` do, with positions in code units. jlens itself searches
`&str` and does not build them. Since 0.35.2, the feature no longer slows the searches of `&str`
in the same build: they find where a match can start as they do without it, where they had tried
every position (up to 128 times slower on a literal that does not occur), and UTF-16 searches
find it by code units (48 to 90 % faster with a literal or a small class first). A literal is
still matched character by character there, so a search for one takes up to 30 % more than
without the feature.

`Regex::searcher(text)` gives a `Searcher`, whose `find_from(start, interrupt)` searches as
`find_from_interruptible` does and keeps the backtracker's storage for the next search of the
same text, where each `find_from_interruptible` allocates its own. jlens runs every match of a
text through one, as `$match`, `$replace` and `$split` move from one match to the next.
`Searcher::max_backtrack_stack(entries)` sets the most entries its backtrack stack holds before a
search fails, where every other search keeps `MAX_BACKTRACK_STACK`: jlens passes the limit an
application set.

Compiling and matching recurse on the caller's stack, as upstream's code does, within the
parser's limit of 256 nested levels. `Nesting::of(pattern, flags)` reads from a pattern's text how
deep compiling it goes, without compiling it: the most groups and classes one within another, and
the most alternations above a term. `Regex::lookaround_depth()` gives how deep a match goes, as
only lookarounds recurse, each within the one it is in: a pattern without any needs no more than
the matcher's own frame. Measured on x86-64 (jlens 0.40 #26, #65 and #70): compiling 253 nested
groups takes 460 to 560 KiB of stack in a release build, each with a loop or with 4,096
alternatives included, and 1.4 to 1.7 MiB in a debug one; matching 255 nested lookarounds about
130 KiB in release and 8.7 MiB in debug. On WebAssembly, up to 0.6 KiB of V8's stack for each level,
and 0.17 more for each alternation. A caller on a small thread, or one that keeps only some headroom
free, runs them on a stack large enough, as jlens does: `jlens_core::stack::with_headroom` grows the
stack (with `stacker`) by what `regex_compile_headroom` and `regex_match_headroom` give for the
pattern.

```rust
use regress::Regex;
use std::time::{Duration, Instant};

let re = Regex::new(r"^(a+)+$").unwrap();
let text = format!("{}!", "a".repeat(64));
let deadline = Instant::now() + Duration::from_millis(10);
assert!(re.find_from_interruptible(&text, 0, || Instant::now() >= deadline).is_err());
```

The library keeps upstream's name, `regress`. Everything else is regress 0.12.0, under the same
licences (MIT or Apache-2.0, see `LICENSE-MIT` and `LICENSE-APACHE`), apart from the fixes,
faster lookarounds, and the upstream commits ported below.

The fork is jlens's own and is maintained with jlens
([ADR 0020](https://github.com/thkprado/jlens/blob/main/docs/src/adr/0020-own-regress-fork.md)):
it is not rebased onto new regress versions. jlens ports upstream's fixes one commit at a time,
and keeps its own changes to the interrupt, to bugs it finds and to the engine's speed. Report every problem with this
crate at jlens, not at regress.

## Versions

Up to 0.35.0, every jlens release published this crate with its own version number, changed or
not. From then on the crate has a version of its own, raised only when its code or its manifest
changes, and published by the jlens release that follows: a jlens version with nothing new here
publishes no version of it, and jlens depends on the newest. Before 1.0, versions are read as
Cargo reads them: the patch for a fix or an addition, the minor for a break, which
`cargo semver-checks` checks against the last version on crates.io. The `pattern` feature is
outside that promise: it implements the standard library's `Pattern` trait, which only a nightly
compiler has and which changes with it, so it may change in any version. Each version's changes are
in [jlens's changelog](https://github.com/thkprado/jlens/blob/main/CHANGELOG.md), named
`jlens-regress`.

## Tested against V8

Besides upstream's tests, a corpus of V8's own answers checks the engine
([`tests/corpus`](https://github.com/thkprado/jlens/tree/main/crates/jlens-regress/tests/corpus)).
`cargo xtask regex-corpus` runs test262's `built-ins/RegExp` and `annexB/built-ins/RegExp`
tests in Node.js, recording every pattern they compile and every `exec` they call, and the
patterns and searches of this crate's own tests; then it asks V8 for its answer to each. The
corpus holds 19,615 cases from test262 commit `d53ebc8` and Node.js 24.24 (V8 13.6): 4,186
patterns that compile or not, and 15,429 searches with their match and groups. 7,609 of them
(39 %) have neither the `u` nor the `v` flag, the mode JavaScript uses by default.

`cargo test` runs every case, through `find_from_interruptible` on a `&str`. 61 cases are not
compared, because a `&str` cannot hold them: a lone surrogate in the pattern or the input, or a
match that starts or ends between the halves of a surrogate pair. 23 cases differ, each listed
with its reason in `differences.txt`. In 11, without `u` or `v`, JavaScript matches UTF-16 code
units and this crate matches characters, so `/^.$/` does not match `"𐌀"` in V8. The other 12
are V8 bugs, where this crate follows the specification: with the flags `v` and `i`, V8 does
not fold the strings of `\q{...}` for some characters or in a negated class, nor `\p{ASCII}`;
it accepts two groups of the same name that both take part in a match when one is in an
alternative of a group the other is not in; and around a group `(?-i:...)` it folds case wrongly
in places.

A differential test compares the engine with V8 beyond the corpus: `cargo xtask
regex-differential` generates patterns from the grammar of ECMAScript's regular expressions,
with Annex B's leniencies and pieces that are syntax errors, and inputs from the characters they
name, among them the letters whose case folding differs between the modes. Most patterns have
neither `u` nor `v`; V8 runs those with a character of the BMP that has no case standing in for
each character outside it, which it would match as two code units. Both engines compile each
pattern and search each input as `String.prototype.matchAll` does; whether a pattern compiles,
every match and every group must agree. jlens's `Differential` workflow runs 20,000 patterns every week. What it found is fixed
below, and recorded in the corpus by `tests/v8_differential.rs`, V8's bugs included.

A benchmark, `cargo bench --bench engine`, times 23 searches and 3 compilations, with and
without an interrupt, also in UTF-16 with the `utf16` feature and `JLENS_REGRESS_UTF16` set at
build time, and `benches/engine.mjs` times the same in V8. How to run it so that its
numbers can be compared, and the numbers, are on jlens's
[performance page](https://github.com/thkprado/jlens/blob/main/docs/src/architecture/performance.md#the-regular-expression-engine).

A lookaround no longer allocates: it runs on the backtrack stack of the match it is in, and the
matcher keeps the groups the lookarounds save, and reuses them from one lookaround to the next. On the
benchmark, `\w+(?=,)` and `(?<=the )\w+` take about half the time they took in 0.12.0 on
Windows, and 5 to 8 % less on Linux, whose allocator is faster.

## Fixed in jlens-regress

- Without the `u` or `v` flag, `\u{...}` is no longer a code point escape: as in JavaScript,
  `\u` is the letter `u` and the braces a quantifier or themselves, so `/\u{2}/` matches `"uu"`
  and `/\u{3f}/` matches `"u{3f}"`. Named groups take `\u{...}` in every mode. Found by the
  corpus above; upstream's tests ran test262's examples of the escape without their `u` flag.

Found by the differential test:

- Without `u` or `v`, case-insensitive matching follows JavaScript's Canonicalize, which takes
  the uppercase of a character, except that a non-ASCII character never maps to an ASCII one,
  and a character whose uppercase is two characters maps to itself. The table of uppercases no
  longer maps `ı` to `I`, `ſ` to `S`, or the Greek letters with ypogegrammeni, and classes and
  `\w` close over these uppercases instead of Unicode's case folding: `/[a-z]/i` and `/\w/i` no
  longer match `ſ` or the Kelvin sign.
- The `v` flag is Unicode mode: with it, as with `u`, Annex B's escapes, lone braces and octal
  escapes are syntax errors, and characters match by code point, with Unicode's case folding.
- `\b` and `\B` take no quantifier, in any mode.
- A lone surrogate written as an escape, in a loop that allows zero iterations, no longer makes
  the whole search fail: it matches nothing in a `&str`, so the loop matches it zero times.
- A lead surrogate escape followed by `\u{...}` compiles: the parser went back to after the `\u`
  when no trail surrogate followed.
- Two groups of the same name are rejected when both can take part in a match, also when they
  are in different groups at the same depth, such as `/(?<a>x)(y|(?<a>z))/`: the check told
  disjunctions apart by depth, not by group.
- With `u` and `i`, `\W` in a class leaves out the Kelvin sign and the long s, which are word
  characters in that mode.
- With `v` and `i`, complements (`\P{...}`, `\W`, `\D`, `\S`, a negated nested class) are taken
  after case folding, among the characters that fold to themselves, and the operands of `&&`,
  `--` and unions are folded before they are combined (MaybeSimpleCaseFolding).
- With `v`, `\b` in a class is the backspace, not `b`.
- `Match::named_group` gives, of groups with the same name, the one that took part in the
  match, as `Match::named_groups` does.

Found by jlens's sweep of its functions at growing sizes (`cargo xtask growth`):

- A disjunction of more than 64 terms is a balanced tree of alternations, not a chain as deep as
  its terms, which overflowed the stack of the recursive walks of the tree, and of dropping it,
  at a few thousand terms, and made optimizing it quadratic. The terms are tried in the same
  order; shorter disjunctions keep upstream's chain.

Found by jlens's examples of the flag `v`:

- A property of strings outside a class, such as `\p{RGI_Emoji}`, tries its strings longest
  first, as it does inside one: it tried them in the order of Unicode's table, so it matched the
  `👍` of `👍🏽` alone, and the first person of a family. The corpus missed it, because test262
  anchors these properties (`^\p{RGI_Emoji}+$`) and backtracking finds the longer string.

Found by outside reviews of jlens (0.35.3):

- A loop whose body matches one character counts a step toward the interrupt for each code unit
  it walks, and a backreference for each code unit of its group: each attempt of
  `/[a-z]{150000}b/` over 300,000 `a` walked 150,000 characters as one step, so the interrupt was
  asked once every 100 ms. A loop that fails before its minimum counts the code units of the
  iterations that matched, and one more, walked again to count them: only then, so that the walk
  itself stays as upstream's (returning the count from the walk made `(?<=the )\w+` 12% slower,
  with no interrupt).
- A backreference to a name that several groups share becomes a backreference to each group,
  and a pattern whose backreferences so become more than 10,000 is rejected (`Named
  backreference limit exceeded`): 3,000 groups of one name and 3,000 backreferences to it made
  9 million backreferences, in seconds.
- In `\u{...}`, the parser stops at the first character that is neither a hexadecimal digit nor
  `}`: it read to the end of the pattern before it failed, so each `(?<\u{` of a pattern read the
  rest of it.
- With `v`, a reserved double punctuator is the same character twice, so `[.,]` compiles; `&&`
  takes no third `&` (`[a&&&]`); and `[` and `]` are syntax characters in `\q{...}`
  (`[\q{[a]}]`), as in V8.
- Named groups are checked for duplicates in one pass, each against the last group of its name,
  and the pass fails on the nesting limit: it compared every pair of groups of a name, before
  the parser met the limit, and 2,000 groups in a pattern of 16 KB took most of a second.
- An escape's digits are hexadecimal digits only: `\u{+41}` and `\u+041` read as `A`, as Rust's
  `from_str_radix` takes a leading `+`.
- `NamedGroups`' length counts a name given to several groups once, as the iterator returns it.
- With the `utf16` feature, a literal start is searched for by its first 16 code units: the
  search compared the whole literal at each position that began like it.
- A disjunction keeps upstream's chain of alternations only while the chains it nests in leave
  the tree at most 256 alternations deep; past that, it is a balanced tree too: 254 disjunctions
  of 64 terms, nested (33 KB), made a tree 16,000 alternations deep, which overflowed the stack
  of Wasm. The optimizer tells whether a node holds a capture group from what its children told,
  where it walked the subtree of each node: such a pattern took a second to compile in a debug
  build, and one of 1 MB took 31 s.
- With `utf16` and `u`, a backreference never ends inside a surrogate pair, nor starts inside one
  in a lookbehind: `/(\uD83D)\1/u` matched the high half of a pair, and a loop after it then
  stepped back over the whole pair, past its minimum, which panicked.
- In a lookbehind, a string of a class of `v` that takes several instructions (with `i`, or a lone
  surrogate, or any string under `utf16`) reads them backwards: `[\q{ab}]` with `vi` matched
  `ba` and not `ab`. A group's name goes with its number: the groups of a lookbehind are emitted
  in reverse, and in `(?<=(?<a>x)(?<b>y))` the names went to each other's groups.
- Under an interrupt, a loop whose body matches one character counts its steps at least every
  65,536 iterations as it walks: `/^\p{L}{300000}/u` walked 600,000 characters, and `\p{L}*` the
  whole text, before the interrupt was asked. A literal of more than 15 bytes counts a step for
  each when it fits in the text left (a literal of 200,000 bytes was compared at each position
  as one step), and a lookaround a step for each group it saves (10,000 groups saved and
  restored at each attempt counted nothing). A backreference counts only what it may read: a
  group longer than the text left fails at once, and `/^(.+)\1$/` over 10,000 `a` counted
  50 million steps for 12.5 million compared.
- The lookarounds of a pattern may save at most 2^20 groups at once, or the pattern is rejected
  (`Lookaround group limit exceeded`): each saves the groups it holds while those it is in hold
  theirs, and 250 of them nested around 65,000 groups saved 520 MB on an empty text.
- A pattern compiles in time linear in its length. The properties of strings and the `\q{...}`
  of a pattern make at most 100,000 strings, or it is rejected (`Class string limit exceeded`):
  each `\p{RGI_Emoji}` makes 3,600. A class set's intersections and subtractions look its
  strings up in sorted order, where they compared each with each (`[[\p{RGI_Emoji}…]--[…]]`, 232
  bytes, took 150 ms), and a string given twice is tried once. Out-of-line literals reuse an
  equal literal found in a map, where each searched the whole buffer; a lookbehind merges its
  literal from the end, where each character copied the bytes merged so far (`(?<=a{40000})`
  written out took 340 ms). A class sorts and merges its characters once, at its end, where each
  was inserted into a sorted vector (40,000 characters in descending order took 150 ms); sets of
  code points are joined and intersected by walking both once; and case folding collects its
  characters before it makes a set, the characters that fold computed once.

Found by outside reviews of jlens (0.35.4):

- With `utf16`, a backreference keeps surrogate pairs whole without `u` too, as `find_from_utf16`
  steps over whole pairs in any mode: `(\uD800)a\1` matched the high half of a pair, and
  `(\uD800)a\1.*z` then stepped back past the start of the text, a panic in a debug build and
  undefined behaviour in release with the default features.
- `Regex::from_unicode` rejects a value past U+10FFFF (`Invalid code point`): `u32::MAX` in a
  negated class wrapped around and corrupted the set in a release build.
- A loop's iteration counts a step for each entry it adds to the backtrack stack: it counted one
  step whatever its body pushed, and `((()×10000)){1025}` over `""` pushed 40 million entries
  (~1 GiB) before it first asked the interrupt. The stack holds at most `MAX_BACKTRACK_STACK`
  entries, a little under 2^23, with an interrupt or without: past it, the interruptible
  searches return `Interrupted` without asking their interrupt, and the others find no match.
  `(){100000000}` grew the stack until memory ran out. A `Searcher` takes another limit
  (`max_backtrack_stack`), for longer texts or smaller hosts.
- Class set expressions and unrolled loops compile in proportion to the pattern. A class set
  gathers its operands' code points and merges them with the set's when they outnumber its
  intervals, and at `]`; it keeps a string of one code point with its code points and removes
  strings at `]`: each `\d` of `[[10,000 characters]\d×20,000]` merged the whole set again
  (503 ms), and each `--[b]` of `[[\p{RGI_Emoji}×25]--[b]×2000]` scanned 90,000 strings again
  (174 ms). Unrolling a loop counts a bracket's intervals and a sequence's bytes, where a bracket
  counted as one: four loops `{5}` nested around a bracket of 30,720 characters copied it 625
  times, 274 MiB. Brackets alike are stored once, where each `\p{L}` of a pattern stored its
  intervals. The optimizer's passes report what they change, so that another round unrolls a
  loop whose inner loop a pass removed; it runs only then, as a second round for every pattern
  made compiling 40% slower.
- A lookaround runs on the backtrack stack of the match it is in, above an `Exhausted` of its
  own, so the stack's limit counts the entries of every attempt live, and nested lookarounds
  keep no stack apart: each ran on a stack of its own, checked against the limit alone and kept
  at its largest in the searcher's storage, so up to 255 nested ones held as many times the
  limit, and ten over 100,000 characters held 682 MiB where one held 165 MiB. A lookaround that
  passes the limit stops the match without an interrupt too: the match went on, and a
  catastrophic pattern after the lookaround backtracked for minutes before the search failed.
- `Matches` (from `find_iter` and the like) is fused: after `None`, `next` returns `None` at
  once, where it searched again from the same position, and in a debug build panicked on a
  group the stack's limit had left set. `split` with the `pattern` feature called it twice.

Found by the outside review of jlens's `ab70df7` (0.35.5):

- A failure counts a step for each entry it takes off the backtrack stack that no iteration of
  a loop counted, and the next iteration counts from the depth the failure left: a failure
  counted one step whatever it popped, and `^a*` followed by 65,000 empty groups and `x`, over
  1,024 `a`, popped 130,000 entries at each of its 1,025 failures, 0.7 s before its interrupt
  was first asked. `/^(a+)+$/` over 18 `a` and `!` asks its interrupt 2,175 times, 1,599
  before.

Found by the outside review of jlens's `c1b1996` (0.35.5):

- Compiling holds memory in proportion to the pattern. A class with the `u` flag merges its
  properties' ranges as it reads them, as one with `v` did: `[\p{C}…]`, `\p{C}` written 50,000
  times in 250 KB, held 653 MB until its `]`. A class of many ranges that a pattern writes again
  is held once (50,000 `\p{C}` outside a class: 398 MB, 7 now), and different ones hold at most
  2^23 ranges, 64 MiB, past which the pattern fails with `Character class limit exceeded`; V8
  compiles 10,000 different classes with a `\p{C}` and refuses 14,000. The named groups share the
  paths of the groups around them (65,000 names below 254 groups: 268 MB, 15 now), and a pattern
  past 65,535 groups fails at the first one more. `tests/compile_memory.rs` counts the bytes.
- A greedy loop over one character takes the same entries of the backtrack stack with an
  interrupt as without one, one for each thousand million iterations: it took one more each
  65,536, to ask the interrupt. It looks at the stack's limit when it takes another.
- `prohibit-unsafe` turns `index-positions` on: alone, it left the arithmetic of positions as
  pointers, which is `unsafe`.
- Compiling can be interrupted (`with_flags_interruptible`), and takes time in proportion to the
  pattern. A class or a property is closed over case once for each pattern that repeats it
  (`\p{C}` 50,000 times with `iu`: 6.5 s, 0.2 now), in one walk over the table of foldings
  (`/\p{L}+/iu`: 164 µs, 30 now); and the pass that joins nested sequences moves each node once,
  where it had moved it once for each group around it (250 groups around 1 MB: 984 ms, 81 now).
  The programs are the same.

Found by the outside review of jlens's `ba442a4` (0.35.5):

- Unrolling loops adds at most 2^16 nodes to a whole pattern; past them a loop runs as a loop. Each
  loop had a budget of its own, so that `(?:(?:(?:.........){5}){5}){5}`, 30 characters, made
  1,281 nodes: written over 655 KB, it held 2,152 MB and compiled for 3.5 s, 39 MB and 0.14 s now.
- A class gives back the room of the ranges that merged: `[\p{C}\P{C}]`, which matches everything
  with a few ranges, kept room for the 1,480 it had read, 998 MB over a pattern of 1 MB, 14 now.
- A loop clears the groups in it with one instruction, where it had one for each group, written
  again for each loop around them (65,535 groups within 253 loops: 409 MB, 16 now), and counts a
  step for each 16 groups it clears.
- The matches of a pattern share the names of its groups (`Match::named_groups`), which each match
  had copied.
- `Nesting` and `Regex::lookaround_depth` give what a caller needs to run a pattern on a stack large
  enough. `tests/corpus.rs` holds `Nesting` to the parser: around each pattern of V8's tests, as many
  groups fit as it says.

Found by the same review (0.35.6):

- With `iv`, the complement of a nested class (`[^…]`) or of a class escape (`\S`, `\P{L}`) counts the
  ranges it merges, some 1,400, where it counted none: 1 MB of `[^` nested 250 deep compiled for 1.1 s
  and asked its interrupt 2,072 times, 52,723 now. A class escape's is taken once for each pattern
  that repeats it (`[\S]` written over 1 MB: 1.2 s, 0.5 now). The programs are the same.

## Ported from upstream

Last upstream commit reviewed: `e4f8172` (2026-12-31, unreleased after 0.12.0).

jlens reviews upstream's new commits when `regress` publishes a release, and otherwise once per
jlens minor version. Each commit is ported or skipped with its reason in the table below. A port
is a jlens commit named `jlens-regress: <upstream subject>`, which names the upstream commit and
brings the tests upstream added for it; the corpus, the tests with the `utf16` feature
(`cargo test -p jlens-regress --features utf16 --lib --test tests --test interrupt`, and `--doc`) and the benchmark
run on it, as ADR 0020 says. A port that changes the code raises the version, as above; a review that only
skips commits changes this README, which ships with the next version.

| Upstream commit | Subject | Ported? |
|---|---|---|
| `f830464` | Bump taiki-e/install-action from 2.86.3 to 2.86.5 | Skipped: upstream's CI; jlens's CI tests this crate |
| `a879f89` | Bump taiki-e/install-action from 2.86.5 to 2.87.3 | Skipped: upstream's CI |
| `50bead7` | Add an optional backtracking budget | Skipped: `find_from_budgeted`, a feature jlens does not need (the interrupt follows a deadline and a cancellation, ADR 0009) |
| `9b82b9e` | Drop the u64::MAX sentinel check in charge_backtrack | Skipped: budget code |
| `a4c1b83` | Merge two impl blocks | Skipped: budget code |
| `c9c2bad` | Bump taiki-e/install-action from 2.87.3 to 2.87.8 | Skipped: upstream's CI |
| `771e6c8` | Bump taiki-e/install-action from 2.87.8 to 2.87.11 | Skipped: upstream's CI |
| `0328ab6` | Bump taiki-e/install-action from 2.87.11 to 2.87.27 | Skipped: upstream's CI |
| `9247c44` | Keep the first operand before a single & in a class set | Ported |
| `e182704` | Correct negated class sets that contain strings | Ported |
| `b1bda4d` | Clarify and improve test coverage of may_contain_strings | Ported |
| `2d80955` | Fold case before inverting a nested class set | Ported |
| `7cff490` | Match backreferences to duplicate named groups | Ported |
| `6f6ff20` | Restore Match doc comment and derive Debug for BudgetedMatch | Skipped: budget code |
| `c4c3e66` | Abort the entire match after backtracking budget exhaustion | Skipped: budget code |
| `941e2d8` | Fix a hang in certain nested loops | Ported |
| `b00b68b` | Fix some clipplies | Ported |
| `6afa770` | Store backtrack-stack IPs as u32 | Ported: a refactoring of the backtracker, kept to make later ports cheap; no change in speed beyond noise |
| `452f230` | Save capture group state when exiting a group | Ported. A correctness fix that costs speed: `(\w+)\s+\1` over prose is about 15 % slower |
| `e99bee9` | Simplify re-entering a non-greedy loop | Ported: as `6afa770` |
| `1acdb5d` | Backtracking: make loops and groups into boxed slices | Ported: as `6afa770`, without its hunk in the budget code |
| `4f2bfeb` | CI: install cross via cargo instead of taiki-e/install-action | Skipped: upstream's CI |
| `542243a` | Search UTF-16 input with start predicates | Ported in 0.35.2, without the budget functions: with the `utf16` feature, a search of `&str` had no start predicate, and a crate that turned the feature on for UTF-16 searches made its `&str` searches up to 128 times slower; its test helper takes `ff74244`'s `emit` |
| `3e43472` | Stop UTF-16 unit search when the backtrack budget runs out | Ported in 0.35.2: the search stops when the interrupt stopped the match, where upstream stops when the budget runs out |
| `c57833c` | Clarify UTF16 unit-searching roles | Ported in 0.35.2 |
| `851f87b` | Simplify UTF-16 prefix searching | Ported in 0.35.2 |
| `9dcb326` | Fold Unicode-set operands before set operations and complements | Tests ported, and they pass: the differential test had already fixed this here, with the complements taken after folding (see below) |
| `99fc291` | Extend icase Unicode-set operand tests | Ported |
| `f04f3a8` | Add anchored UTF-16 and UCS-2 matching APIs | Skipped: `match_at_utf16` and `match_at_ucs2`, a feature jlens does not need |
| `c81c327` | Fix clippy::manual_map in BacktrackExecutor::match_at | Skipped: on `f04f3a8` |
| `adcfb90` | Start UTF-16 matches at the start of a surrogate pair | Ported, for `find_from_utf16`: without the hunks on `f04f3a8`, and its tests as searches; its hunk on `542243a` with 0.35.2. jlens does not build this code; `cargo test -p jlens-regress --features utf16 --test tests` runs it |
| `49bd5bf` | Add budgeted UTF-16 and UCS-2 searches | Skipped: budget code. `find_from_utf16_interruptible` and `find_from_ucs2_interruptible` give these searches jlens's interrupt instead |
| `da5fa13` | Match budgeted searches' start handling to their iterators | Skipped: budget code |
| `1dd717d` | Check UCS-2 budgeted searches against their iterator | Skipped: budget code |
| `6517285` | Use Unicode mode for the v flag | Tests ported, and they pass: `Regex::from_unicode` here already set `unicode` with `unicode_sets` (see above), and it is the only caller of `try_parse` |
| `95c0404` | Keep the u and v flags separate in the compiled regex | Skipped: it moves `6517285`'s flag into a check, matching unchanged; jlens reads no flag back from a compiled regex |
| `1395834` | Mark the Pattern impl as unsafe | Ported. The `pattern` feature needs a nightly compiler; jlens does not build it |
| `5cf8554` | pattern: fix RegexSearcher's steps and remove ReverseSearcher | Ported: under the `pattern` feature, `str::rfind`, `str::rsplit` and the other searches from the end no longer take a `&Regex` |
| `1ff2853` | Backtracking: Make SetCaptureGroup only set begin or end | Ported, without its hunk in the budget code. `GroupData::reset`, which only the PikeVM calls since, is built only with it |
| `9209939` | Backtracking: split loop undo by how the loop was entered | Ported. `core::hint::cold_path` is not stable in Rust 1.88, jlens's `rust-version`: here, and in the later ports that use it, it is the fork's own `util::cold_path`, an empty `#[cold]` function |
| `2f61cc7` | Backtracking: store an entering flag in EnterNonGreedyLoop | Ported |
| `21f12f3` | Parse an overflowing quantifier max as unbounded | Ported, with the fork's `unicode` flag where upstream reads `95c0404`'s |
| `e84e9d8` | Backtracking: make non-greedy 1-char loops lazy | Ported: `<.*?>` no longer walks to the end of the line at each attempt. Each further iteration is a backtrack, which counts toward the interrupt; `tests/interrupt.rs` checks it |
| `7ac9163` | Backtracking: shrink 1-char loop entries | Ported; the `Searcher`'s backtracker holds the new table of loops too |
| `d7f6948` | Store long literal byte sequences out-of-line | Ported |
| `263bd42` | Remove in_lookbehind from emit.rs | Ported |
| `08b569d` | emit: fix the no_std build | Ported |
| `ff74244` | emit: return an Error if the regex is too large | Ported, without its hunks in tests of `f04f3a8` and `542243a`, which the fork skipped. `backends::emit`, hidden from the documentation, returns a `Result` |
| `c362d5a` | Insn: narrow byte sequence and bracket operands | Ported |
| `f0972db` | Insn: pack CharSet into 16 bytes | Ported |
| `b57a4dd` | Insn: store the ASCII bracket bitmap in 15 bytes | Ported |
| `82626d2` | Backtracking: inline run_loop | Ported |
| `1eaf2f2` | Insn: store loop bounds as u32 inline, large ones out-of-line | Ported; `LoopAgain` keeps counting toward the interrupt before it runs the loop |
| `78d3d0a` | Insn: assert that instructions are 16 bytes | Ported; they are on `wasm32` too |
| `a103e90` | Insn: store small brackets as inline ranges | Ported |
| `371ab39` | Insn: replace Char with CodePointRange | Ported. It replaces the fork's fix for a lone surrogate in a loop (above): a range of code points never matches a surrogate in a `&str`, so such a loop that allows zero iterations matches it zero times, as the fix made it, and upstream now behaves the same |
| `b1f6521` | Fix inverted prohibit-unsafe cfg in uppercase() | Ported: jlens builds with `prohibit-unsafe`, and the build that prohibits `unsafe` read the table of upper cases unchecked |
| `97a01f6` | Support non-unicode canonicalization | Ported: its table of upper cases leaves out what the fork's had since the differential test (see above), and the characters above U+FFFF, which the fork's still related without `u`: `/𐐀/i` matched `𐐨`. The generator of the tables is not in the fork |
| `7a8808d` | Rename the uppercase table and functions after legacy Canonicalize | Skipped: a rename |
| `0d4e344` | Improve UTF-16 code unit test coverage | Skipped: tests of patterns given in code units, half of them ignored upstream |
| `8b6a3c8` | Test raw u16 input through the shared test configs | Skipped: `0d4e344`'s tests on another harness |
| `9e28d4d` | Scan for capture groups in a single loop | Skipped: a refactoring of the parser, which reads the same groups |
| `eb0398a` | Reject pattern values above U+10FFFF | Skipped: fixed here in 0.35.4 (see above), with another message |
| `8709be8` | Add Regex::match_at | Skipped: a feature jlens does not need |
| `06849c9` | Parse \u{...} as a code point escape only with u | Skipped: the corpus had already fixed this here |
| `4eb030c` | Reject quantifiers on \b and \B | Skipped: the differential test had already fixed this here |
| `531b9e4` | Fold /i classes by the legacy Canonicalize without u | Test ported, and it passes: the differential test had already fixed this here |
| `ebeea6d` | Fold \w before inverting it for [\W] under /iu | Test ported, and it passes: as `531b9e4` |
| `445dc5f` | Document that the u flag is no longer assumed | Skipped: upstream's documentation |
| `1b92fc1` | Keep a \u escape that follows an unpaired high surrogate | Skipped: the differential test had already fixed this here |
| `53d4281` | Don't let a backreference split a surrogate pair | Skipped: fixed here in 0.35.3 and 0.35.4, without `u` too (see above) |
| `4107e69` | Look past assertions and optional prefixes for the start predicate | Ported: a search for `\bstatus\b`, `^x` with `m` or `-?\d+` looks for the first bytes that may start a match, where it tried every position. Each node the walk visits counts, as those it visited before; with `utf16`, the fork's literals are still searched for whole, where upstream takes their first byte |
| `f60b126` | Walk alternation chains in the start predicate instead of recursing | Ported, and extended: more than 64 terms are a balanced tree here (see above), whose left arms are walked too, so that 254 nested groups of 4,096 alternatives take 490 KiB of stack to compile where they took 820. Each alternation still counts as a node visited |
| `eb4509e` | Improve start predicates test | Ported: with `utf16`, the test asks for whole literals, as without it |
| `a0dceab` | Simplify the alternation walk in compute_first | Ported, for the walk above |
| `fd78435` | Drop the Insn from the missing-SCM panic message | Skipped: the text of a panic that no pattern reaches |
| `fc050e0` | Match a standalone property of strings longest first | Test ported, and it passes: the examples of the flag `v` had already fixed this here (see above) |
| `5fc0b74` | Write generated code points in hex | Skipped: upstream's generator of the tables |
| `f1f9f5e` | Fix off-by-one error in FoldRange length checks | Skipped: a check of the generator, harmless as upstream says |
| `546f66f` | Build RGI_Emoji from its parts | Skipped for now: a refactoring for upstream's size, which changes no match. jlens takes it as a whole, when its WebAssembly module needs the room |
| `c1efca3` | Give CodePointRange four client bits | Skipped for now, as `546f66f` |
| `feca3a4` | Store emoji strings as sequences of code point sets | Skipped for now, as `546f66f` |
| `2ea18bf` | Name the type of a string of code points | Skipped for now, as `546f66f` |
| `a6b4a81` | Look up string properties directly by name | Skipped for now, as `546f66f` |
| `d6ebd9a` | Test each property of strings by name | Its handwritten test ported; the 3,953 generated ones pass here and come with the tables that they check |
| `505253a`, `4ff859f`, `08dead7` | Pack the Unicode property tables, their names and their aliases | Skipped for now, as `546f66f` |
| `1f2c660`, `de54c13`, `8c29100`, `8c9a0a9`, `e5d1144` | Track alternatives with a stack; share the optimizer's walk; unfold in order; sort class strings with an unstable sort; make string sets in a function | Skipped for now, as `546f66f` |
| `964ffa8` | Read hex escapes directly from the pattern | Tests ported, and they pass: `\u{+41}` was an error here already |
| `0ad8bdf`, `a08afbc` | Parse class set ranges in one place; normalize string operands before class set operations | Tests ported, and they pass: a string of one code point has been kept with the code points here since the differential test, and folded with them (see above) |
| `51d5263`, `85e00f2`, `17d427b`, `70b45ce` | Simplify prefix checks, capture names and named captures, without `hashbrown` | Tests ported; the rest skipped for now, as `546f66f` |
| `675aae0`, `ba320d9`, `170768f`, `fe92ad9`, `a22ae9e`, `ca0e955`, `c88bbc2` | Compute start predicates in one walk; share the parsing of class escapes, of groups and of quantifiers, and one UTF-8 decoder | Tests ported; the rest skipped for now, as `546f66f` |
| `50fc59b`, `fcca74a`, `9ad8d98` | Share one parser and one matcher; decode unions of properties in one pass | Skipped for now, as `546f66f` |
| `c325e65` | Fix parsing of v-mode classes | Tests ported, and they pass: the differential test had already fixed `[\b]`, `[,;]`, `&&&` and the unescaped brackets here |
| `618e20d` | Skip cloning empty group names on successful matches | Skipped: the matches of a regex share its names here, and one without names has none to share |
| `1b4bbbf`, `a4b8839` | Reuse the backtracking stack across lookarounds and allocate it lazily; drop redundant bounds checks when backtracking | Test ported, and it passes: lookarounds share the stack here too, whose limit counts its entries. What is left of both is speed, to be measured with `546f66f` |
| `e633899` | Add Regex::is_match without building a Match | Skipped for now: a feature, which `$contains` could use, to be measured with `546f66f` |
| `e0f12fd` | Map capture group names by group index in lookbehinds | Tests ported, and they pass: each name was at its group's index here already |
| `61e8eed` | Expand properties of strings only when needed | Skipped for now, as `546f66f`: `\P{RGI_Emoji}` is an error here too |
| `8451a8b` | Fix case-insensitive negated Unicode properties in v mode | Tests ported, and they pass: the differential test had already fixed this here |
| `6c0f9f3`, `e4f8172` | Remove an accidentally checked-in file; update stale documentation | Skipped: upstream's documentation |

The upstream README follows.

---

# regress - REGex in Rust with EcmaScript Syntax

oh no why

## Introduction

regress is a backtracking regular expression engine implemented in Rust, which targets JavaScript regular expression syntax. See [the crate documentation](https://docs.rs/regress) for more.

It's fast, Unicode-aware, has few dependencies, and has a big test suite. It makes fewer guarantees than the `regex` crate but it enables more syntactic features, such as backreferences and lookaround assertions.

## Syntax

regress targets the EcmaScript 2018 standard regexp syntax, including support for gnarly cases such as variable-width lookbehind assertions containing capture groups. Note that subsequent standard have mostly left regexp syntax untouched, with a few exceptions such as the 'v' flag, which is supported.

### That darn 'u' flag

You will be sad to learn that JavaScript does not use UTF-8.

Originally JavaScript was designed for UCS-2, with 16-bit characters. Later UCS-2 was supplanted with UTF-16; however this was not automatic for regexps, but instead required opt-in for each regexp, with the 'u' flag. For example, the grinning face emoji U+1F600 is represented in a JavaScript string as a surrogate pair U+D83D and U+DE00. In a regexp without the 'u' flag, these surrogate pairs are matched as distinct characters:

    const s = "😀";
    const re = /./;
    const m = s.match(re);
    console.log(m); // returns \uD83D, high surrogate

This behavior is almost never desired but is required by the ES spec. It's also super-awkward to express in Rust, which uses UTF-8 extensively. See below for how regress handles this.

The 'u' flag doesn't just modify character sets; it _also_ affects other behaviors such as how case-insensitive matching works, and (most bizarrely) the behavior of backreferences like \2. For example, in non-Unicode mode, \2 is a backreference if there are at least two capture groups; otherwise it is an octal escape (!).

regress mostly ignores the 'u' flag for character decoding - that's instead given by the call site (see below). regress attempts to implement the other behaviors faithfully.

### Character sets

tl;dr use UTF-8 (or ASCII) input and the 'u' flag, unless you are implementing a JavaScript engine and care about strict conformance.

To support JavaScript pre-Unicode semantics, regress supports multiple input forms on the `Regex` object. These are:

- **UTF-8**. The default (unsuffixed) form. Input is `&str`. This always decodes whole characters from the input string.
- **ASCII**. Use the `*_ascii` family of functions on `Regex` if you know your input is ASCII. Input is still `&str`.
- **UTF-16**. Use the `*_utf16` family of functions. Input is `&[u16]`. Characters are always decoded as UTF-16.
- **UCS-2**. OG JavaScript. Use `*_ucs2` functions. Input is `&[u16]`. Surrogate pairs are split freely. Only use if you want to implement strict JS semantics.

Both the UTF-16 and UCS-2 forms require the Rust feature 'utf16' to be enabled. It is off by default.

### Fun Tools

The `regress-tool` binary can be used for some fun.

You can see how things get compiled with the `dump-phases` cli flag:

    > cargo run 'x{3,4}' 'i' --dump-phases

You can run a little benchmark too, for example:

    > cargo run --release -- 'abcd' --flags 'i' --bench ~/3200.txt
