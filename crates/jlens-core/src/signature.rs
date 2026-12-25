//! Function signatures such as `<s-nn?:s>`. Ported from jsonata-js `src/signature.js` (MIT).
//!
//! A signature lists one symbol per parameter:
//!
//! | Symbol | Type |
//! |---|---|
//! | `s` `n` `b` `l` `o` | string, number, boolean, null, object |
//! | `a` | array (a non-array argument is wrapped in one) |
//! | `f` | function |
//! | `j` | any JSON value |
//! | `x` | any value |
//! | `(sn)` | a choice of types |
//!
//! Modifiers follow a symbol: `?` (optional), `+` (one or more), `-` (use the context value
//! when the argument is missing). `a<n>` and `f<n:n>` add a type parameter. The return type
//! after `:` is accepted but not checked, as in the reference implementation.

use serde::Serialize;

use crate::error::{Error, Result};
use crate::parser::NODE;
use crate::value::{Value, Visits};

/// A parsed function signature.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Signature {
    /// The signature text, including the angle brackets.
    pub definition: String,
    /// The parameters, in order.
    pub params: Vec<Param>,
}

/// One parameter of a [`Signature`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Param {
    /// The type symbol (`s`, `n`, `a`, ...) or a choice such as `(sn)`.
    pub ty: String,
    /// The argument-type symbols this parameter accepts, as a regular-expression fragment over
    /// type symbols (for example `[sm]?`). `m` stands for a missing (undefined) argument.
    pub pattern: String,
    /// When the argument is missing, the context value is used instead (`-` modifier).
    pub context: bool,
    /// The pattern the context value must match when it is substituted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_pattern: Option<String>,
    /// The parameter expects an array; a single value is wrapped in an array.
    pub array: bool,
    /// Type parameter of `a<...>` or `f<...>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
}

impl Signature {
    /// Parses a signature. On error, the error's `offset` detail is the character offset in
    /// `definition` where the problem was found.
    pub fn parse(definition: &str) -> Result<Self> {
        Signature::parse_within(definition, &mut Visits::unwatched())?
    }

    /// [`Signature::parse`] within an evaluation's limits, which fail the outer `Result`: each
    /// parameter counts as a node of the tree. The lexer counted the characters.
    pub(crate) fn parse_within(definition: &str, visits: &mut Visits<'_>) -> Result<Result<Self>> {
        let chars: Vec<char> = definition.chars().collect();
        let mut params: Vec<Param> = Vec::new();
        let mut position = 1;
        while position < chars.len() {
            let symbol = chars[position];
            let before = params.len();
            if symbol == ':' {
                break;
            }
            match symbol {
                's' | 'n' | 'b' | 'l' | 'o' => {
                    params.push(Param::new(symbol, format!("[{symbol}m]")))
                }
                'a' => {
                    let mut p = Param::new('a', "[asnblfom]".into());
                    p.array = true;
                    params.push(p);
                }
                'f' => params.push(Param::new('f', "f".into())),
                'j' => params.push(Param::new('j', "[asnblom]".into())),
                'x' => params.push(Param::new('x', "[asnblfom]".into())),
                '-' => {
                    if let Some(prev) = params.last_mut() {
                        prev.context = true;
                        // The pattern so far, which begins with what an earlier `-` took of it.
                        let context = prev.context_pattern.get_or_insert_default();
                        context.push_str(&prev.pattern[context.len()..]);
                        prev.pattern.push('?');
                    }
                }
                '?' | '+' => {
                    if let Some(prev) = params.last_mut() {
                        prev.pattern.push(symbol);
                    }
                }
                '(' => {
                    let end = closing(&chars, position, '(', ')');
                    let choice: String = chars[position + 1..end.min(chars.len())].iter().collect();
                    if choice.contains('<') {
                        return Ok(Err(Error::new("S0402")
                            .with("value", choice)
                            .with("offset", position)));
                    }
                    params.push(Param {
                        ty: format!("({choice})"),
                        pattern: format!("[{choice}m]"),
                        ..Param::new('x', String::new())
                    });
                    position = end;
                }
                '<' => {
                    let prev_ty = params.last().map(|p| p.ty.clone()).unwrap_or_default();
                    if prev_ty == "a" || prev_ty == "f" {
                        let end = closing(&chars, position, '<', '>');
                        let subtype: String =
                            chars[position + 1..end.min(chars.len())].iter().collect();
                        if let Some(prev) = params.last_mut() {
                            prev.subtype = Some(subtype);
                        }
                        position = end;
                    } else {
                        let value = if prev_ty.is_empty() {
                            serde_json::Value::Null
                        } else {
                            prev_ty.into()
                        };
                        return Ok(Err(Error::new("S0401")
                            .with("value", value)
                            .with("offset", position)));
                    }
                }
                _ => {}
            }
            visits.add((params.len() - before) * NODE)?;
            position += 1;
        }
        Ok(Ok(Signature {
            definition: definition.to_owned(),
            params,
        }))
    }
}

