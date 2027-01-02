//! Runs the commands of `jlens` that the book and the READMEs show, and compares what each one
//! prints with what the page shows (0.41.1 #5).
//!
//! - In a `text` block, a line that starts with `$ ` is a command, and the lines after it, up to
//!   the next one, are all that it prints: the lines of standard output and those of standard
//!   error, each in their order, as a terminal shows both. `…` stands for any text within a line,
//!   and alone on a line for one or more lines that the page leaves out.
//! - In an `sh` block, which shows commands alone, each that starts with `jlens` must succeed, with
//!   no warning, but for one whose comment says how it ends (`# exit code 1: …`).
//!
//! The commands of a page run in order, in a folder of the page's own. It starts as a copy of
//! `fixtures/` and of the page's files, those in `docs/examples/` under the page's path
//! (`guides/cli/` for `docs/src/guides/cli.md`), and keeps what each command writes for the next.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;

/// The pages outside the book that show commands, and the folder of `docs/examples/` with the files
/// of each.
const READMES: &[(&str, &str)] = &[
    ("README.md", "readme"),
    ("crates/jlens-cli/README.md", "jlens-cli"),
    ("crates/jlens-cli/npm/README.md", "jlens-cli"),
];

#[test]
fn the_commands_of_the_pages_give_what_these_show() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut pages: Vec<(String, String)> = READMES
        .iter()
        .map(|&(page, files)| (page.to_owned(), files.to_owned()))
        .collect();
    for page in files_of(&root.join("docs/src")) {
        if let Some(files) = page.strip_suffix(".md") {
            pages.push((format!("docs/src/{page}"), files.to_owned()));
        }
    }
    let (mut ran, mut failures) = (0, Vec::new());
    for (page, files) in &pages {
        let text = fs::read_to_string(root.join(page)).unwrap();
        let commands = commands(&text);
        if commands.is_empty() {
            continue;
        }
        let folder = folder(&root, page, files);
        for command in &commands {
            ran += 1;
            if let Err(why) = run(command, &folder) {
                failures.push(format!("{page}:{}: {}\n{why}", command.line, command.text));
            }
        }
    }
    assert!(failures.is_empty(), "\n\n{}\n", failures.join("\n\n"));
    assert!(
        ran > 30,
        "only {ran} commands found: are they written otherwise?"
    );
}

/// A command that a page shows.
struct Shown {
    /// The line of the page that it is on.
    line: usize,
    text: String,
    /// What the page says that it prints; `None` in an `sh` block, which does not say.
    output: Option<Vec<String>>,
}

/// The commands of a page's `text` and `sh` blocks.
fn commands(page: &str) -> Vec<Shown> {
    let mut found: Vec<Shown> = Vec::new();
    let mut lines = page.lines().zip(1..);
    while let Some((line, _)) = lines.next() {
        let fence = line.trim_start();
        let ticks = fence.len() - fence.trim_start_matches('`').len();
        if ticks < 3 {
            continue;
        }
        let indent = line.len() - fence.len();
        let (ticks, language) = fence.split_at(ticks);
        let shell = language == "sh";
        // The last command of the block, while the lines after it are its output.
        let mut open = false;
        while let Some((line, number)) = lines.next() {
            if line.trim_start().starts_with(ticks) {
                break;
            }
            let line = line.get(indent..).unwrap_or_default();
            let command = match language {
                "text" => line.strip_prefix("$ "),
                "sh" => line.starts_with("jlens ").then_some(line),
                _ => None,
            };
            if let Some(command) = command {
                let mut text = command.to_owned();
                while text.ends_with('\\') {
                    let Some((more, _)) = lines.next() else { break };
                    text.push('\n');
                    text.push_str(more.get(indent..).unwrap_or_default());
                }
                found.push(Shown {
                    line: number,
                    text,
                    output: (!shell).then(Vec::new),
                });
                open = true;
            } else if open && let Some(output) = found.last_mut().and_then(|c| c.output.as_mut()) {
                output.push(line.to_owned());
            }
        }
    }
    found
}

