//! jlens-regress: matches that an interrupt stops.

use regress::{INTERRUPT_INTERVAL, Interrupted, MAX_BACKTRACK_STACK, Regex};
use std::cell::Cell;

/// `n` a's followed by `!`: the patterns below backtrack catastrophically on it.
fn catastrophic_text(n: usize) -> String {
    format!("{}!", "a".repeat(n))
}

/// Runs `find_from_interruptible` with an interrupt that stops at its `stop_at`-th call, and
/// returns the result with the number of calls.
fn run(
    pattern: &str,
    text: &str,
    stop_at: u32,
) -> (Result<Option<regress::Match>, Interrupted>, u32) {
    run_with_flags(pattern, "", text, stop_at)
}

/// `run` with `flags`.
fn run_with_flags(
    pattern: &str,
    flags: &str,
    text: &str,
    stop_at: u32,
) -> (Result<Option<regress::Match>, Interrupted>, u32) {
    let re = Regex::with_flags(pattern, flags).unwrap();
    let calls = Cell::new(0);
    let result = re.find_from_interruptible(text, 0, || {
        calls.set(calls.get() + 1);
        calls.get() >= stop_at
    });
    (result, calls.get())
}

#[test]
fn nested_quantifiers_stop() {
    for pattern in [
        r"^(a+)+$",
        r"(a|aa)+$",
        r"^(a|a)*$",
        r"^(\w+\s?)*$",
        r"(a*)*b",
        r"^(a+?)+?$",
        r"(?:a*?)*?b",
    ] {
        let (result, calls) = run(pattern, &catastrophic_text(64), 3);
        assert_eq!(result.unwrap_err(), Interrupted, "{pattern}");
        assert_eq!(calls, 3, "{pattern}");
    }
}

/// Compiling asks the interrupt in proportion to its work, whatever the work is, and the same
/// number of times each time. The counts change only on purpose: jlens charges them as steps.
#[test]
#[cfg(not(feature = "utf16"))]
fn compiling_asks_the_interrupt() {
    // A class with a property and two characters of its own, `n` of them.
    let classes = |n: u32| -> String {
        let c = |c: u32| char::from_u32(c).unwrap();
        (0..n)
            .map(|i| format!(r"[\p{{C}}{}{}]", c(0x4e00 + i), c(0x20000 + i)))
            .collect()
    };
    let nested = |body: &str| format!("{}{body}{}", "(?:".repeat(200), "x)".repeat(200));
    let cases: Vec<(&str, String, &str, u32)> = vec![
        ("characters", "a".repeat(10_000), "", 107),
        ("characters", "a".repeat(10_000), "i", 126),
        ("nodes", "a.".repeat(5_000), "", 126),
        ("nested groups", nested(&"a.".repeat(5_000)), "", 142),
        ("alternatives", "a|".repeat(5_000), "", 166),
        (
            "lookbehind",
            format!("(?<={})", "ab.".repeat(3_000)),
            "",
            105,
        ),
        (
            "unrolled loops",
            format!("(?:{}){{5}}", ".".repeat(250)).repeat(20),
            "",
            201,
        ),
        ("groups", "(?<=(a))".repeat(1_000), "", 64),
        // Each is walked to find where a match may start.
        ("optional starts", "a?".repeat(5_000) + "b", "", 141),
        ("assertions", r"\b".repeat(10_000) + "b", "", 156),
        ("a property", r"\p{C}".repeat(2_000), "u", 757),
        ("a property, closed", r"\p{C}".repeat(2_000), "iu", 1119),
        ("alternative properties", r"\p{C}|".repeat(2_000), "u", 972),
        ("classes", classes(200), "u", 95),
        ("classes, closed", classes(200), "iu", 171),
        ("class sets", r"[\p{L}--\P{Lu}]".repeat(500), "iv", 460),
        // Each complement is taken among some 1,400 ranges.
        (
            "complements",
            format!("[{}]", r"\S\P{Lu}".repeat(500)),
            "iv",
            309,
        ),
        (
            "nested complements",
            format!("{}a{}", "[^".repeat(250), "]".repeat(250)).repeat(4),
            "iv",
            159,
        ),
        ("ranges", "[\0-\u{ffff}]".repeat(500), "i", 11),
        (
            "different ranges",
            (0..500u32)
                .map(|i| format!("[\0-{}]", char::from_u32(0xe000 + i).unwrap()))
                .collect(),
            "i",
            755,
        ),
        ("strings", r"\p{RGI_Emoji}".repeat(3), "v", 382),
        (
            "different ranges folded",
            (0..500u32)
                .map(|i| format!("[a-{}]", char::from_u32(0xe000 + i).unwrap()))
                .collect(),
            "iv",
            931,
        ),
        (
            "strings in common",
            r"[\p{RGI_Emoji}&&\p{RGI_Emoji}]".repeat(3),
            "v",
            896,
        ),
        (
            "sets of strings",
            r"[\p{RGI_Emoji}--\q{ab}]".repeat(3),
            "v",
            452,
        ),
    ];
    let mut changed = Vec::new();
    for (name, pattern, flags, expected) in &cases {
        let compile = |stop_at: u32| {
            let calls = Cell::new(0);
            let re = Regex::with_flags_interruptible(pattern, *flags, || {
                calls.set(calls.get() + 1);
                calls.get() == stop_at
            });
            (re.map(|re| re.map(|re| format!("{re:?}"))), calls.get())
        };
        let (compiled, calls) = compile(0);
        if calls != *expected {
            changed.push(format!("{name}, /{flags}: {calls}, not {expected}"));
        }
        let uninterruptible = Regex::with_flags(pattern, *flags);
        assert!(
            compiled == Ok(uninterruptible.map(|re| format!("{re:?}"))),
            "{name}, /{flags}"
        );
        for stop_at in [1, calls / 2, calls] {
            assert_eq!(compile(stop_at), (Err(Interrupted), stop_at), "{name}");
        }
    }
    assert!(changed.is_empty(), "{}", changed.join("\n"));
}

