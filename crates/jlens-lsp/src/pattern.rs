//! Whether a path matches a pattern of `jlens.json`.
//!
//! The syntax is that of the `glob` crate, which checks the patterns as they are read: `*` is a run
//! of characters and `?` one, neither of them a separator, `[a-z]` and `[!a-z]` a character of a set
//! or not, and `**` any folders. Its own matching tries again, for each length of a `*`, each length
//! of those after it, so its time grows with the number of `*` in the exponent: a repository's
//! `jlens.json` whose pattern has eight of them kept the server from answering for 5 s, in a
//! workspace that is not trusted too (0.41 #19).
//!
//! Here only the last `*` and the last `**` are given more: what an earlier one could take, the last
//! can. So a path takes at most as many steps as its length times the pattern's.

/// What a pattern asks of a path at one place.
#[derive(Debug, Clone)]
enum Token {
    /// This character.
    One(char),
    /// `?`: any character but a separator.
    Any,
    /// `[…]` or `[!…]`: a character within one of the ranges or, the second, within none, and no
    /// separator.
    Set(Vec<(char, char)>, bool),
    /// `*`: any characters but separators, or none.
    Run,
    /// `**`: any folders, or none; at the end of a pattern, whatever is left of the path.
    Folders,
}

/// A pattern that `glob::Pattern::new` takes, taken apart once for all the paths it is asked about.
#[derive(Debug, Clone)]
pub struct Pattern(Vec<Token>);

impl Pattern {
    pub fn new(pattern: &str) -> Self {
        Pattern(tokens(pattern))
    }

    /// Whether the characters `path`, whose names a `/` separates, match the pattern, as
    /// `glob::Pattern::matches_with` tells it where a separator must be matched by one. On Windows,
    /// a `\` is a separator too.
    pub fn matches(&self, path: &[char], case_sensitive: bool) -> bool {
        matches(&self.0, path, case_sensitive)
    }
}

/// The [`key`] of the one path that `pattern` matches, where it has no wildcard.
pub fn one_path(pattern: &str, case_sensitive: bool) -> Option<String> {
    (!pattern.contains(['*', '?', '['])).then(|| key(pattern, case_sensitive))
}

/// `path` as a pattern reads it: two are one path to a pattern when their keys are equal.
pub fn key(path: &str, case_sensitive: bool) -> String {
    let same = |c: char| match c {
        c if is_separator(c) => '/',
        c if case_sensitive => c,
        c => c.to_ascii_lowercase(),
    };
    path.chars().map(same).collect()
}

fn matches(tokens: &[Token], path: &[char], case_sensitive: bool) -> bool {
    let (mut token, mut at) = (0, 0);
    // The token after the last `*`, and after the last `**`, with where in the path each ends.
    let mut run: Option<(usize, usize)> = None;
    let mut folders: Option<(usize, usize)> = None;
    loop {
        match (tokens.get(token), path.get(at)) {
            (Some(Token::Run), _) => {
                token += 1;
                run = Some((token, at));
                continue;
            }
            (Some(Token::Folders), _) => {
                token += 1;
                folders = Some((token, at));
                run = None;
                continue;
            }
            (None, None) => return true,
            (Some(asked), Some(&c)) if is(asked, c, case_sensitive) => {
                token += 1;
                at += 1;
                continue;
            }
            _ => {}
        }
        // The last `*` takes one more character, or the last `**` one more folder.
        if let Some((after, end)) = &mut run
            && path.get(*end).is_some_and(|c| !is_separator(*c))
        {
            *end += 1;
            (token, at) = (*after, *end);
            continue;
        }
        run = None;
        let Some((after, end)) = &mut folders else {
            return false;
        };
        if *end == path.len() {
            return false;
        }
        let folder = path[*end..].iter().position(|c| is_separator(*c));
        *end = folder.map_or(path.len(), |length| *end + length + 1);
        (token, at) = (*after, *end);
    }
}

fn is_separator(c: char) -> bool {
    std::path::is_separator(c)
}

/// Whether the character `c` is one that `asked`, neither `*` nor `**`, takes.
fn is(asked: &Token, c: char, case_sensitive: bool) -> bool {
    match asked {
        Token::One(one) if is_separator(*one) => is_separator(c),
        Token::One(one) if case_sensitive => c == *one,
        Token::One(one) => c.eq_ignore_ascii_case(one),
        _ if is_separator(c) => false,
        Token::Any => true,
        Token::Set(ranges, but) => {
            let mut ranges = ranges.iter();
            *but != ranges.any(|range| within(*range, c, case_sensitive))
        }
        Token::Run | Token::Folders => false,
    }
}

/// Whether `c` is between the ends of a range, or without its case, where that counts for nothing
/// and both ends are letters.
fn within((first, last): (char, char), c: char, case_sensitive: bool) -> bool {
    if (first..=last).contains(&c) {
        return true;
    }
    if case_sensitive || first == last {
        return !case_sensitive && c.eq_ignore_ascii_case(&first);
    }
    let lower = |c: char| c.to_ascii_lowercase();
    first.is_ascii_alphabetic()
        && last.is_ascii_alphabetic()
        && (lower(first)..=lower(last)).contains(&lower(c))
}

/// Takes a pattern apart, one that `glob::Pattern::new` takes.
fn tokens(pattern: &str) -> Vec<Token> {
    let pattern: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while let Some(&c) = pattern.get(at) {
        at += 1;
        let next = pattern.get(at).copied();
        tokens.push(match c {
            '?' => Token::Any,
            '*' if next == Some('*') => {
                // With the separator that ends it, as the folders it stands for have theirs.
                at += 1 + usize::from(pattern.get(at + 1).is_some_and(|c| is_separator(*c)));
                Token::Folders
            }
            '*' => Token::Run,
            '[' => {
                let but = next == Some('!');
                let start = at + usize::from(but);
                // A `]` that comes first is one of the characters.
                let length = (pattern.iter().skip(start + 1)).position(|c| *c == ']');
                let end = length.map_or(pattern.len(), |length| start + 1 + length);
                at = end + 1;
                Token::Set(ranges(&pattern[start.min(end)..end]), but)
            }
            c => Token::One(c),
        });
    }
    tokens
}

