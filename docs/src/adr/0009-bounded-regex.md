# 0009 — Regular expressions that stop within the evaluation's limits

**Status:** Accepted; [ADR 0020](0020-own-regress-fork.md) makes the fork permanent, superseding
the plan in decision 3 to go back to `regress`

## Context

[ADR 0002](0002-regress.md) chose `regress`, a backtracking engine, and counted on the
evaluation timeout to stop pathological patterns. It does not. The evaluator checks the timeout
and the cancellation token between evaluation steps (`Evaluator::guardrails` in `eval.rs`), and a
match is a single step. Measured on 2026-10-11, in a debug build with
`jlens eval --no-input --timeout 100`, `$contains('aa…a!', /^(a+)+$/)` with n a's
ran for 1.2 s at n = 20, 9.9 s at n = 23 and 80 s at n = 26. In WebAssembly the page
freezes for that long. Untrusted expressions were the use case the 0.5 limits were built for,
and a regex literal gets through them.

What `regress` offered when this was decided (0.10.5, the version in use, and 0.12.0, the
latest):

- **No limit and no hook.** Neither the public API nor the backtracker
  (`classicalbacktrack.rs`) has a step budget, a deadline, or a callback.
- **No linear-time backend.** The optional `backend-pikevm` is not a Pike VM in the automata
  sense: it explores states depth-first on a stack, cloning each state, and never merges
  duplicates, so it is exponential on the same patterns. It also panics on an instruction
  (`Loop1CharBody`) that the optimizer emits, and it is `#[doc(hidden)]`.

Choices to make:

1. **How a match stops.** Use a linear-time engine where the pattern allows one, give each match
   a step budget, or have the engine poll the evaluation's own limits.
2. **What the error is.** The timeout's and cancellation's codes (`D1012`, `U1003`), or a new
   limit (`U1001`).
3. **How the engine change ships**, since `regress` cannot do it today.

## Decision

1. **The backtracker polls the evaluation's limits.** jlens matches through a fork of `regress`
   that takes an optional interrupt check: a callback the backtracker calls every *N* steps,
   which returns whether to stop. When it says to stop, the match returns an "interrupted"
   result instead of a match or no match.
   - A step is a unit of work that bounds everything between two checks: backtracks, and the
     instructions run between them, nested lookarounds included. The exact unit and *N* are
     settled by measurement during implementation. Targets: on the catastrophic cases, under
     1 ms between two checks in a release build; on `benches/`, under 2 % slower.
   - As implemented in `jlens-regress`: a step is a failure that sends the backtracker back to
     its stack, an iteration of a loop, or a code unit that a loop of one character walks or a
     backreference compares (0.38 #10: such a loop of 150,000 iterations at each start ran
     125 ms against a 5 ms timeout), and *N* is 1,024. Measured with
     `cargo run --release -p jlens-regress --example interrupt_cost` on 2026-10-11: on five
     catastrophic patterns, a median of 9 to 13 µs between two checks (maximum about 0.2 ms,
     scheduling noise included); on ordinary matches, within the noise of the run (±4 %, a few
     nanoseconds per call). Measured again after the rebase onto 0.12.0: the same times between
     checks, and the same noise on ordinary matches except one, a backreference that backtracks
     on every word (`(\w+)\s+\1` on prose), 10 % slower than `find_from` against 0 % on 0.10.5.
     The code paths are the same; the difference comes from how the compiler inlines the
     backtracker once the check is in. It applies only to evaluations with a timeout or a token.
   - Measured again for 0.22 (2026-10-24): the example's two sides are two copies of the
     backtracker in one binary, which the release profile (`lto = true`, `codegen-units = 1`)
     inlines and places anew on every change to the crate. A change that runs no differently on
     these patterns moved `find_from` by 4 to 7 %, and the interruptible side of one case by
     34 % when a single file was reverted. With functions and blocks aligned
     (`RUSTFLAGS="-C llvm-args=-align-all-functions=6 -C llvm-args=-align-all-nofallthru-blocks=5"`),
     which takes the placement out, two revisions measure the same within 1 %, and the check
     costs 2 to 4.5 % on ordinary matches (the anchored one is 6 % faster with it). That is the
     cost this decision accepts. The 2 % target holds at jlens's level, where `cargo xtask ab`
     measures the evaluations that match through the check (`regex` 2.7 % faster across the
     engine fixes of 0.22 item 4).
   - Measured with the engine's benchmark (0.22, `crates/jlens-regress/benches/engine.rs`), whose
     two variants are binaries of their own: in one binary, two copies of the backtracker that
     both count nothing differed by up to 16 %, so the example's comparison measured how each
     copy was inlined more than the check. The counter was a field in memory, and every step
     waited for the store of the one before: 2.5 % on average over 17 cases, 7 to 11 % on some.
     Each attempt now counts on a local copy, kept in a register and written back when the
     attempt ends or enters a lookaround: 1.7 % on average, from 4.6 % faster to 9.5 % slower.
     The check itself costs about 7 % on a backreference that backtracks one character at a
     time; the rest of the spread is register allocation, which any change to the backtracker
     redraws: a variant with the interrupt's code that counts nothing is 12.8 % slower on one
     case and 9 % faster on another. The 2 % target holds on average; the performance page
     records each case.
   - jlens passes a check only when the evaluation has a timeout or a cancellation token. Without
     either, the match runs the unchanged code path (the check is a type parameter, so the
     "no check" version compiles to the current code). As with the tracer (ADR 0004), a feature
     that is not used costs nothing.
   - Every match that user input reaches goes through it: the regex function values (`exec` and
     `next` in `regex.rs`, which `$match`, `$replace`, `$split` and `$contains`
     all use) and the regex that `$toMillis` builds from a picture (`datetime.rs`). The
     fixed internal patterns in `datetime.rs` need no check.