#[test]
fn compiling_a_short_pattern_never_calls_the_interrupt() {
    for (pattern, flags) in [
        (r"^[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,}$", "i"),
        (r"(?<year>\d{4})-(?<month>\d\d)", ""),
        (r"^\p{Lu}[\p{L}\d]*$", "u"),
        (r"(", ""),
    ] {
        let re = Regex::with_flags_interruptible(pattern, flags, || panic!("called"));
        assert_eq!(re.unwrap().is_ok(), pattern != "(");
    }
}

#[test]
fn backreferences_stop() {
    let (result, calls) = run(r"^(a+)+\1$", &catastrophic_text(64), 2);
    assert!(result.is_err());
    assert_eq!(calls, 2);
}

#[test]
fn negative_lookahead_does_not_succeed_when_interrupted() {
    // Uninterrupted, the inner pattern fails and the negative lookahead succeeds: the match
    // must not be reported as found.
    let (result, _) = run(r"^(?!(a+)+$)", &catastrophic_text(64), 1);
    assert_eq!(result.unwrap_err(), Interrupted);
    let (result, _) = run(r"^(?!(a+)+$)", &catastrophic_text(8), u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..0);
}

#[test]
fn positive_lookahead_and_lookbehind_stop() {
    let (result, _) = run(r"(?=(a+)+$)a", &catastrophic_text(64), 1);
    assert!(result.is_err());
    let (result, _) = run(r"(?<=b(a+)+)!", &catastrophic_text(64), 1);
    assert!(result.is_err());
}

#[test]
fn loops_without_failures_are_counted() {
    // Every iteration matches; only the last one fails.
    let iterations = 20 * INTERRUPT_INTERVAL as usize;
    let text = "ab".repeat(iterations);
    let (result, calls) = run(r"^(?:(a)b)*$", &text, u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..text.len());
    assert!(calls >= 19, "{calls} calls");
}

#[test]
fn lazy_one_character_loops_are_counted() {
    // Each further iteration of a lazy loop of one character is a backtrack.
    let iterations = 20 * INTERRUPT_INTERVAL as usize;
    let text = "a".repeat(iterations);
    for pattern in [r"^a*?$", r"^.{2,}?$", r"^[ab]+?$"] {
        let (result, calls) = run(pattern, &text, u32::MAX);
        assert_eq!(result.unwrap().unwrap().range(), 0..text.len(), "{pattern}");
        assert!(calls >= 19, "{pattern}: {calls} calls");
    }
    let (result, calls) = run(r"^a*?$", &text, 2);
    assert_eq!(result.unwrap_err(), Interrupted);
    assert_eq!(calls, 2);
}