/// How many arguments a [`Param`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    /// Exactly one.
    One,
    /// None or one (`?`, or `-`, where the context value stands for a missing argument).
    Optional,
    /// One or more (`+`).
    OneOrMore,
}

impl Repeat {
    fn min(self) -> usize {
        usize::from(self != Repeat::Optional)
    }

    fn max(self) -> usize {
        match self {
            Repeat::OneOrMore => usize::MAX,
            _ => 1,
        }
    }
}

/// The set of symbols of a parameter pattern (`[sm]?` gives `sm`) and its quantifier (`?`).
///
/// jsonata-js pastes a choice into a regular expression's class, so a `]` in it ends the class:
/// `(s]?)` gives `[s]?m]`, where `m]` must follow in the argument types, which hold no `]`. A
/// pattern with more than a quantifier after its class gives no symbol and no quantifier: the
/// parameter matches no argument, and every call fails with `T0410`, as in jsonata-js.
fn split_pattern(pattern: &str) -> (&str, &str) {
    match pattern.strip_prefix('[') {
        Some(rest) => {
            let close = rest.find(']').unwrap_or(rest.len());
            let quantifier = &rest[(close + 1).min(rest.len())..];
            if quantifier.chars().all(|c| c == '?' || c == '+') {
                (&rest[..close], quantifier)
            } else {
                ("", "")
            }
        }
        None => pattern.split_at(pattern.len().min(1)),
    }
}

impl Param {
    /// The argument-type symbols this parameter accepts, `m` standing for a missing argument:
    /// the set of [`Param::pattern`].
    pub fn symbols(&self) -> &str {
        self.piece().0
    }

    /// How many arguments this parameter takes.
    pub fn repeat(&self) -> Repeat {
        self.piece().1
    }

    /// The symbols and the repetition, from one pass over the pattern: a signature is checked
    /// at every call of a function that has one.
    fn piece(&self) -> (&str, Repeat) {
        let (set, quantifier) = split_pattern(&self.pattern);
        let repeat = if quantifier.contains('+') {
            Repeat::OneOrMore
        } else if quantifier.contains('?') {
            Repeat::Optional
        } else {
            Repeat::One
        };
        (set, repeat)
    }
}

/// Matches `args` arguments against `params` as jsonata-js matches the regular expression it
/// builds from a signature: each parameter takes as many arguments as it can while the
/// following ones still match. `repeat` says how many arguments a parameter takes, and
/// `accepts(param, index)` whether it accepts the argument at `index`.
///
/// Returns the range of arguments each parameter takes or, when the arguments do not match,
/// the index jsonata-js reports: where the longest run of parameters that match from the first
/// argument ends.
///
/// The match takes time in `params × args`, where a backtracking one can take exponential time
/// (twenty `n+` against forty arguments), and it does not recurse. Arguments whose table of
/// `params × args` bits a target cannot index, or that takes more than 16 MiB, do not match,
/// at the first argument.
pub fn match_arguments<P>(
    params: &[P],
    args: usize,
    repeat: impl Fn(&P) -> Repeat,
    accepts: impl Fn(&P, usize) -> bool,
) -> std::result::Result<Vec<(usize, usize)>, usize> {
    let mut visits = Visits::unwatched();
    match_arguments_within(params, args, repeat, accepts, &mut visits).unwrap_or(Err(0))
}

