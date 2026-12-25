//! The native memory `$eval` takes within the limits of an evaluation (0.40 #71): a test binary
//! of its own, since the allocator's peak is the process's and no other test's may count in it.
//!
//! The tree of a text takes up to 240 times its bytes, and an error of `$eval` quotes the
//! message of its text's. With the limits asked before the parse and after it, and the message
//! quoted whole, an evaluation did end with the error of the limit it had reached, which is all
//! the other properties look at, but after a gigabyte.

use std::time::Duration;

use jlens_capi::exports::jlens_native_memory_peak;
use jlens_core::{Bindings, CancelToken, Expression, HostFunction, Options};
use proptest::prelude::*;
use serde_json::json;

const MIB: u64 = 1024 * 1024;

/// The most the process may hold. The text and its copies take 16 MiB of it, and what 20 ms of
/// parsing or [`STEPS`] make 100 or so; the tree of 4 MB takes 300 to 900 when nothing stops it.
const BOUND: u64 = 256 * MIB;

/// Enough to count each byte of the longest text, which was all that parsing it cost.
const STEPS: u64 = 6_000;

/// What a list can hold in turn, each a few bytes that make nodes of a kind.
const ITEMS: &[&str] = &[
    "1,",
    "-1,",
    "a,",
    "$,",
    "$a,",
    "%,",
    "*,",
    "[],",
    "{},",
    "(),",
    "'a',",
    "/a/,",
    "a.b,",
    "a[0],",
    "a[],",
    "a?b,",
    "a@$b,",
    "[1..2],",
    "$f(?),",
    "{'k':1},",
    "a^(b),",
    "«{1}»,",
    "|a|{}|,",
    "λ(){1},",
    "($a:=1;),",
    "/*c*/1,",
    "1+1,",
];

/// What `$eval` is given.
#[derive(Debug, Clone)]
enum Subject {
    /// A text of `bytes` or so: `before`, then `items` one after another, then `after`, inside
    /// `levels` arrays.
    Text {
        before: &'static str,
        items: Vec<&'static str>,
        after: &'static str,
        levels: usize,
        bytes: usize,
    },
    /// An error of `message` inside so many calls of `$eval`.
    Nested {
        message: &'static str,
        levels: usize,
    },
}

/// The limits that stop an evaluation, at least one, and those on sizes, which come with them.
#[derive(Debug, Clone, Copy)]
struct Limits {
    timeout: bool,
    steps: bool,
    cancelled: bool,
    sizes: bool,
}

fn subject() -> impl Strategy<Value = Subject> {
    let list = prop::collection::vec(prop::sample::select(ITEMS), 1..4)
        .prop_map(|items| ("[", items, "1]"));
    // And what else repeats.
    let other = prop::sample::select(vec![
        ("(", vec!["$a:=1;"], "1)"),
        ("{", vec!["'k':1,"], "'z':1}"),
        ("a{", vec!["b:c,"], "'z':1}"),
        ("a^(", vec!["b,"], "c)"),
        ("«", vec!["{1}"], "»"),
        ("«", vec!["a{1}"], "»"),
        ("$f(", vec!["?,"], "1)"),
        ("function(", vec!["$a,"], "$b){1}"),
        ("function($a)<", vec!["n"], ">{1}"),
        ("function($a)<", vec!["(ns)?"], ">{1}"),
        ("function($a)<", vec!["a<n>-"], ">{1}"),
        ("function($a)<n", vec!["-"], ">{1}"),
        ("'", vec!["a"], "'"),
        ("'", vec!["\\n"], "'"),
        ("`", vec!["é"], "`"),
        ("/*", vec!["é"], "*/1"),
        ("/", vec!["a|"], "b/"),
        ("", vec![" "], "1"),
        ("[", vec!["1,"], ")"),
    ]);
    let text = (
        prop_oneof![3 => list, 2 => other],
        prop::sample::select(vec![0usize, 0, 1, 300]),
        1_000_000usize..4_000_000,
    )
        .prop_map(|((before, items, after), levels, bytes)| Subject::Text {
            before,
            items,
            after,
            levels,
            bytes,
        });
    let nested = (
        prop::sample::select(vec!["no", "\"", "\\\\", "é", "\u{1}"]),
        0usize..60,
    )
        .prop_map(|(message, levels)| Subject::Nested { message, levels });
    prop_oneof![4 => text, 1 => nested]
}

fn limits() -> impl Strategy<Value = Limits> {
    (0u8..7, any::<bool>()).prop_map(|(stops, sizes)| Limits {
        timeout: stops & 1 != 0,
        steps: stops & 2 != 0 || stops == 0,
        cancelled: stops & 4 != 0,
        sizes,
    })
}

/// The expression and the text of its `$text()`.
fn written(subject: &Subject) -> (String, String) {
    match subject {
        Subject::Text {
            before,
            items,
            after,
            levels,
            bytes,
        } => {
            let turn = items.concat();
            let list = turn.repeat(bytes / turn.len());
            let (open, close) = ("[".repeat(*levels), "]".repeat(*levels));
            let text = format!("{open}{before}{list}{after}{close}");
            ("$eval($text())".to_owned(), text)
        }
        Subject::Nested { message, levels } => (
            format!(
                "($f := function($n) {{ $n = 0 ? $error($text()) \
                  : $eval('$f(' & ($n - 1) & ')') }}; $f({levels}))"
            ),
            (*message).to_owned(),
        ),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn eval_takes_memory_within_the_limits(subject in subject(), limits in limits()) {
        let (source, text) = written(&subject);
        let token = CancelToken::new();
        let mut options = Options::new().max_depth(10_000).cancel_token(token.clone());
        if limits.timeout {
            options = options.timeout(Duration::from_millis(20));
        }
        if limits.steps {
            options = options.max_steps(STEPS);
        }
        if limits.sizes {
            options = options
                .max_array_length(1_000)
                .max_result_size(1_000)
                .max_string_length(5_000_000);
        }
        // Cancelled as `$eval` is called, so that the first to know is what reads the text.
        let text = HostFunction::new(0, move |_, _| {
            if limits.cancelled {
                token.cancel();
            }
            Ok(Some(json!(text)))
        });
        let bindings = Bindings::new().function("text", text);
        let expr = Expression::compile(&source).unwrap();

        let before = jlens_native_memory_peak();
        let result = expr.evaluate_with(None, &bindings, &options);
        // An error's message is made by who shows it.
        let message = result.as_ref().err().map(|e| e.message().len());
        let peak = jlens_native_memory_peak();
        // Only a case that raises the peak past the bound is to blame, and shrinks.
        prop_assert!(
            peak <= BOUND.max(before),
            "{} MiB, from {}; an error of {:?} bytes",
            peak / MIB,
            before / MIB,
            message
        );
        // The message of a `value` of 64 KiB, each of its characters escaped.
        prop_assert!(message.is_none_or(|len| len < MIB as usize), "{:?} bytes", message);
    }
}