#[test]
fn one_character_loops_count_their_walk() {
    // Each attempt walks 1,500 characters and fails once: counted as one step a failure, the
    // 1,501 attempts asked the interrupt once.
    let text = "a".repeat(3000);
    for pattern in [r"[a-z]{1500}b", r"a{1500,}b", r"[a-z]+b"] {
        let (result, calls) = run(pattern, &text, u32::MAX);
        assert!(result.unwrap().is_none(), "{pattern}");
        assert!(calls >= 1000, "{pattern}: {calls} calls");
    }
    // A lookahead that succeeds leaves no retry to count its walk.
    let (result, calls) = run(r"(?=a*)a(?!a)", &text, u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 2999..3000);
    assert!(calls >= 1000, "{calls} calls");
    let (result, calls) = run(r"[a-z]{1500}b", &text, 2);
    assert_eq!(result.unwrap_err(), Interrupted);
    assert_eq!(calls, 2);
}

#[test]
fn one_character_loops_that_fail_early_count_what_they_read() {
    // `b{1000000}` fails on the first character at each of the 10,000 attempts: a few steps
    // each, not the text left.
    let text = "c".repeat(10_000);
    for pattern in [r"cb{1000000}", r"cb{1000000}?", r"c[bd]{1000000}"] {
        let (result, calls) = run(pattern, &text, u32::MAX);
        assert!(result.unwrap().is_none(), "{pattern}");
        assert!(calls < 100, "{pattern}: {calls} calls");
    }
}

#[test]
fn backreferences_count_their_comparison() {
    // One attempt: the group gives back one character at each retry, and the backreferences
    // compare up to a tenth of the text each time.
    let text = "a".repeat(4_000);
    let pattern = format!("^(a+){}b", r"\1".repeat(9));
    let (result, calls) = run(&pattern, &text, u32::MAX);
    assert!(result.unwrap().is_none());
    assert!(calls >= 300, "{calls} calls");
    let (result, calls) = run_with_flags(&pattern, "i", &text, u32::MAX);
    assert!(result.unwrap().is_none());
    assert!(calls >= 300, "{calls} calls");
}

#[test]
fn backreferences_count_only_what_they_compare() {
    // The group gives back one character at each retry: past the middle of the text, the
    // backreference no longer fits in what is left and fails at once. Counting the group then
    // made 50 million steps of the 12.5 million compared.
    let text = format!("{}b", "a".repeat(10_000));
    let (result, calls) = run(r"^(.+)\1$", &text, u32::MAX);
    assert!(result.unwrap().is_none());
    assert!((10_000..15_000).contains(&calls), "{calls} calls");
    // Ignoring case, the comparison reads the text up to the group's length or the text's end.
    let (result, calls) = run_with_flags(r"^(.+)\1$", "i", &text, u32::MAX);
    assert!(result.unwrap().is_none());
    assert!((20_000..30_000).contains(&calls), "{calls} calls");
}

// The `utf16` feature forms no literals of bytes: the literal is 200,001 instructions, tried at
// each position.
#[cfg(not(feature = "utf16"))]
#[test]
fn long_literals_count_their_comparison() {
    // A literal of 200,001 bytes, compared whole at each of the first 100 positions.
    let pattern = format!("(?:{}b|c)", "a".repeat(200_000));
    let text = "a".repeat(200_100);
    let (result, calls) = run(&pattern, &text, u32::MAX);
    assert!(result.unwrap().is_none());
    assert!(calls >= 10_000, "{calls} calls");
}

#[test]
fn lookarounds_count_the_groups_they_save() {
    // Each of the 500 lookaheads saves and restores 10,000 groups.
    let pattern = format!("a(?=b{})", "()".repeat(10_000));
    let (result, calls) = run(&pattern, &"a".repeat(500), u32::MAX);
    assert!(result.unwrap().is_none());
    assert!(calls >= 2_000, "{calls} calls");
}

#[test]
fn nested_lookarounds_save_a_bounded_number_of_groups() {
    // Each lookaround saves the groups it holds, while those it is in hold theirs: 250 of them
    // around 65,000 groups saved 16 million groups, 520 MB, on an empty text.
    let nested = |depth: usize, groups: usize| {
        format!(
            "{}{}{}",
            "(?=".repeat(depth),
            "()".repeat(groups),
            ")".repeat(depth)
        )
    };
    let err = Regex::new(&nested(250, 65_000)).err().unwrap();
    assert!(err.text.contains("limit"), "{}", err.text);
    let re = Regex::new(&nested(10, 1_000)).unwrap();
    assert_eq!(re.find("").unwrap().range(), 0..0);
}

