//! The files a project's CI takes from this repository: the problem matcher that turns
//! `jlens check`'s output into annotations on GitHub, and the pre-commit hook. Both are read at a
//! release's tag, so the matcher must read what `check` prints, and the versions they and the
//! CLI guide pin must be the workspace's.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use regress::Regex;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A problem as GitHub reads it: severity, code, message, file, line and column.
type Problem = (String, String, String, String, usize, usize);

/// Applies the matcher's two-line pattern to `output` as the runner does, line by line
/// (GitHub's matchers are JavaScript regular expressions, as `regress`'s are).
fn problems(output: &str) -> Vec<Problem> {
    let matcher: serde_json::Value =
        serde_json::from_str(&read(".github/matchers/jlens-check.json")).unwrap();
    let matchers = matcher["problemMatcher"].as_array().unwrap();
    assert_eq!(matchers.len(), 1);
    assert_eq!(matchers[0]["owner"], "jlens-check");
    let pattern = matchers[0]["pattern"].as_array().unwrap();
    assert_eq!(pattern.len(), 2);
    let regex = |i: usize| Regex::new(pattern[i]["regexp"].as_str().unwrap()).unwrap();
    let (first, second) = (regex(0), regex(1));
    let group = |i: usize, key: &str| pattern[i][key].as_u64().unwrap() as usize;

    let lines: Vec<&str> = output.lines().collect();
    let mut found = Vec::new();
    for pair in lines.windows(2) {
        let (Some(head), Some(place)) = (first.find(pair[0]), second.find(pair[1])) else {
            continue;
        };
        let text = |line: &str, m: &regress::Match, i: usize, key: &str| {
            line[m.group(group(i, key)).unwrap()].to_owned()
        };
        found.push((
            text(pair[0], &head, 0, "severity"),
            text(pair[0], &head, 0, "code"),
            text(pair[0], &head, 0, "message"),
            text(pair[1], &place, 1, "file").replace('\\', "/"),
            text(pair[1], &place, 1, "line").parse().unwrap(),
            text(pair[1], &place, 1, "column").parse().unwrap(),
        ));
    }
    found
}

fn check(args: &[&str]) -> String {
    let out = Command::cargo_bin("jlens")
        .unwrap()
        .current_dir(root())
        .arg("check")
        .args(args)
        .output()
        .unwrap();
    // The diagnostics go to standard error; GitHub matches both streams.
    String::from_utf8(out.stderr).unwrap()
}

fn problem(
    severity: &str,
    code: &str,
    message: &str,
    file: &str,
    line: usize,
    column: usize,
) -> Problem {
    (
        severity.into(),
        code.into(),
        message.into(),
        file.into(),
        line,
        column,
    )
}

#[test]
fn the_matcher_reads_each_problem_of_check() {
    let output = check(&[
        "--schema",
        "fixtures/cli/order.schema.json",
        "-f",
        "fixtures/cli/check/*.jsonata",
    ]);
    let dir = "fixtures/cli/check";
    assert_eq!(
        problems(&output),
        [
            problem(
                "error",
                "S0202",
                r#"Expected ")", got ";""#,
                &format!("{dir}/syntax-error.jsonata"),
                2,
                33
            ),
            problem(
                "error",
                "S0203",
                r#"Expected ")" before end of expression"#,
                &format!("{dir}/syntax-error.jsonata"),
                5,
                1
            ),
            problem(
                "warning",
                "W0201",
                "Field \"unitprice\" is not in the schema; did you mean `unitPrice`?",
                &format!("{dir}/unknown-field.jsonata"),
                2,
                19
            ),
        ],
        "{output}"
    );
}

#[test]
fn the_matcher_reads_a_line_past_nine() {
    // The gutter before `-->` widens with the line number.
    let expr = format!("{}a +", "\n".repeat(11));
    let output = check(&[&expr]);
    assert_eq!(
        problems(&output),
        [problem(
            "error",
            "S0207",
            "Unexpected end of expression",
            "<expr>",
            12,
            4
        )],
        "{output}"
    );
}

#[test]
fn the_matcher_reads_a_warning_that_quotes_several_lines() {
    // W0206, W0210, W0214, W0215 and W0216 quote the expression's source, which may span lines:
    // the message quotes its first line, so that the header keeps to one line.
    let schema = "fixtures/cli/order.schema.json";
    let cases = [
        (
            "items[\n  type = 'electronic'\n].quantity > 1",
            None,
            "W0215",
            "The left side of > may be several values, because of items[…; compare one of them, \
             such as `$max(…)`, or test each one in a filter",
            (1, 1),
        ),
        (
            "items[type = 'electro\nnic'].code",
            None,
            "W0206",
            "The value 'electro… is not one of the allowed values; did you mean `'electronic'`?",
            (1, 14),
        ),
        (
            "items[unitPrice = 'ten\nthousand'].code",
            None,
            "W0210",
            "The value 'ten… never equals a number",
            (1, 19),
        ),
        (
            "items\n~> $count()[\n0]",
            None,
            "W0216",
            "[… is never evaluated: ~> calls the function before it, and gives what that returns; \
             put the application between parentheses before it",
            (2, 12),
        ),
        (
            "(\n  items[\n    type = 'toy'\n  ][0].code\n)",
            Some("string"),
            "W0214",
            "The result may be undefined, not a string, because of items[…",
            (2, 3),
        ),
    ];
    for (expr, result_type, code, message, (line, column)) in cases {
        let mut args = vec!["--schema", schema];
        if let Some(types) = result_type {
            args.extend(["--result-type", types]);
        }
        args.push(expr);
        let output = check(&args);
        assert_eq!(
            problems(&output),
            [problem("warning", code, message, "<expr>", line, column)],
            "{output}"
        );
    }
}

#[test]
fn the_ci_files_pin_the_workspace_version() {
    let hooks = read(".pre-commit-hooks.yaml");
    assert!(
        hooks.contains(&format!("jlens-cli@{VERSION}]")),
        ".pre-commit-hooks.yaml must install jlens-cli@{VERSION}"
    );
    let guide = read("docs/src/guides/cli.md");
    for pin in [
        format!("JLENS_VERSION: {VERSION}"),
        format!("rev: v{VERSION}"),
    ] {
        assert!(guide.contains(&pin), "the CLI guide must pin `{pin}`");
    }
    assert!(guide.contains(".github/matchers/jlens-check.json"));
}

/// Versions of pre-commit before 4.6.1 install no hook of Node.js from a repository without a
/// `package.json`: they stopped with an `AssertionError` that said nothing (0.41 #20). npm packs what
/// this one names, with its dependencies, for whoever installs the hook, so it names nothing; and it
/// is the nearest one of every script of the repository in a folder without its own, whose modules a
/// `type` would change. The CI job `pre-commit` installs the hook with an old version and the newest.
#[test]
fn the_hook_installs_nothing_of_the_repository() {
    let package: serde_json::Value = serde_json::from_str(&read("package.json")).unwrap();
    let mut fields: Vec<&str> = (package.as_object().unwrap().keys())
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    let expected = [
        "description",
        "files",
        "license",
        "name",
        "private",
        "version",
    ];
    assert_eq!(fields, expected);
    assert_eq!(package["files"], serde_json::json!([]));
    assert_eq!(package["private"], true);
}