/// [`match_arguments`] within an evaluation's limits: the table it allocates counts a visit per
/// 64 bits before it is allocated, and its rows a visit per cell they fill (0.38 #31).
pub(crate) fn match_arguments_within<P>(
    params: &[P],
    args: usize,
    repeat: impl Fn(&P) -> Repeat,
    accepts: impl Fn(&P, usize) -> bool,
    visits: &mut Visits<'_>,
) -> Result<std::result::Result<Vec<(usize, usize)>, usize>> {
    // Most calls match with each parameter taking every argument it accepts, the first path a
    // backtracking match tries.
    let mut spans = Vec::with_capacity(params.len());
    let mut pos = 0;
    for p in params {
        let r = repeat(p);
        let start = pos;
        while pos - start < r.max() && pos < args && accepts(p, pos) {
            pos += 1;
        }
        if pos - start < r.min() {
            break;
        }
        spans.push((start, pos));
    }
    if spans.len() == params.len() && pos == args {
        return Ok(Ok(spans));
    }
    let Some(mut table) = Table::new(params.len(), args, visits)? else {
        return Ok(Err(0));
    };
    if table.fill(params, &repeat, &accepts, true, visits)? {
        return Ok(table.spans(params, &repeat, &accepts).ok_or(0));
    }
    // Freed before the second is made, which would double what the match holds.
    drop(table);
    // The longest run of parameters that match from the first argument, found forward: the
    // positions where the parameters so far can end.
    let mut reach = vec![false; args + 1];
    reach[0] = true;
    let mut matched = 0;
    for p in params {
        visits.add(args + 1)?;
        let r = repeat(p);
        let mut next: Vec<bool> = reach
            .iter()
            .map(|&r0| r0 && r == Repeat::Optional)
            .collect();
        // Whether a run of accepted arguments that started at a reached position ends at `q`.
        let mut run = false;
        for q in 1..=args {
            let ok = accepts(p, q - 1);
            let one = ok && reach[q - 1];
            run = ok && (run || reach[q - 1]);
            if one || (r == Repeat::OneOrMore && run) {
                next[q] = true;
            }
        }
        if !next.contains(&true) {
            break;
        }
        reach = next;
        matched += 1;
    }
    if matched == 0 {
        return Ok(Err(0));
    }
    let prefix = &params[..matched];
    drop(reach);
    let Some(mut table) = Table::new(prefix.len(), args, visits)? else {
        return Ok(Err(0));
    };
    table.fill(prefix, &repeat, &accepts, false, visits)?;
    let spans = table.spans(prefix, &repeat, &accepts).unwrap_or_default();
    Ok(Err(spans.last().map_or(0, |span| span.1)))
}

/// Whether the parameters from `i` on match the arguments from `pos` on, a bit for each pair.
struct Table {
    width: usize,
    args: usize,
    bits: Vec<u64>,
}

impl Table {
    /// The most words a table takes, 16 MiB: a signature of 100,000 optional parameters,
    /// matched against as many arguments, made a table of 1.3 GiB, before any limit but
    /// `max_steps` bounded it (0.40 #28). A signature written by hand takes a few bits.
    const MAX_WORDS: usize = 1 << 21;

    /// The table, or `None` when its bits are more than a `usize` counts, as on a 32-bit
    /// target, where the product wrapped to a table too small for its indexes (0.38 #23). Its
    /// words count as visits before they are allocated; `U1001` when they are more than
    /// [`Table::MAX_WORDS`].
    fn new(params: usize, args: usize, visits: &mut Visits<'_>) -> Result<Option<Self>> {
        let Some(width) = args.checked_add(1) else {
            return Ok(None);
        };
        let Some(bits) = params.checked_add(1).and_then(|p| p.checked_mul(width)) else {
            return Ok(None);
        };
        let words = bits.div_ceil(64);
        if words > Table::MAX_WORDS {
            return Err(Error::new("U1001").with(
                "message",
                format!(
                    "Matching the arguments against the signature would take a table of more \
                     than {} bytes",
                    Table::MAX_WORDS * 8
                ),
            ));
        }
        visits.add(words)?;
        Ok(Some(Table {
            width,
            args,
            bits: vec![0; words],
        }))
    }

    fn get(&self, i: usize, pos: usize) -> bool {
        let bit = i * self.width + pos;
        self.bits[bit / 64] & (1 << (bit % 64)) != 0
    }