#[test]
fn one_character_loops_ask_the_interrupt_as_they_walk() {
    // One attempt, which walks 999,999 letters, fails at `!`, and walks them again to count
    // them: the first question to the interrupt came after both walks.
    let text = format!("{}!", "a".repeat(999_999));
    let time = |stop_at: u32| {
        let start = std::time::Instant::now();
        let (result, _) = run_with_flags(r"^\p{L}{1000000}", "u", &text, stop_at);
        (result, start.elapsed())
    };
    let (result, whole) = time(u32::MAX);
    assert!(result.unwrap().is_none());
    let (result, first) = time(1);
    assert_eq!(result.unwrap_err(), Interrupted);
    assert!(first * 4 < whole, "{first:?} of {whole:?}");
    // A greedy loop with no minimum asks as it walks too.
    let text = "a".repeat(1_000_000);
    let time = |stop_at: u32| {
        let start = std::time::Instant::now();
        let (result, _) = run_with_flags(r"^\p{L}*!", "u", &text, stop_at);
        (result, start.elapsed())
    };
    let (result, whole) = time(u32::MAX);
    assert!(result.unwrap().is_none());
    let (result, first) = time(1);
    assert_eq!(result.unwrap_err(), Interrupted);
    assert!(first * 4 < whole, "{first:?} of {whole:?}");
}

/// A search tells the steps it took, those that no question came after included: the same each
/// time, and in proportion to its work.
#[test]
fn a_search_tells_its_steps() {
    let re = Regex::new(r"^(a+)+$").unwrap();
    let steps = |n: usize| {
        let calls = Cell::new(0);
        let (found, steps) = re.find_from_counted(&catastrophic_text(n), 0, || {
            calls.set(calls.get() + 1);
            false
        });
        assert!(found.unwrap().is_none(), "{n}");
        assert_eq!(steps / u64::from(INTERRUPT_INTERVAL), calls.get(), "{n}");
        steps
    };
    // Each character doubles the ways to divide the text, before the first question and after.
    for n in 4..16 {
        let ratio = steps(n + 1) as f64 / steps(n) as f64;
        assert!((1.7..2.3).contains(&ratio), "{n}: {ratio}");
    }
    assert!(steps(6) < u64::from(INTERRUPT_INTERVAL) && steps(12) > u64::from(INTERRUPT_INTERVAL));
    // A search that ends at its first character takes almost none, and one that the interrupt
    // stops those of its questions.
    let (found, few) = re.find_from_counted("!", 0, || true);
    assert!(found.unwrap().is_none());
    assert!(few < 8, "{few}");
    let mut left = 3;
    let (found, steps) = re.find_from_counted(&catastrophic_text(64), 0, || {
        left -= 1;
        left == 0
    });
    assert_eq!(found.unwrap_err(), Interrupted);
    assert_eq!(steps, 3 * u64::from(INTERRUPT_INTERVAL));
}

#[test]
fn short_matches_never_call_the_interrupt() {
    let (result, calls) = run(r"(\d+)-(\d+)", "tel 555-0100", 1);
    let m = result.unwrap().unwrap();
    assert_eq!(m.range(), 4..12);
    assert_eq!(m.group(2), Some(8..12));
    assert_eq!(calls, 0);
}

#[test]
fn matches_like_find_from() {
    let cases: &[(&str, &str, &str, usize)] = &[
        (r"(\w)\1", "", "Frankly, Miss Piggy", 0),
        (r"(?<=x)y", "", "xyxy", 1),
        (r"^abc", "m", "x\nabc", 0),
        (r"a*", "", "baaa", 1),
        (r"", "", "", 0),
        (r"é+", "i", "xÉé", 0),
        (r"(?<year>\d{4})-(?<month>\d\d)", "", "on 2026-10", 0),
        (r"\bfoo\b", "", "a foo b", 3),
        (r"x", "", "abc", 4),
    ];
    for &(pattern, flags, text, start) in cases {
        let re = Regex::with_flags(pattern, flags).unwrap();
        let expected = re.find_from(text, start).next();
        let found = re.find_from_interruptible(text, start, || false).unwrap();
        assert_eq!(
            found.as_ref().map(|m| (m.range(), m.captures.clone())),
            expected.as_ref().map(|m| (m.range(), m.captures.clone())),
            "/{pattern}/{flags} on {text:?} from {start}"
        );
    }
}