2. **The error is the limit that stopped it.** A match that the timeout stops fails with `D1012`,
   with the evaluation's timeout as its value. One that a cancellation stops fails with `U1003`.
   These are the codes the same limits raise between steps, so callers handle nothing new and
   there is no new option.
3. **The fork is a workspace crate, `jlens-regress`,** published on crates.io before
   `jlens-core`.
   - It is `regress` plus the interrupt API, and nothing else. The diff stays small so that it
     is easy to review and to rebase. It started from 0.10.5 and was rebased onto 0.12.0 on
     2026-10-11 for the fixes upstream made in between: JavaScript semantics (the position
     restored when backtracking out of a lazy loop, `i` case folding, nested and negated
     classes, `\x` as an identity escape, duplicate named groups), and a nesting limit in the
     parser (256 levels), which turns a pattern that overflowed the stack into a syntax error.
   - It keeps the upstream licences (MIT or Apache-2.0) and says in its README that it is a
     fork, of which version, and why.
   - jlens builds it with `regress`'s `prohibit-unsafe` and `index-positions` features, so that
     no `unsafe` path runs. `prohibit-unsafe` alone left two (0.38 #10): `uppercase` read its
     table unchecked, its `cfg!` inverted, which `regress` fixed upstream (`b1f6521`), and a
     position was a pointer whose arithmetic is `unsafe`, which `index-positions` makes an index;
     since 0.40 #56, `prohibit-unsafe` turns `index-positions` on.
     Measured on the M1: through jlens, `regex` and `regex over a long text` level or up to 1 %
     faster; in the engine's own benchmark, 2.8 % slower over its 20 cases without an
     interrupt, `captures` 15 % (`docs/notes/perf-0.38.md`).
     The workspace lint `unsafe_code = "forbid"` does not apply to it, because the upstream code
     keeps its `unsafe` blocks behind `cfg!` checks.
   - The same API is proposed upstream as an issue and a pull request at
     `ridiculousfish/regress`. The maintainer opens them. When a `regress` release offers an
     equivalent, jlens goes back to `regress` and deprecates `jlens-regress`.

No default timeout is added, in Rust, the CLI or WebAssembly. Long legitimate evaluations would
start failing, and the three would behave differently. The guides keep telling applications that
run untrusted expressions to set a timeout. With one set, a regex can no longer outlast it.

## Alternatives considered

- **A linear-time engine** (`regex` or `regex-automata`) for the patterns it can run, keeping
  `regress` for the rest. It cannot run backreferences or lookaround, so those patterns would
  still need the check. Its semantics differ from JavaScript's in ways a translation would have
  to cover: `.` and line terminators, `i` case folding, `\b` and `\w`, and captures that
  JavaScript resets on each iteration of a quantifier. It would also add Unicode tables to the
  WebAssembly package. It is worth revisiting for speed, but it does not remove the need for the
  check.
- **A separate step budget** with `U1001`, as a new limit. It would be deterministic, but it
  adds an option, it could reject legitimate matches on large inputs that the timeout allows,
  and jsonata-js has nothing like it. The timeout is already the limit for untrusted expressions.
  Tests stay deterministic with a short timeout and a pattern that would take minutes.
- **Static checks on the pattern** (nested quantifiers, star height) with a cap on the input
  length. Such checks are neither sound nor complete: `(a|a)*`, the polynomial `a*a*a*b` and
  backreferences slip through. They would also reject patterns that jsonata-js accepts.
- **Running the match elsewhere** and abandoning it at the deadline. Native threads cannot be
  killed, and the WebAssembly build is single-threaded.
- **Waiting for upstream** instead of forking. That leaves the hole open on a timeline jlens does
  not control. The fork is temporary, and it lands upstream if `regress` accepts it.
- **Copying `regress` into `jlens-core`.** That avoids a new crate, but it adds about 10,000
  lines of engine and 31,000 lines of Unicode tables to the core crate. It would also mean
  rewriting every `unsafe` block to satisfy the `forbid` lint, which makes the copy hard to sync
  with upstream.

## Consequences

- A catastrophic pattern stops within the timeout, give or take the time between two checks, in
  Rust, in the CLI (`--timeout`) and in WebAssembly. A cancellation token also stops it, from
  another thread. In WebAssembly only the timeout can, because the page's single thread is busy
  matching.
- This differs from jsonata-js, which has no timeout of its own and hangs on such a pattern.
  The compatibility page documents the difference.
- The release publishes one more crate, first: the publish order in `release.yml` and the
  release checklist in CONTRIBUTING change. `cargo deny` checks its licence like any dependency.
- Upgrading `regress` now means rebasing the fork. The fork's tests run every backtracking match
  of upstream's suite through the interrupt API as well, and the conformance baseline and
  `cargo xtask differential` guard against changes in behaviour.
- After 0.12.0, upstream added `Regex::find_from_budgeted` (commit `50bead7`, unreleased as of
  2026-10-11): a count of backtracks that ends the search with "budget exhausted". It is not an
  equivalent: a count cannot follow a deadline or a cancellation, and a search restarted with a
  new budget starts over. The upstream proposal should build on it, for example with a callback
  when the budget runs out.
- This ADR replaces ADR 0002's statement that the evaluation timeout guards against
  pathological patterns. The rest of ADR 0002 stands.
- Property tests generate patterns with nested quantifiers on inputs that cannot match, and
  check that each evaluation ends within its timeout with `D1012`.

### Follow-up: what a loop's iteration pushes (0.39 #12)

A step was a failure or a loop's iteration, whatever the iteration pushed on the backtrack stack.
A loop around many capture groups pushes four entries for each group at each iteration, so
`((()×10000)){1025}` over an empty text pushed 40 million entries, about 1 GiB, before the first
check. An iteration now counts a step for each entry the stack grew by since the iteration before.
Entries pushed and popped again between two iterations are not counted: each pop is a failure,
itself a step, and between two steps the backtracker pushes at most what the pattern holds.
Counting every push at each failure cost 6 to 11% on the engine benchmark's backtracking cases
with an interrupt; the growth at each iteration costs within 1% of its geometric mean
(`docs/notes/perf-0.39.md`). And the stack
has a limit, `MAX_BACKTRACK_STACK`, a little under 2^23 entries, checked at each iteration, the
only place where it grows past the size of the pattern. Past it a match fails whether or not it
has an interrupt: the interruptible searches return `Interrupted` without asking it, which jlens
reports as `U1001`. Without the limit, `(){100000000}` took memory until it ran out unless a
timeout or a step limit stopped it first.

A greedy loop over one character holds one entry however far it walks (up to a thousand million
characters), with an interrupt or not (0.40 #56). It walks 65,536 characters between two
questions to its interrupt, and each such chunk took an entry of its own, unseen by the limit;
counting them would have made `/^a*/` fail under a low limit only when the evaluation has a
timeout, a step limit or an audit. A chunk now extends the entry of the one before.

### Follow-up: what a failure pops, and the native stack (0.40 #26)

"Each pop is a failure" did not hold: one failure pops every entry the attempt pushed since the
entry it goes back to, and the bounds of 65,000 capture groups set outside a loop are 130,000
entries. `^a*` followed by them and `x`, over 1,024 `a`, ran 0.7 s under a step limit of 100, its
1,025 failures counted as 1,025 steps. A failure now counts a step for each entry it takes off
the stack above the depth the last iteration of a loop counted from, and lowers that depth for
an entry at or below it, so that each entry counts once, when an iteration finds it on the
stack or when a failure takes it off; the entry the failure goes back to is the failure's own
step. `/^(a+)+$/` over 18 `a` and `!` asks its interrupt 2,175 times, 1,599 before. The count is
made in `try_backtrack`, in the arms that take an entry off and go on: counting from the stack's
length before and after each failure, around the call, cost 11 to 14% on the engine
benchmark's lookahead, lookbehind and alternation cases with an interrupt, though it added only
a subtraction; in the arms, the geometric mean moves by 0.1% (`docs/notes/perf-0.40.md`).

The fork recurses on the native stack as upstream does: the parser and the walks of its tree
once or more for each level a group or class nests, a match once for each lookaround inside
another. The parser's 256 levels keep that within about 600 KiB to compile and 130 KiB to match
in a release build (x86-64), but well past the 128 KiB that the evaluator keeps free
(`jlens_core::stack::grow`), and a debug build's frames are many times larger (8.7 MiB to match
255 nested lookarounds). The guard is in the caller, so that the fork's diff does not grow:
`jlens-core` compiles a pattern, and matches one that has lookarounds, under
`stack::with_headroom`, with the stack that `regex_compile_headroom` and `regex_match_headroom`
give for how deep the pattern nests ([below](#follow-up-how-deep-a-pattern-nests-040-70)),
measured in both profiles with room for other targets. A match without lookarounds goes through
no guard, so ordinary matches cost what they did. `cargo xtask stack-check` keeps
`jlens-regress::*` among its exceptions, its reason naming the callers' guard, which a test on
threads of 192 KiB to 1 MiB checks.

### Follow-up: compiling a pattern (0.40 #64)

The interrupt covered matches alone. A literal is compiled when an evaluation first meets it, and
`\p{C}` written 50,000 times with the flags `iu`, 244 KB, compiled for 9.3 s under a timeout of
50 ms; closing each property's ranges over case took 0.18 ms, and was done again for each.

`Regex::with_flags_interruptible` asks an interrupt every `INTERRUPT_INTERVAL` steps of the
compilation: the parser counts the characters it reads, each pass of the optimizer and the emitter
the nodes they visit, and all of them the ranges and strings of classes they copy, merge or close.
Once stopped, the parser reads the end of the pattern and the passes end, so that no stage needs an
error of its own; what they built is dropped, and `Interrupted` returned. The parser, the optimizer
and the emitter share one counter behind a `&mut dyn FnMut`, not a type parameter as a match has:
the compiler is not a hot loop, and its code exists once. `jlens-core` charges a step at each
question and asks the timeout and the token, as it does for a match; a pattern stopped is not kept,
so the next evaluation compiles it again ([ADR 0018](0018-step-limit.md) says how the steps count).

Two costs that grew faster than the pattern went with it. A class is closed over case once for each
pattern that repeats it, kept up to 131,072 ranges (1 MiB) while the pattern is parsed; and the
pass that joins nested sequences moves each node once, not once for each group around it. A test
compiles 20 shapes of pattern and holds how many times each asks the interrupt, and another stops
a compilation at each of its steps.

The deepest shape was not the one #26 measured: where no group starts with a character of its own,
finding where a match may begin goes down every one, and 254 groups, each the last of 4,096
alternatives, take 760 KiB in a release build, of the 1,080 `regex_compile_headroom` gives, and
3.4 MiB in a debug one, which gave 2.7 and now gives 5.

What a compilation holds when it is stopped is freed after it, up to some 30 ms for the tree of a
pattern of 1 MB. `check_regex`, which an editor calls outside any evaluation, asks nothing.

### Follow-up: how deep a pattern nests (0.40 #70)

The stack asked for before a pattern compiled counted every `(` and `[` of its text as a level,
and before a match every `(?=` and the like. Natively that only grew the stack sooner than it
needed. On WebAssembly, where the room is asked of the JavaScript engine and nothing grows, a
pattern of some 100 groups side by side, or of 100 escaped parentheses, failed with `D1011`,
though it takes no more stack than `1 + 1`.

Both guards go by the deepest nesting now. The fork tells it, as what nests is the parser's to
say: a class nests in a class only with the `v` flag, and an escape or a group's name holds none.
`Nesting::of` reads the text once, without compiling it, and gives the groups, lookarounds and
nested classes open at once, and a bound on the alternations above any term, which the walks over
the tree recurse for too. A test holds it to the parser: around each valid pattern of V8's tests,
as many groups fit as its levels leave of the parser's 255, and one more is refused.
`Regex::lookaround_depth`, counted as the program is written, gives what a match recurses for.

WebAssembly has two stacks to keep: the module's own, in its linear memory, and the engine's,
whose frames are of other sizes. The evaluator's guard asks the engine for twice what it takes of
the first, which its own recursions keep to; the parser's do not, so a pattern's stack is counted
on each apart, in a `Headroom` of two parts. Measured in V8 with neither guard, in both of its
compilers and in some twenty shapes of pattern: up to 0.56 KiB of the engine's stack for each
level and 0.16 for each alternation, and 0.67 KiB for each level in linear memory. The guard asks
for 0.75, 0.19 and 1 KiB, and a part whatever the pattern. V8's default stack, 984 KiB, takes 250
nested groups inside 160 calls, as deep as the evaluator goes there. Where one does not fit, the
evaluation fails with `D1011`; in 0.39.0 the engine's `RangeError` went through the module without
running a destructor.

The memory a compiled pattern takes grew faster than its text in three more places. Loops of a
fixed count are unrolled, and those one within another multiplied: each body had a budget, the
pattern none, and 655 KB of them held 2.1 GB. Unrolling copies 2^16 nodes at most for a whole
pattern now, in some 5 MB, and what is past them runs as the loop it is, with the same matches. A
class keeps room for the ranges it ends with, not for those it read. And a loop clears the groups
in it with one instruction, not one for each, so it charges a step for each 16 it clears.