    fn set(&mut self, i: usize, pos: usize) {
        let bit = i * self.width + pos;
        self.bits[bit / 64] |= 1 << (bit % 64);
    }

    /// Fills the table from the last parameter back; `anchored`, the match must take every
    /// argument. Returns whether all the parameters match from the first argument.
    fn fill<P>(
        &mut self,
        params: &[P],
        repeat: &impl Fn(&P) -> Repeat,
        accepts: &impl Fn(&P, usize) -> bool,
        anchored: bool,
        visits: &mut Visits<'_>,
    ) -> Result<bool> {
        let args = self.args;
        for pos in 0..=args {
            if !anchored || pos == args {
                self.set(params.len(), pos);
            }
        }
        for (i, p) in params.iter().enumerate().rev() {
            visits.add(args + 1)?;
            let r = repeat(p);
            // Whether this parameter can take one or more arguments from `pos + 1` on.
            let mut more = false;
            for pos in (0..=args).rev() {
                let take = pos < args
                    && accepts(p, pos)
                    && (self.get(i + 1, pos + 1) || (r == Repeat::OneOrMore && more));
                more = take;
                if take || (r == Repeat::Optional && self.get(i + 1, pos)) {
                    self.set(i, pos);
                }
            }
        }
        Ok(self.get(0, 0))
    }

    /// The ranges of the greedy match the filled table allows: each parameter takes as many
    /// arguments as it can while the following ones still match.
    fn spans<P>(
        &self,
        params: &[P],
        repeat: &impl Fn(&P) -> Repeat,
        accepts: &impl Fn(&P, usize) -> bool,
    ) -> Option<Vec<(usize, usize)>> {
        let mut spans = Vec::with_capacity(params.len());
        let mut pos = 0;
        for (i, p) in params.iter().enumerate() {
            let r = repeat(p);
            let mut run = 0;
            while run < r.max() && pos + run < self.args && accepts(p, pos + run) {
                run += 1;
            }
            let n = (r.min()..=run).rev().find(|&n| self.get(i + 1, pos + n))?;
            spans.push((pos, pos + n));
            pos += n;
        }
        Some(spans)
    }
}

fn array_type_name(subtype: &str) -> &'static str {
    match subtype {
        "a" => "arrays",
        "b" => "booleans",
        "f" => "functions",
        "n" => "numbers",
        "o" => "objects",
        "s" => "strings",
        _ => "values",
    }
}

impl Signature {
    /// The parameters, of the first 64, whose type is a string or a choice that takes one, by
    /// bit: a built-in reads the strings they take.
    pub(crate) fn texts(&self) -> u64 {
        self.params
            .iter()
            .take(64)
            .enumerate()
            .filter(|(_, p)| p.ty.contains('s'))
            .fold(0, |mask, (i, _)| mask | 1 << i)
    }