/// Runs a command in `folder`, and says how it gives something else than what the page shows.
fn run(shown: &Shown, folder: &Path) -> Result<(), String> {
    let Line {
        words,
        file,
        comment,
    } = words(&shown.text)?;
    let Some(("jlens", arguments)) = words.split_first().map(|(name, rest)| (&**name, rest)) else {
        return Err("only `jlens` is run here".to_owned());
    };
    // The language server talks to an editor.
    if arguments.first().is_some_and(|command| command == "lsp") {
        return Ok(());
    }
    let out = Command::cargo_bin("jlens")
        .unwrap()
        .current_dir(folder)
        .args(arguments)
        .write_stdin("")
        .output()
        .unwrap();
    let code = out.status.code().unwrap_or(-1);
    let mut stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    if let Some(file) = file {
        fs::write(folder.join(file), std::mem::take(&mut stdout)).unwrap();
    }
    let printed = format!("--- printed, with exit code {code}\n{stdout}{stderr}");
    let Some(output) = &shown.output else {
        let warned = stderr.lines().any(|line| line.starts_with("warning"));
        let told = comment.strip_prefix("exit code ");
        let expected = told.and_then(|told| told.split(':').next()).unwrap_or("0");
        return (code.to_string() == expected && !warned)
            .then_some(())
            .ok_or(printed);
    };
    let output = output.join("\n");
    // 2 is a usage problem, or a file that is not there.
    if (code == 0 || code == 1)
        && same_lines(
            &lines(&output),
            &lines(&slashes(&stdout)),
            &lines(&slashes(&stderr)),
        )
    {
        return Ok(());
    }
    Err(format!("--- shown\n{}\n{printed}", output.trim_end()))
}

/// The output as the pages write it: with `/` in the paths that a pattern gives on Windows.
fn slashes(text: &str) -> String {
    let mut text = text.to_owned();
    if cfg!(windows) {
        for folder in ["rules", "samples", "tests"] {
            text = text.replace(&format!("{folder}\\"), &format!("{folder}/"));
        }
    }
    text
}

/// The lines of a text, without the empty ones at its end.
fn lines(text: &str) -> Vec<&str> {
    text.trim_end().lines().collect()
}

/// Whether `shown` has the lines of `out` and those of `err`, each in their order.
fn same_lines(shown: &[&str], out: &[&str], err: &[&str]) -> bool {
    let Some((first, rest)) = shown.split_first() else {
        return out.is_empty() && err.is_empty();
    };
    let cut = first.trim() == "…";
    let after = |line: &str, out: &[&str], err: &[&str]| {
        (cut || same_line(first, line))
            && (same_lines(rest, out, err) || cut && same_lines(shown, out, err))
    };
    matches!(out, [line, more @ ..] if after(line, more, err))
        || matches!(err, [line, more @ ..] if after(line, out, more))
}

/// Whether `line` is `shown`, where `…` stands for any text.
fn same_line(shown: &str, line: &str) -> bool {
    let Some((first, shown)) = shown.split_once('…') else {
        return shown == line;
    };
    let Some(mut line) = line.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = shown.split('…').collect();
    let last = parts.pop().unwrap_or_default();
    for part in parts {
        let Some((_, after)) = line.split_once(part) else {
            return false;
        };
        line = after;
    }
    line.ends_with(last)
}

/// A command as a POSIX shell reads it.
#[derive(Debug, PartialEq)]
struct Line {
    words: Vec<String>,
    /// Where `>` sends the standard output.
    file: Option<String>,
    comment: String,
}