#[test]
fn a_searcher_matches_like_find_from() {
    // Each search of a searcher reuses the storage the one before left, also when it failed;
    // the matches must be those of a search of its own.
    let cases: &[(&str, &str, &str)] = &[
        (r"\w+", "", "ação coração λόγος 日本語 plain"),
        (r"(\w)(\w*)", "", "one two three"),
        (r"(\w)\1", "", "Frankly, Miss Piggy all good"),
        (r"(?<=x)y", "", "xyxy zy xy"),
        (r"(?<!a)b", "", "ab cb ab db"),
        (r"(?=(\w+))\w", "", "ab cd"),
        (r"(a)|(b)", "", "abba"),
        (r"(?:(a)|b)+", "", "ab ba b"),
        (r"^\w", "m", "x\nabc\n\ndef"),
        (r"é+", "i", "xÉé É"),
        (
            r"(?<year>\d{4})-(?<month>\d\d)",
            "",
            "on 2026-10 and 1999-01",
        ),
        (r"\bfoo\b", "", "a foo b foo"),
        (r"\p{Lu}\p{Ll}*", "u", "Ωμέγα Ünd Text"),
    ];
    for &(pattern, flags, text) in cases {
        let re = Regex::with_flags(pattern, flags).unwrap();
        let mut searcher = re.searcher(text);
        // Every start, so that searches that fail are followed by others.
        let starts = (0..=text.len() + 1).filter(|&i| i > text.len() || text.is_char_boundary(i));
        for start in starts {
            let expected = re.find_from(text, start).next();
            let found = searcher.find_from(start, || false).unwrap();
            assert_eq!(
                found.as_ref().map(|m| (m.range(), m.captures.clone())),
                expected.as_ref().map(|m| (m.range(), m.captures.clone())),
                "/{pattern}/{flags} on {text:?} from {start}"
            );
        }
    }
}

#[test]
fn a_searcher_matches_after_an_interrupt() {
    let re = Regex::new(r"(a+)+$|(b)").unwrap();
    let text = format!("{}!b", "a".repeat(30));
    let mut searcher = re.searcher(&text);
    assert_eq!(searcher.find_from(0, || true).unwrap_err(), Interrupted);
    // From the `!`, where the first branch fails at once and the second takes its group.
    let found = searcher
        .find_from(30, regress::NoInterrupt)
        .unwrap()
        .unwrap();
    assert_eq!(found.range(), 31..32);
    assert_eq!(found.captures, [None, Some(31..32)]);
}

/// `n` empty capture groups, each in a group of its own as in the review's case: `((()×n))`.
fn groups(n: usize) -> String {
    format!("({})", "()".repeat(n))
}

#[test]
fn loop_bodies_count_what_they_push() {
    // Each iteration sets the bounds of 1,001 groups, a few entries each on the backtrack
    // stack, so the 30 iterations take well over 100 intervals of steps, not 30 steps.
    let pattern = format!("{}{{30}}", groups(1000));
    let (result, calls) = run(&pattern, "", u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..0);
    assert!(calls >= 100, "{calls} calls");
    let (result, calls) = run(&pattern, "", 2);
    assert_eq!(result.unwrap_err(), Interrupted);
    assert_eq!(calls, 2);
}

#[test]
fn a_large_loop_body_stops_at_once() {
    // The review's case: 1,025 iterations of 10,001 groups, ~40 million entries, asked the
    // interrupt first after them all: 1.8 s in a debug build, 0.3 s optimized. It stops after
    // the first iteration now, in a few milliseconds. The stack tells it on any machine, however
    // busy: its limit, which stops a match without a question, leaves room for the entries of
    // two iterations.
    let re = Regex::new(&format!("{}{{1025}}", groups(10_000))).unwrap();
    let calls = Cell::new(0);
    let found = re
        .searcher("")
        .max_backtrack_stack(100_000)
        .find_from(0, || {
            calls.set(calls.get() + 1);
            true
        });
    assert_eq!(found.unwrap_err(), Interrupted);
    assert_eq!(calls.get(), 1);
}