    /// Checks `args` against the signature and returns them adjusted: missing context
    /// arguments are filled in and single values are wrapped where an array is expected. The
    /// match and the items of an `a<T>` argument count as `visits`.
    pub(crate) fn validate<'a>(
        &self,
        args: Vec<Value<'a>>,
        context: &Value<'a>,
        visits: &mut Visits<'_>,
    ) -> Result<Vec<Value<'a>>> {
        self.check(args, context, visits, false)
    }

    /// [`Self::validate`] for a host function, which gets what the signature promises: the
    /// context value an array parameter takes is checked and wrapped as an argument is, where
    /// jsonata-js and the built-ins pass it as it is (`compatibility.md`).
    pub(crate) fn validate_host<'a>(
        &self,
        args: Vec<Value<'a>>,
        context: &Value<'a>,
        visits: &mut Visits<'_>,
    ) -> Result<Vec<Value<'a>>> {
        self.check(args, context, visits, true)
    }

    fn check<'a>(
        &self,
        args: Vec<Value<'a>>,
        context: &Value<'a>,
        visits: &mut Visits<'_>,
        host: bool,
    ) -> Result<Vec<Value<'a>>> {
        // Each parameter and argument is a visit, counted before they are read: the greedy
        // match took a signature of 10,000 parameters a hundred times with none (0.39 #42).
        visits.add(self.params.len() + args.len())?;
        let symbols: Vec<char> = args.iter().map(Value::signature_symbol).collect();
        let pieces: Vec<(&str, Repeat)> = self.params.iter().map(Param::piece).collect();
        let matched = match_arguments_within(
            &pieces,
            symbols.len(),
            |p| p.1,
            |p, index| p.0.contains(symbols[index]),
            visits,
        )?;
        let spans = match matched {
            Ok(spans) => spans,
            Err(good_to) => {
                let mut err = Error::new("T0410").with("index", good_to + 1);
                if let Some(v) = args
                    .get(good_to)
                    .and_then(|v| v.to_json_detail(visits.poll()))
                {
                    err = err.with("value", v);
                }
                return Err(err);
            }
        };

        let mut validated = Vec::with_capacity(args.len());
        let mut arg_index = 0;
        for (param, &(start, end)) in self.params.iter().zip(&spans) {
            let matched = &symbols[start..end];
            if matched.is_empty() {
                if let (true, Some(pattern)) = (param.context, &param.context_pattern) {
                    let symbol = context.signature_symbol();
                    if split_pattern(pattern).0.contains(symbol) {
                        validated.push(if host && param.ty == "a" {
                            let single = symbol.to_string();
                            array_arg(param, symbol, &single, context.clone(), arg_index, visits)?
                        } else {
                            context.clone()
                        });
                    } else {
                        let mut err = Error::new("T0411").with("index", arg_index + 1);
                        if let Some(v) = context.to_json_detail(visits.poll()) {
                            err = err.with("value", v);
                        }
                        return Err(err);
                    }
                } else {
                    validated.push(args.get(arg_index).cloned().unwrap_or_default());
                    arg_index += 1;
                }
                continue;
            }
            let matched_str: String = matched.iter().collect();
            for &single in matched {
                let mut arg = args.get(arg_index).cloned().unwrap_or_default();
                if param.ty == "a" {
                    arg = array_arg(param, single, &matched_str, arg, arg_index, visits)?;
                }
                validated.push(arg);
                arg_index += 1;
            }
        }
        Ok(validated)
    }
}

/// The value an array parameter takes for `arg`, whose symbol is `single` among the symbols
/// `matched` for the parameter: undefined stays so, an array has its items checked against the
/// subtype, and a single value of the subtype is wrapped in an array (`T0412` otherwise).
fn array_arg<'a>(
    param: &Param,
    single: char,
    matched: &str,
    arg: Value<'a>,
    index: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    if single == 'm' {
        return Ok(Value::Undefined);
    }
    let mut array_ok = true;
    if let Some(subtype) = &param.subtype {
        if single != 'a' && matched != *subtype {
            array_ok = false;
        } else if let Value::Array(a) = &arg
            && let Some(first) = a.items().first()
        {
            // An empty subtype, `a<>`, matches no item, as in jsonata-js.
            let want = subtype.chars().next();
            let item_type = first.signature_symbol();
            visits.add(a.items().len())?;
            array_ok = want == Some(item_type)
                && a.items().iter().all(|v| v.signature_symbol() == item_type);
        }
    }
    if !array_ok {
        let mut err = Error::new("T0412").with("index", index + 1).with(
            "type",
            array_type_name(param.subtype.as_deref().unwrap_or("")),
        );
        if let Some(v) = arg.to_json_detail(visits.poll()) {
            err = err.with("value", v);
        }
        return Err(err);
    }
    Ok(if single != 'a' {
        Value::array(vec![arg], 0)
    } else {
        arg
    })
}

impl Param {
    fn new(symbol: char, pattern: String) -> Self {
        Param {
            ty: symbol.to_string(),
            pattern,
            context: false,
            context_pattern: None,
            array: false,
            subtype: None,
        }
    }
}