/// Reads a command as a shell does. What the shell would replace is refused: `jlens` would be given
/// another text than the one that the page shows. A pattern such as `samples/*.json` goes to
/// `jlens`, which expands it as the shell does.
fn words(command: &str) -> Result<Line, String> {
    let refused = |c: char| {
        Err(format!(
            "a shell does not read this {c:?} as it is: use '…'"
        ))
    };
    let (mut words, mut word, mut redirected) = (Vec::new(), None::<String>, None);
    let mut comment = String::new();
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let word = word.get_or_insert_default();
                word.extend(chars.by_ref().take_while(|&c| c != '\''));
            }
            '"' => {
                let word = word.get_or_insert_default();
                while let Some(c) = chars.next().filter(|&c| c != '"') {
                    match c {
                        '$' | '`' => return refused(c),
                        '\\' => match chars.next() {
                            Some('\n') | None => {}
                            Some(c @ ('$' | '`' | '"' | '\\')) => word.push(c),
                            Some(c) => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(c) => word.get_or_insert_default().push(c),
            },
            '$' | '`' | '(' | ')' | ';' | '&' | '|' | '<' => return refused(c),
            '#' if word.is_none() => comment = chars.by_ref().collect::<String>().trim().to_owned(),
            '>' => {
                words.extend(word.take());
                redirected = Some(words.len());
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    let file = match redirected {
        Some(at) if at < words.len() => Some(words.remove(at)),
        Some(_) => return Err("no file after the `>`".to_owned()),
        None => None,
    };
    Ok(Line {
        words,
        file,
        comment,
    })
}

/// The folder in which the commands of `page` run, made again.
fn folder(root: &Path, page: &str, files: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("guide")
        .join(page.replace(['/', '.'], "-"));
    let _ = fs::remove_dir_all(&folder);
    copy(&root.join("fixtures"), &folder.join("fixtures"));
    let files = root.join("docs/examples").join(files);
    if files.is_dir() {
        copy(&files, &folder);
    }
    folder
}

fn copy(from: &Path, to: &Path) {
    for file in files_of(from) {
        let to = to.join(&file);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from.join(&file), to).unwrap();
    }
}

/// The files under a folder, in order, by their paths in it, with `/`.
fn files_of(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if entry.path().is_dir() {
            let inside = files_of(&entry.path());
            found.extend(inside.into_iter().map(|file| format!("{name}/{file}")));
        } else {
            found.push(name);
        }
    }
    found.sort();
    found
}

#[test]
fn a_command_is_read_as_a_shell_reads_it() {
    let line = |words: &[&str], file: Option<&str>, comment: &str| Line {
        words: words.iter().map(|&word| word.to_owned()).collect(),
        file: file.map(str::to_owned),
        comment: comment.to_owned(),
    };
    assert_eq!(
        words(r#"jlens eval '$sum(a)' "b \$c \d \"e\"" \'f g'h'"i"   # j 'k"#),
        Ok(line(
            &["jlens", "eval", "$sum(a)", r#"b $c \d "e""#, "'f", "ghi"],
            None,
            "j 'k"
        ))
    );
    assert_eq!(
        words("jlens eval \\\n  a#b '' > out.json -c"),
        Ok(line(
            &["jlens", "eval", "a#b", "", "-c"],
            Some("out.json"),
            ""
        ))
    );
    // The shell puts nothing in the place of `$sum` and `$rate`, which it does not know: the page of
    // `jlens reads` had this command, and the answer of another (the review of 0.41.0, 39).
    for refused in [
        r#"jlens reads "$sum(a)""#,
        "jlens reads $a",
        "jlens reads a|b",
    ] {
        assert!(words(refused).is_err(), "{refused}");
    }
}

#[test]
fn what_a_page_leaves_out_is_told_from_what_it_gets_wrong() {
    assert!(same_line("a … c", "a b c"));
    assert!(same_line("a … c … e", "a b c d e"));
    assert!(!same_line("a … c", "a b d"));
    assert!(!same_line("a", "a b"));
    let same = |shown: &[&str], out: &[&str], err: &[&str]| same_lines(shown, out, err);
    assert!(same(&["1", "warned", "2"], &["1", "2"], &["warned"]));
    assert!(!same(&["2", "1"], &["1", "2"], &[]));
    assert!(!same(&["1", "2"], &["1", "2"], &["warned"]));
    assert!(same(&["1", "  …", "4"], &["1", "2", "3", "4"], &[]));
    assert!(!same(&["1", "…", "2"], &["1", "2"], &[]));
}