/// The characters between brackets: `a-z` is a range, and any other character one of its own.
fn ranges(set: &[char]) -> Vec<(char, char)> {
    let mut ranges = Vec::new();
    let mut rest = set;
    while let Some(&first) = rest.first() {
        let (last, length) = match rest {
            [_, '-', last, ..] => (*last, 3),
            _ => (first, 1),
        };
        ranges.push((first, last));
        rest = &rest[length..];
    }
    ranges
}

#[cfg(test)]
mod tests {
    use glob::{MatchOptions, Pattern};
    use proptest::prelude::*;

    /// What the pattern says of the path, as a wildcard is matched and, where it has none, as a path
    /// is looked up.
    fn matches(pattern: &str, path: &str, case_sensitive: bool) -> bool {
        let characters: Vec<char> = path.chars().collect();
        let said = super::Pattern::new(pattern).matches(&characters, case_sensitive);
        if let Some(only) = super::one_path(pattern, case_sensitive) {
            let same = only == super::key(path, case_sensitive);
            assert_eq!(same, said, "{pattern:?} on {path:?}, {case_sensitive}");
        }
        said
    }

    /// What the `glob` crate says, and whether the pattern is one.
    fn by_glob(pattern: &str, path: &str, case_sensitive: bool) -> Option<bool> {
        let options = MatchOptions {
            case_sensitive,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        };
        let pattern = Pattern::new(pattern).ok()?;
        Some(pattern.matches_with(path, options))
    }

    #[test]
    fn patterns_match_as_the_glob_crate_matches_them() {
        let paths = [
            "",
            "a",
            "b",
            "A",
            "a.jsonata",
            "a/b",
            "a/b/c",
            "b/a",
            "a/a/a",
            "ab/ba/ab",
            ".a",
            "-",
            "]",
            "!",
            "é",
            "a/é/b",
            "Z",
            "_",
            "a/.b/c",
            "a\\b",
            "*",
        ];
        let patterns = [
            "",
            "*",
            "**",
            "**/",
            "?",
            "a",
            "A",
            "*a",
            "a*",
            "*a*",
            "**/*",
            "**/a",
            "a/**",
            "a/**/",
            "a/**/c",
            "**/b/**",
            "**/**/a",
            "a/*/c",
            "a/**/**/c",
            "*/*",
            "a//b",
            "/a",
            "a/",
            "[a]",
            "[!a]",
            "[a-c]",
            "[A-C]",
            "[!a-c]",
            "[]]",
            "[!]]",
            "[a-]",
            "[-a]",
            "[!-a]",
            "[a-c-e]",
            "[Z-a]",
            "[_-a]",
            "[é]",
            "?/?",
            "[a/b]",
            "[!/]b",
            "a[/]b",
            "*.jsonata",
            "*b/*b*/a?",
            "[*]",
            "[?]",
            "a\\b",
            "**/*a*/**/*b*",
            "[!!]",
            "[[]",
            "**/é/*",
        ];
        for pattern in patterns {
            for path in paths {
                for case_sensitive in [false, true] {
                    let expected = by_glob(pattern, path, case_sensitive);
                    let expected = expected.unwrap_or_else(|| panic!("{pattern}: no pattern"));
                    let said = matches(pattern, path, case_sensitive);
                    assert_eq!(said, expected, "{pattern:?} on {path:?}, {case_sensitive}");
                }
            }
        }
    }

    /// Each `*` more took four times as long (0.41 #19): with twenty of them, longer than anyone
    /// waits. Trying again only the last takes a few thousand steps.
    #[test]
    fn a_pattern_of_many_stars_is_told_at_once() {
        let names = "a".repeat(200);
        for (pattern, path, expected) in [
            ("*a".repeat(20) + "b", names.clone(), false),
            ("*a".repeat(20) + "*", names.clone(), true),
            (
                "**/a*a*/".repeat(20) + "b",
                format!("{names}/").repeat(60) + "c",
                false,
            ),
            (
                "**/a*a*/".repeat(20) + "b",
                format!("{names}/").repeat(60) + "b",
                true,
            ),
            (
                "**/*a*a*a*a*a*a*b/**/*".to_owned(),
                format!("{names}/").repeat(60) + "b",
                false,
            ),
        ] {
            assert!(Pattern::new(&pattern).is_ok());
            assert_eq!(matches(&pattern, &path, false), expected, "{pattern}");
        }
    }

    fn pieces(of: &'static [&'static str], most: usize) -> impl Strategy<Value = String> {
        prop::collection::vec(prop::sample::select(of), 0..most).prop_map(|p| p.concat())
    }

    proptest! {
        #[test]
        fn any_pattern_matches_as_the_glob_crate_matches_it(
            pattern in pieces(&["a", "b", "B", "/", "*", "**/", "/**", "?", "[ab]", "[!a]", "[a-b]", "[]", "]", "."], 9),
            path in pieces(&["a", "b", "A", "ab", "ba", "/", ".", "]"], 9),
            case_sensitive in any::<bool>(),
        ) {
            if let Some(expected) = by_glob(&pattern, &path, case_sensitive) {
                prop_assert_eq!(matches(&pattern, &path, case_sensitive), expected);
            }
        }
    }
}