/// Position of the bracket that closes the one at `start`, or `chars.len()` if unbalanced.
fn closing(chars: &[char], start: usize, open: char, close: char) -> usize {
    let mut depth = 1;
    let mut position = start;
    while position < chars.len() {
        position += 1;
        match chars.get(position) {
            Some(&c) if c == close => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Some(&c) if c == open => depth += 1,
            _ => {}
        }
    }
    position
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table whose bits a `usize` cannot count is refused, not wrapped to a small one.
    #[test]
    fn a_table_past_usize_is_refused() {
        let visits = &mut Visits::unwatched();
        assert!(Table::new(usize::MAX / 2, 2, visits).unwrap().is_none());
        assert!(Table::new(2, usize::MAX, visits).unwrap().is_none());
        assert!(
            Table::new(3, 4, visits)
                .unwrap()
                .is_some_and(|t| t.bits.len() == 1)
        );
    }

    #[test]
    fn parses_modifiers_and_subtypes() {
        let sig = Signature::parse("<s-nn?a<n>(sb)f<n:n>:s>").unwrap();
        let summary: Vec<_> = sig
            .params
            .iter()
            .map(|p| {
                (
                    p.ty.as_str(),
                    p.pattern.as_str(),
                    p.context,
                    p.subtype.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("s", "[sm]?", true, None),
                ("n", "[nm]", false, None),
                ("n", "[nm]?", false, None),
                ("a", "[asnblfom]", false, Some("n")),
                ("(sb)", "[sbm]", false, None),
                ("f", "f", false, Some("n:n")),
            ]
        );
    }

    /// The backtracking match jlens used up to 0.37, a regular expression's: the reference.
    fn backtrack(
        pieces: &[(&str, Repeat)],
        symbols: &[char],
        pos: usize,
        spans: &mut [(usize, usize)],
        anchored: bool,
    ) -> bool {
        let Some(((set, r), rest)) = pieces.split_first() else {
            return !anchored || pos == symbols.len();
        };
        let mut n = 0;
        while n < r.max() && pos + n < symbols.len() && set.contains(symbols[pos + n]) {
            n += 1;
        }
        loop {
            if n < r.min() {
                return false;
            }
            spans[0] = (pos, pos + n);
            if backtrack(rest, symbols, pos + n, &mut spans[1..], anchored) {
                return true;
            }
            if n == 0 {
                return false;
            }
            n -= 1;
        }
    }

    fn reference(
        pieces: &[(&str, Repeat)],
        symbols: &[char],
    ) -> Result<Vec<(usize, usize)>, usize> {
        let mut spans = vec![(0, 0); pieces.len()];
        if backtrack(pieces, symbols, 0, &mut spans, true) {
            return Ok(spans);
        }
        let mut good_to = 0;
        for index in 0..pieces.len() {
            let mut partial = vec![(0, 0); index + 1];
            if !backtrack(&pieces[..=index], symbols, 0, &mut partial, false) {
                break;
            }
            good_to = partial[index].1;
        }
        Err(good_to)
    }

    /// Every signature of up to four parameters over two symbols against every list of up to
    /// four arguments over three: the same ranges and the same failing index as backtracking.
    #[test]
    fn matches_as_backtracking_does() {
        let kinds: Vec<(&str, Repeat)> = ["a", "b", "ab"]
            .into_iter()
            .flat_map(|set| {
                [Repeat::One, Repeat::Optional, Repeat::OneOrMore].map(move |r| (set, r))
            })
            .collect();
        let mut signatures: Vec<Vec<(&str, Repeat)>> = vec![vec![]];
        let mut all = signatures.clone();
        for _ in 0..4 {
            signatures = signatures
                .iter()
                .flat_map(|s| {
                    kinds.iter().map(move |k| {
                        let mut s = s.clone();
                        s.push(*k);
                        s
                    })
                })
                .collect();
            all.extend(signatures.iter().cloned());
        }
        let mut lists: Vec<Vec<char>> = vec![vec![]];
        let mut args = lists.clone();
        for _ in 0..4 {
            lists = lists
                .iter()
                .flat_map(|l| {
                    ['a', 'b', 'c'].map(|c| {
                        let mut l = l.clone();
                        l.push(c);
                        l
                    })
                })
                .collect();
            args.extend(lists.iter().cloned());
        }
        for pieces in &all {
            for symbols in &args {
                let got = match_arguments(
                    pieces,
                    symbols.len(),
                    |p| p.1,
                    |p, i| p.0.contains(symbols[i]),
                );
                assert_eq!(got, reference(pieces, symbols), "{pieces:?} {symbols:?}");
            }
        }
    }

    #[test]
    fn rejects_invalid_type_parameters() {
        assert_eq!(Signature::parse("<n<s>>").unwrap_err().code(), "S0401");
        assert_eq!(Signature::parse("<(sa<n>)>").unwrap_err().code(), "S0402");
    }
}
