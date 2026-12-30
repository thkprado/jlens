//! The files the commands read, whatever wrote them, and what is told of one that is no text
//! (0.41 #20).

use std::path::{Path, PathBuf};

use assert_cmd::Command;

/// An empty folder for the files of a test.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("files")
        .join(name);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// The exit code, the standard output and the standard error of `jlens`, run in `folder`.
fn jlens(folder: &Path, args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let mut command = Command::cargo_bin("jlens").unwrap();
    let out = command
        .current_dir(folder)
        .args(args)
        .write_stdin(stdin)
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    let code = out.status.code().unwrap_or(-1);
    (code, text(out.stdout), text(out.stderr))
}

/// The bytes of a file that holds a text.
type Writer = fn(&str) -> Vec<u8>;

/// How programs write a text: as it is, and after a byte order mark, as Windows PowerShell's
/// `Out-File -Encoding utf8` and its `>` do, the last in UTF-16.
const WRITERS: [(&str, Writer); 4] = [
    ("utf-8", |text| text.into()),
    ("utf-8-mark", |text| format!("\u{feff}{text}").into()),
    ("utf-16-le", |text| utf16(text, u16::to_le_bytes)),
    ("utf-16-be", |text| utf16(text, u16::to_be_bytes)),
];

fn utf16(text: &str, unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
    let marked = format!("\u{feff}{text}");
    marked.encode_utf16().flat_map(unit).collect()
}