#[test]
fn loops_count_the_groups_they_clear() {
    // Each iteration clears the 10,000 groups of the alternative it does not take, which pushes
    // nothing on the backtrack stack: ten million groups counted a thousand steps.
    let pattern = format!("^(?:a|{})*$", "()".repeat(10_000));
    let (result, calls) = run(&pattern, &"a".repeat(1_000), u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..1_000);
    assert!(calls >= 500, "{calls} calls");
    // So does each loop one within another, as it is entered.
    let pattern = format!(
        "{}{}{}",
        "(?:".repeat(250),
        "()".repeat(10_000),
        ")*".repeat(250)
    );
    let (result, calls) = run(&pattern, "", u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..0);
    assert!(calls >= 150, "{calls} calls");
    // A loop of a few groups counts what it did.
    let (_, calls) = run(r"^(?:(a)|(b)|(c))*$", &"abc".repeat(1_000), u32::MAX);
    assert_eq!(calls, 28);
}

#[test]
fn failures_count_what_they_take_off_the_stack() {
    // The review of `ab70df7`'s cases, smaller: each failure takes the bounds of 2,000 groups off
    // the stack, set outside any loop, and counted one step. 65 failures of `a*` asked the
    // interrupt never; 4,000 entries each ask it about 250 times.
    let empty = "()".repeat(2000);
    let text = "a".repeat(64);
    let (result, calls) = run(&format!("^a*{empty}x"), &text, u32::MAX);
    assert!(result.unwrap().is_none());
    assert!(calls >= 200, "{calls} calls");
    // A loop whose body fails after its groups, and goes on through its empty alternative: the
    // failure pops what the iteration pushed, so the next iteration found the stack no deeper
    // than the last and counted one step.
    let (result, calls) = run(&format!("^b(?:{empty}x|){{31}}"), "b", u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..1);
    assert!(calls >= 100, "{calls} calls");
    let (result, calls) = run(&format!("^a*{empty}x"), &text, 1);
    assert_eq!(result.unwrap_err(), Interrupted);
    assert_eq!(calls, 1);
}

#[test]
fn the_backtrack_stack_has_a_limit() {
    // A few entries an iteration, a hundred million iterations: the stack passes
    // MAX_BACKTRACK_STACK after a few million, interrupt or not.
    for pattern in [r"(){100000000}", r"(?=(){100000000})", r"(?!(){100000000})"] {
        let re = Regex::new(pattern).unwrap();
        let calls = Cell::new(0);
        let result = re.find_from_interruptible("", 0, || {
            calls.set(calls.get() + 1);
            false
        });
        assert_eq!(result.unwrap_err(), Interrupted, "{pattern}");
        let steps = calls.get() as usize * INTERRUPT_INTERVAL as usize;
        assert!(steps >= MAX_BACKTRACK_STACK, "{pattern}: {calls:?} calls");
        // Without an interrupt, the search finds no match: the negative lookahead does not
        // succeed.
        assert!(re.find("").is_none(), "{pattern}");
        let mut searcher = re.searcher("");
        let result = searcher.find_from(0, regress::NoInterrupt);
        assert_eq!(result.unwrap_err(), Interrupted, "{pattern}");
    }
    // A long match within the limit still matches.
    let text = "ab".repeat(100_000);
    let (result, _) = run(r"^(a|b)*$", &text, u32::MAX);
    assert_eq!(result.unwrap().unwrap().range(), 0..text.len());
}

#[test]
fn a_searcher_sets_the_stack_limit() {
    let re = Regex::new(r"^(a|b)*$").unwrap();
    // Below the default: 200,000 characters take about a million entries.
    let text = "ab".repeat(100_000);
    let mut low = re.searcher(&text).max_backtrack_stack(100_000);
    assert_eq!(low.find_from(0, || false).unwrap_err(), Interrupted);
    assert_eq!(
        low.find_from(0, regress::NoInterrupt).unwrap_err(),
        Interrupted
    );
    // Above it: 1.8 million characters take more entries than the default allows.
    let text = "ab".repeat(900_000);
    let mut default = re.searcher(&text);
    assert_eq!(
        default.find_from(0, regress::NoInterrupt).unwrap_err(),
        Interrupted
    );
    let mut high = re
        .searcher(&text)
        .max_backtrack_stack(MAX_BACKTRACK_STACK * 2);
    let found = high.find_from(0, regress::NoInterrupt).unwrap().unwrap();
    assert_eq!(found.range(), 0..text.len());
}

