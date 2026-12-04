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