/// The first name of an expression was another after a mark: `eval` printed nothing and `check`
/// said `ok`. JSON failed, with "expected value at line 1 column 1".
#[test]
fn a_file_says_the_same_whatever_wrote_it() {
    let files = [
        ("rule.jsonata", "preço * $fator"),
        ("order.json", "{\"preço\": 21, \"é\": \"𝄞\"}"),
        ("bindings.json", r#"{"fator": 2}"#),
        ("lines.ndjson", "{\"preço\": 1}\r\n\n[\n{\"preço\": 3}"),
        (
            "cases.json",
            r#"{"file": "rule.jsonata", "bindings": {"fator": 2}, "cases": [
                {"input": {"preço": 4}, "result": 8}, {"input": {}, "undefined": true}
            ]}"#,
        ),
        (
            "order.schema.json",
            r#"{"type": "object", "required": ["preço"], "additionalProperties": false,
                "properties": {"preço": {"type": "number"}}}"#,
        ),
        (
            "jlens.json",
            r#"{"*.jsonata": {"schema": "order.schema.json", "variables": {"fator": null}}}"#,
        ),
        ("overrides.json", r#"{"preço": {"title": "Preço"}}"#),
        ("old.json", r#"{"input": {"é": {"types": ["string"]}}}"#),
    ];
    let commands: [&[&str]; 16] = [
        &[
            "eval",
            "-f",
            "rule.jsonata",
            "-i",
            "order.json",
            "--bindings",
            "bindings.json",
        ],
        &["eval", "--json", "é", "-i", "order.json"],
        &["eval", "--filter", "é", "-i", "order.json"],
        &["eval", "--explain", "preço > 1", "-i", "order.json"],
        &["eval", "--ndjson", "--json", "preço", "-i", "lines.ndjson"],
        &[
            "eval",
            "--ndjson",
            "--filter",
            "preço",
            "-i",
            "lines.ndjson",
        ],
        &["reads", "-f", "rule.jsonata"],
        &["ast", "-f", "rule.jsonata"],
        &["ast", "--tokens", "-f", "rule.jsonata"],
        &["test", "cases.json"],
        &["check", "--path", "rule.jsonata", "preço + preco + $fatr"],
        &["check", "--schema", "order.schema.json", "preco"],
        &["schema", "result", "-f", "rule.jsonata"],
        &["schema", "uses", "-f", "rule.jsonata"],
        &[
            "schema",
            "infer",
            "order.json",
            "--overrides",
            "overrides.json",
        ],
        &["schema", "changes", "old.json", "old.json"],
    ];
    let mut answers: Vec<Vec<(i32, String, String)>> = Vec::new();
    for (name, write) in WRITERS {
        let folder = folder(name);
        for (file, text) in files {
            std::fs::write(folder.join(file), write(text)).unwrap();
        }
        let from_files = commands.iter().map(|args| jlens(&folder, args, b""));
        let mut answer: Vec<_> = from_files.collect();
        // The same documents on standard input.
        for (args, input) in [
            (&["eval", "preço"][..], files[1].1),
            (&["eval", "--ndjson", "preço"], files[3].1),
        ] {
            answer.push(jlens(&folder, args, &write(input)));
        }
        answers.push(answer);
    }
    let plain = &answers[0];
    assert_eq!(plain[0], (0, "42\n".into(), String::new()));
    let codes: Vec<i32> = plain.iter().map(|(code, ..)| *code).collect();
    assert_eq!(
        codes,
        [0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
    );
    for (answer, (name, _)) in answers.iter().zip(WRITERS) {
        for (i, (said, plain)) in answer.iter().zip(plain).enumerate() {
            assert_eq!(said, plain, "{name}: command {i}");
        }
    }
    // What a shell read of a file with a mark, and gave as an argument.
    let said = jlens(
        &folder("argument"),
        &["eval", "--no-input", "\u{feff}1 + 1"],
        b"",
    );
    assert_eq!(said, (0, "2\n".into(), String::new()));
}

/// The application that reads the file may leave the mark in the text, where it is part of the
/// first name. The places of the other diagnostics are those that an editor shows, and their spans
/// those of the file.
#[test]
fn check_warns_about_a_byte_order_mark() {
    let folder = folder("check");
    std::fs::write(folder.join("right.jsonata"), "\u{feff}a + 1").unwrap();
    std::fs::write(folder.join("wrong.jsonata"), "\u{feff}$summ(a)").unwrap();
    let (code, _, said) = jlens(&folder, &["check", "-f", "right.jsonata"], b"");
    assert_eq!(code, 0);
    assert!(said.starts_with("warning[W0104]: "), "{said}");
    let place = "\n --> right.jsonata:1:1\n  |\n1 | a + 1\n  | ^\nright.jsonata: 0 error(s), 1 warning(s)\n";
    assert!(said.ends_with(place), "{said}");
    let args = ["check", "--json", "--deny-warnings", "-f", "wrong.jsonata"];
    let (code, said, _) = jlens(&folder, &args, b"");
    assert_eq!(code, 1);
    let said: serde_json::Value = serde_json::from_str(&said).unwrap();
    let places: Vec<_> = (said.as_array().unwrap().iter())
        .map(|d| {
            [
                &d["code"],
                &d["column"],
                &d["span"]["start"],
                &d["span"]["end"],
            ]
        })
        .map(|place| serde_json::json!(place).to_string())
        .collect();
    assert_eq!(places, [r#"["W0104",1,0,3]"#, r#"["W0202",1,3,8]"#]);
}

/// A line that is not UTF-8 ended the run, "reading input", and those after it were not evaluated,
/// where one that is not JSON is reported. A document alone had no envelope.
#[test]
fn an_input_that_is_no_text_is_invalid_json() {
    let folder = folder("invalid");
    let lines = b"{\"a\": 1}\n{\"a\": \"\xe9\"}\n{\"a\": 3}\n\xff\n{\"a\": 5}";
    std::fs::write(folder.join("lines.ndjson"), lines).unwrap();
    let said = jlens(
        &folder,
        &["eval", "--ndjson", "a", "-i", "lines.ndjson"],
        b"",
    );
    let expected = "line 2: invalid JSON: invalid UTF-8 at line 1 column 8\n\
                    line 4: invalid JSON: invalid UTF-8 at line 1 column 1\n";
    assert_eq!(said, (1, "1\n3\n5\n".into(), expected.into()));
    let (code, said, errors) = jlens(&folder, &["eval", "--ndjson", "--json", "a"], lines);
    assert_eq!((code, errors.as_str()), (1, ""));
    let message = "The input is not valid JSON: invalid UTF-8 at line 1 column";
    let expected = [
        r#"{"ok":true,"line":1,"result":1}"#.to_owned(),
        format!(r#"{{"ok":false,"line":2,"error":{{"code":"U2001","message":"{message} 8"}}}}"#),
        r#"{"ok":true,"line":3,"result":3}"#.to_owned(),
        format!(r#"{{"ok":false,"line":4,"error":{{"code":"U2001","message":"{message} 1"}}}}"#),
        r#"{"ok":true,"line":5,"result":5}"#.to_owned(),
    ];
    assert_eq!(said.lines().collect::<Vec<_>>(), expected);

    let document = b"{\n  \"a\": \"\xe9\"\n}";
    let error = "invalid UTF-8 at line 2 column 9";
    let (code, said, errors) = jlens(&folder, &["eval", "--json", "a"], document);
    let expected = format!(
        "{{\"ok\":false,\"error\":{{\"code\":\"U2001\",\"message\":\"The input is not valid JSON: {error}\"}}}}\n"
    );
    assert_eq!((code, said), (2, expected));
    assert_eq!(errors, format!("error: parsing stdin: {error}\n"));

    // An expression or another file that is no text cannot be read.
    std::fs::write(folder.join("rule.jsonata"), b"a &\n'\xe9'").unwrap();
    for args in [
        &["check", "-f", "rule.jsonata"][..],
        &["eval", "--no-input", "-f", "rule.jsonata"],
        &["schema", "infer", "rule.jsonata"],
    ] {
        let expected = "error: reading rule.jsonata: invalid UTF-8 at line 2 column 2\n";
        let said = jlens(&folder, args, b"");
        assert_eq!(said, (2, String::new(), expected.into()), "{args:?}");
    }
}

/// Each of the diagnostics of one long line wrote it whole: 600 MB of text for 40 KB of
/// expression.
#[test]
fn a_report_grows_with_its_diagnostics() {
    let folder = folder("long");
    for wrong in [500, 1_000] {
        let text = format!("[{}]", vec!["1.a"; wrong].join(","));
        std::fs::write(folder.join("long.jsonata"), &text).unwrap();
        let (code, _, said) = jlens(&folder, &["check", "-f", "long.jsonata"], b"");
        assert_eq!((code, said.matches("error[S0213]").count()), (1, wrong));
        assert!(said.len() < 400 * wrong, "{} bytes", said.len());
    }
}

/// The entries of `jlens.json` that name one schema tell once what its load did not follow.
#[test]
fn the_schema_of_many_entries_is_told_of_once() {
    let folder = folder("entries");
    std::fs::write(
        folder.join("order.schema.json"),
        r#"{"properties": {"total": {"type": "number"}, "customer": {"$ref": "customer.json"}},
            "additionalProperties": false}"#,
    )
    .unwrap();
    let mut entries = serde_json::Map::new();
    for i in 0..5 {
        let rule = format!("rule-{i}.jsonata");
        std::fs::write(folder.join(&rule), "totl > 1").unwrap();
        entries.insert(rule, serde_json::json!({"schema": "order.schema.json"}));
    }
    let configuration = serde_json::Value::Object(entries).to_string();
    std::fs::write(folder.join("jlens.json"), configuration).unwrap();
    let (code, _, said) = jlens(&folder, &["check", "-f", "*.jsonata"], b"");
    assert_eq!(code, 0);
    let count = |text: &str| said.matches(text).count();
    assert_eq!(
        (count("warning[W0201]"), count("not followed")),
        (5, 1),
        "{said}"
    );
}

/// The files in a folder that cannot be listed passed for files with no problem.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_listed_is_an_error() {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let closed = Path::new(env!("CARGO_TARGET_TMPDIR")).join("files/closed/rules/closed");
    let allow = |mode| std::fs::set_permissions(&closed, Permissions::from_mode(mode));
    // A run that stopped halfway left the folder closed, and one that is cannot be removed.
    let _ = allow(0o755);
    let folder = folder("closed");
    std::fs::create_dir_all(&closed).unwrap();
    std::fs::write(closed.join("wrong.jsonata"), "a +").unwrap();
    std::fs::write(folder.join("rules/right.jsonata"), "a").unwrap();
    // As Emacs marks a file that it has open: a link to no file.
    symlink("someone@host.1234", folder.join("rules/.#right.jsonata")).unwrap();
    let args = ["check", "-f", "rules/**/*.jsonata"];
    allow(0o000).unwrap();
    let listed = std::fs::read_dir(&closed).is_ok();
    let said = jlens(&folder, &args, b"");
    allow(0o755).unwrap();
    // The root user lists any folder.
    if !listed {
        let expected = "error: reading rules/closed: Permission denied (os error 13)\n";
        assert_eq!(said, (2, String::new(), expected.into()));
    }
    let (code, _, said) = jlens(&folder, &args, b"");
    assert_eq!(code, 1, "{said}");
    assert!(
        said.ends_with("2 file(s): 1 error(s), 0 warning(s)\n"),
        "{said}"
    );
}