#[test]
fn a_one_character_loop_takes_the_same_stack_with_an_interrupt() {
    // An entry holds a thousand million iterations, or 75 in a debug build, where 300 take four.
    // The polls of an interrupt took an entry each, every 65,536 iterations, and none looked at
    // the limit.
    let one_entry = !cfg!(debug_assertions);
    let text = "a".repeat(if one_entry { 1_200_000 } else { 300 });
    let find = |pattern: &str, entries: usize, interrupt: bool| {
        let re = Regex::new(pattern).unwrap();
        let mut searcher = re.searcher(&text).max_backtrack_stack(entries);
        if interrupt {
            searcher.find_from(0, || false)
        } else {
            searcher.find_from(0, regress::NoInterrupt)
        }
    };
    for interrupt in [false, true] {
        for pattern in [r"^a*", r"^(?=a*)", r"^(?!a*b)a", r"a$(?<=^a*)"] {
            // Besides the loop's: the bottom of the stack and a lookaround's.
            let found = find(pattern, 3, interrupt);
            assert_eq!(found.is_ok(), one_entry, "{pattern}, {interrupt}");
            let found = find(pattern, 6, interrupt).unwrap();
            assert!(found.is_some(), "{pattern}, {interrupt}");
        }
        assert!(find(r"^(?:a|b)*", 6, interrupt).is_err());
        // The loop gives back one character at a time over the whole text, whatever its polls.
        let found = find(r"^a*(?<=^a{5})(a)", 6, interrupt).unwrap().unwrap();
        assert_eq!(found.group(1), Some(5..6), "{interrupt}");
    }
    // Whatever the limit and the length: characters of two and four bytes end a chunk that their
    // bytes would fill.
    for (c, n) in [("é", 43), ("é", 75), ("😀", 20), ("😀", 76), ("a", 150)] {
        let text = c.repeat(n);
        for pattern in [r"^[^b]*", r"[^b]{1,200}$", r"(?=[^b]{40,})(?<=b)"] {
            let re = Regex::with_flags(pattern, "u").unwrap();
            for entries in 0..8 {
                let mut searcher = re.searcher(&text).max_backtrack_stack(entries);
                let with = searcher
                    .find_from(0, || false)
                    .map(|m| m.map(|m| m.range()));
                let mut searcher = re.searcher(&text).max_backtrack_stack(entries);
                let without = searcher.find_from(0, regress::NoInterrupt);
                let without = without.map(|m| m.map(|m| m.range()));
                assert_eq!(with, without, "{pattern}, {entries} entries, {n} {c}");
            }
        }
    }
}

#[test]
fn nested_lookarounds_share_the_stack_limit() {
    // Each loop alone stays under the limit over the text. Here the first walks it forwards,
    // the lookbehind's back to the start, and the lookahead's forwards again, all three
    // stacks live at once: together they pass the limit.
    let text = "a".repeat(300);
    let alone = Regex::new(r"(?:a|b)*c").unwrap();
    let mut searcher = alone.searcher(&text).max_backtrack_stack(1000);
    assert!(
        searcher
            .find_from(0, regress::NoInterrupt)
            .unwrap()
            .is_none()
    );
    let nested = Regex::new(r"(?:a|b)*(?<=(?=(?:a|b)*c)(?:a|b)*)").unwrap();
    for interrupt in [false, true] {
        let mut searcher = nested.searcher(&text).max_backtrack_stack(1000);
        let result = if interrupt {
            searcher.find_from(0, || false)
        } else {
            searcher.find_from(0, regress::NoInterrupt)
        };
        assert_eq!(result.unwrap_err(), Interrupted, "interrupt: {interrupt}");
    }
    // Within the limit, the lookarounds on the match's stack match as on stacks of their own.
    let nested = Regex::new(r"^(?:a|b)*(?<=^(?=(a|b)*$)(?:a|b)*)(?<!(?=(b))a)$").unwrap();
    let text = "ab".repeat(20);
    let found = nested.find(&text).unwrap();
    assert_eq!(found.range(), 0..40);
    assert_eq!(found.group(1), Some(39..40));
    assert_eq!(found.group(2), None);
}

#[test]
fn a_lookaround_past_the_limit_stops_the_match_without_an_interrupt() {
    // The negative lookahead passes the limit at once; the match after it backtracks
    // exponentially over the a's, and took minutes when the lookaround's failure let it run.
    let re = Regex::new(r"^(?!(?:a|b)*c)(?:a+)+!$").unwrap();
    let text = format!("{}{}", "a".repeat(40), "b".repeat(50));
    let start = std::time::Instant::now();
    let mut searcher = re.searcher(&text).max_backtrack_stack(150);
    assert_eq!(
        searcher.find_from(0, regress::NoInterrupt).unwrap_err(),
        Interrupted
    );
    // A negative lookbehind over the a's passes it after each split of them.
    let re = Regex::new(r"^(?:a+)+(?<!c(?:a|b)*)!").unwrap();
    let mut searcher = re.searcher(&text).max_backtrack_stack(60);
    assert_eq!(
        searcher.find_from(0, regress::NoInterrupt).unwrap_err(),
        Interrupted
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn matches_end_for_good() {
    // The loop passes the stack's limit with the group set: a second call searched again, and
    // in debug panicked on the group.
    let re = Regex::new(r"(a)(){100000000}").unwrap();
    let mut matches = re.find_iter("a");
    assert!(matches.next().is_none());
    assert!(matches.next().is_none());
    let mut matches = re.find_iter("a");
    assert_eq!(matches.by_ref().count(), 0);
    assert!(matches.next().is_none());
    // A search that ends without a match ends too.
    let re = Regex::new("b").unwrap();
    let mut matches = re.find_iter("ab");
    assert_eq!(matches.next().unwrap().range(), 1..2);
    assert!(matches.next().is_none());
    assert!(matches.next().is_none());
}

/// The interruptible searches of UTF-16 and UCS-2 text.
#[cfg(feature = "utf16")]
mod utf16 {
    use super::catastrophic_text;
    use regress::{Interrupted, Regex};
    use std::cell::Cell;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn catastrophic_patterns_stop() {
        for pattern in [r"^(a+)+$", r"(a|aa)+$", r"^(?!(a+)+$)", r"(?<=b(a+)+)!"] {
            let re = Regex::new(pattern).unwrap();
            let text = units(&catastrophic_text(64));
            let calls = Cell::new(0);
            let interrupt = || {
                calls.set(calls.get() + 1);
                calls.get() >= 3
            };
            let result = re.find_from_utf16_interruptible(&text, 0, interrupt);
            assert_eq!(result.unwrap_err(), Interrupted, "{pattern}");
            assert_eq!(calls.get(), 3, "{pattern}");
            let result = re.find_from_ucs2_interruptible(&text, 0, || true);
            assert_eq!(result.unwrap_err(), Interrupted, "{pattern}");
        }
    }

    #[test]
    fn short_matches_never_call_the_interrupt() {
        let re = Regex::new(r"(\d+)-(\d+)").unwrap();
        let text = units("tel 555-0100");
        let m = re
            .find_from_utf16_interruptible(&text, 0, || panic!("called"))
            .unwrap()
            .unwrap();
        assert_eq!(m.range(), 4..12);
        assert_eq!(m.group(2), Some(8..12));
    }

    #[test]
    fn matches_like_find_from_utf16_and_ucs2() {
        // Texts with surrogate pairs, searched from every code unit and one past the end, so
        // that some starts are low surrogates.
        let cases: &[(&str, &str, &str)] = &[
            (r"(\w)\1", "", "Frankly, Miss Piggy"),
            (r"(?<=x)y", "", "xyxy"),
            (r"^abc", "m", "x\nabc"),
            (r"a*", "", "baaa"),
            (r"", "", ""),
            (r"", "u", "a😀b"),
            (r".", "", "😀x😀"),
            (r".", "u", "😀x😀"),
            (r"\u{1F600}+", "u", "x😀😀y"),
            (r"[^x]", "", "😀x"),
            (r"é+", "i", "xÉé"),
            (
                r"(?<year>\d{4})-(?<month>\d\d)",
                "",
                "on 2026-10 😀 1999-01",
            ),
            (r"\p{Lu}\p{Ll}*", "u", "Ωμέγα 😀 Ünd"),
        ];
        for &(pattern, flags, text) in cases {
            let re = Regex::with_flags(pattern, flags).unwrap();
            let text = units(text);
            for start in 0..=text.len() + 1 {
                let expected = re.find_from_utf16(&text, start).next();
                let found = re.find_from_utf16_interruptible(&text, start, || false);
                assert_eq!(
                    found.unwrap().map(|m| (m.range(), m.captures)),
                    expected.map(|m| (m.range(), m.captures)),
                    "utf16 /{pattern}/{flags} from {start}"
                );
                let expected = re.find_from_ucs2(&text, start).next();
                let found = re.find_from_ucs2_interruptible(&text, start, regress::NoInterrupt);
                assert_eq!(
                    found.unwrap().map(|m| (m.range(), m.captures)),
                    expected.map(|m| (m.range(), m.captures)),
                    "ucs2 /{pattern}/{flags} from {start}"
                );
            }
        }
    }
}
