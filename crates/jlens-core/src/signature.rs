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
                    let prev_ty = params.last().map(|p| p.ty.clone());
                    if matches!(prev_ty.as_deref(), Some("a" | "f")) {
                        let end = closing(&chars, position, '<', '>');
                        let subtype: String =
                            chars[position + 1..end.min(chars.len())].iter().collect();
                        if let Some(prev) = params.last_mut() {
                            prev.subtype = Some(subtype);
                        }
                        position = end;
                    } else {
                        let error = Error::new("S0401").with("offset", position);
                        return Ok(Err(match prev_ty {
                            Some(ty) => error.with("value", ty),
                            None => error,
                        }));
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
    /// The fewest arguments a parameter takes.
    pub fn min(self) -> usize {
        usize::from(self != Repeat::Optional)
    }

    /// The most arguments a parameter takes, or `None` when there is no limit.
    pub fn max(self) -> Option<usize> {
        (self != Repeat::OneOrMore).then_some(1)
    }
}

/// How many arguments a parameter takes, and whether it takes as few of them as the parameters
/// after it leave (`??`, `-?`, `+?`), where one takes as many as it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Quantifier {
    repeat: Repeat,
    lazy: bool,
}

impl From<Repeat> for Quantifier {
    fn from(repeat: Repeat) -> Self {
        Quantifier {
            repeat,
            lazy: false,
        }
    }
}

/// The set of symbols of a parameter pattern (`[sm]?` gives `sm`) and what follows it, its
/// quantifier (`?`).
///
/// jsonata-js writes a choice into a regular expression's class, so a `]` in it ends the class:
/// `(s]?)` gives `[s]?m]`, whose set is `s` and whose quantifier is read from `?m]`.
fn split_pattern(pattern: &str) -> (&str, &str) {
    match pattern.strip_prefix('[') {
        Some(rest) => rest.split_once(']').unwrap_or((rest, "")),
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
        self.piece().1.repeat
    }

    /// Whether the context value stands for this parameter when its argument is left out
    /// (`-`), given the type symbol of the value; `T0411` otherwise. jsonata-js looks in the
    /// symbol for what precedes the `-`, a regular expression, which finds nothing, and so
    /// accepts any value, where that is optional (`s?-`).
    pub fn takes_context(&self, symbol: char) -> bool {
        let pattern = self.context_pattern.as_deref().filter(|_| self.context);
        pattern.is_some_and(|pattern| match split_pattern(pattern) {
            (_, "?" | "??") => true,
            (set, "" | "+" | "+?") => set.contains(symbol),
            // What follows a `]` in a choice would have to follow the symbol.
            _ => false,
        })
    }

    /// The symbols and the repetition, from one pass over the pattern: a signature is checked
    /// at every call of a function that has one. As jsonata-js does, only the two characters
    /// after the set are read.
    fn piece(&self) -> (&str, Quantifier) {
        let (set, quantifier) = split_pattern(&self.pattern);
        let quantifier = quantifier.as_bytes();
        let repeat = match quantifier.first() {
            Some(b'?') => Repeat::Optional,
            Some(b'+') => Repeat::OneOrMore,
            _ => return (set, Repeat::One.into()),
        };
        let lazy = quantifier.get(1) == Some(&b'?');
        (set, Quantifier { repeat, lazy })
    }
}

/// Matches `args` arguments against `params` as jsonata-js matches the regular expression it
/// builds from a signature: each parameter takes as many arguments as it can while the following
/// ones still match. `repeat` says how many arguments a parameter takes, and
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
    let quantifier = |p: &P| repeat(p).into();
    match_arguments_within(params, args, quantifier, accepts, &mut visits).unwrap_or(Err(0))
}

/// [`match_arguments`] within an evaluation's limits: the table it allocates counts a visit per
/// 64 bits before it is allocated, and its rows a visit per cell they fill (0.38 #31). A lazy
/// parameter takes as few arguments as it can.
pub(crate) fn match_arguments_within<P>(
    params: &[P],
    args: usize,
    quantifier: impl Fn(&P) -> Quantifier,
    accepts: impl Fn(&P, usize) -> bool,
    visits: &mut Visits<'_>,
) -> Result<std::result::Result<Vec<(usize, usize)>, usize>> {
    // Most calls match with each parameter taking every argument it accepts, the first path a
    // backtracking match tries.
    let mut spans = Vec::with_capacity(params.len());
    let mut pos = 0;
    for p in params {
        let Quantifier { repeat: r, lazy } = quantifier(p);
        let start = pos;
        while pos - start < r.max().unwrap_or(args) && pos < args && accepts(p, pos) {
            pos += 1;
        }
        if pos - start < r.min() || lazy {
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
    if table.fill(params, &quantifier, &accepts, true, visits)? {
        return Ok(table.spans(params, &quantifier, &accepts).ok_or(0));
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
        let r = quantifier(p).repeat;
        let mut next: Vec<bool> = reach.iter().map(|&r0| r0 && r.min() == 0).collect();
        // Whether a run of accepted arguments that started at a reached position ends at `q`.
        let mut run = false;
        for q in 1..=args {
            let ok = accepts(p, q - 1);
            let one = ok && reach[q - 1];
            run = ok && (run || reach[q - 1]);
            if one || (r.max().is_none() && run) {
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
    table.fill(prefix, &quantifier, &accepts, false, visits)?;
    let spans = table
        .spans(prefix, &quantifier, &accepts)
        .unwrap_or_default();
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
        quantifier: &impl Fn(&P) -> Quantifier,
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
            let r = quantifier(p).repeat;
            // Whether this parameter can take one or more arguments from `pos + 1` on.
            let mut more = false;
            for pos in (0..=args).rev() {
                let take = pos < args
                    && accepts(p, pos)
                    && (self.get(i + 1, pos + 1) || (r.max().is_none() && more));
                more = take;
                if take || (r.min() == 0 && self.get(i + 1, pos)) {
                    self.set(i, pos);
                }
            }
        }
        Ok(self.get(0, 0))
    }

    /// The ranges of the match the filled table allows: each parameter takes as many arguments
    /// as it can, or as few when it is lazy, while the following ones still match.
    fn spans<P>(
        &self,
        params: &[P],
        quantifier: &impl Fn(&P) -> Quantifier,
        accepts: &impl Fn(&P, usize) -> bool,
    ) -> Option<Vec<(usize, usize)>> {
        let mut spans = Vec::with_capacity(params.len());
        let mut pos = 0;
        for (i, p) in params.iter().enumerate() {
            let Quantifier { repeat: r, lazy } = quantifier(p);
            let mut run = 0;
            let most = r.max().unwrap_or(self.args);
            while run < most && pos + run < self.args && accepts(p, pos + run) {
                run += 1;
            }
            let mut takes = r.min()..=run;
            let fits = |n: &usize| self.get(i + 1, pos + n);
            let n = if lazy {
                takes.find(fits)
            } else {
                takes.rev().find(fits)
            }?;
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
        self.check(args, Some(context), visits, false)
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
        self.check(args, Some(context), visits, true)
    }

    /// [`Self::validate`] for the call of a partial application, whose arguments stand each in
    /// the place of a parameter, `args` holding them up to the last one given. No context value
    /// can take a place, so an argument that its parameter does not accept fails, where a call
    /// would look for another parameter that does: `$fromMillis(?, '[Y]')('0')` read `'0'` as
    /// the picture, and gave nothing. The parameters past `args` are undefined, an optional
    /// function too, as jsonata-js leaves them (0.41 #12).
    pub(crate) fn validate_places<'a>(
        &self,
        args: Vec<Value<'a>>,
        visits: &mut Visits<'_>,
    ) -> Result<Vec<Value<'a>>> {
        self.check(args, None, visits, false)
    }

    /// Without a `context`, each argument stands in its place ([`Self::validate_places`]).
    fn check<'a>(
        &self,
        mut args: Vec<Value<'a>>,
        context: Option<&Value<'a>>,
        visits: &mut Visits<'_>,
        host: bool,
    ) -> Result<Vec<Value<'a>>> {
        // Each parameter and argument is a visit, counted before they are read: the greedy
        // match took a signature of 10,000 parameters a hundred times with none (0.39 #42).
        visits.add(self.params.len() + args.len())?;
        match (self.in_order(&args, context.is_none()), context) {
            (Some(0), _) => self.adjust(args, 0, visits),
            (Some(_), Some(context)) => {
                let first = self.params[0].context_value(context, 0, visits, host)?;
                args.insert(0, first);
                self.adjust(args, 1, visits)
            }
            _ => self.match_and_adjust(args, context, visits, host),
        }
    }

    /// The parameter the first argument goes to, when the arguments go each to the next one and
    /// the parameters around them are left out, as in most calls: the first, or the second after
    /// one that takes the context value. That is then the match [`match_arguments`] looks for:
    /// each parameter in turn takes the most it can, which is one, as only the last may take
    /// several, and none for the first where it must leave the arguments to the others. `places`
    /// is whether an argument can go to no place but its own ([`Self::validate_places`]).
    fn in_order(&self, args: &[Value<'_>], places: bool) -> Option<usize> {
        let last = self.params.len().checked_sub(1)?;
        if args.len() > self.params.len() {
            return None;
        }
        let accepts = |set: &str, symbol: char| set.bytes().any(|b| b == symbol as u8);
        let fits = |from: usize| {
            self.params.iter().enumerate().skip(from).all(|(i, param)| {
                let (set, Quantifier { repeat, lazy }) = param.piece();
                match args.get(i - from) {
                    Some(arg) => {
                        (i == last || repeat.max().is_some())
                            && (places || !lazy)
                            && accepts(set, arg.signature_symbol())
                    }
                    None if places => {
                        repeat.max().is_some() && (repeat.min() == 0 || accepts(set, 'm'))
                    }
                    None => repeat.min() == 0 && !param.context,
                }
            })
        };
        if fits(0) {
            return Some(0);
        }
        let (first, rest) = self.params.split_first()?;
        let (set, quantifier) = first.piece();
        let left_out = first.context && quantifier.repeat.min() == 0;
        if places || !left_out || args.len() > rest.len() {
            return None;
        }
        let refused = |arg: &Value<'_>| !accepts(set, arg.signature_symbol());
        let needed = || rest.iter().filter(|p| p.repeat().min() != 0).count();
        ((args.first().is_none_or(refused) || needed() >= args.len()) && fits(1)).then_some(1)
    }

    /// The arguments that go each to a parameter, from the one at `from` on ([`Self::in_order`]),
    /// `args` holding what the ones before it take: a single value is wrapped where an array is
    /// expected, and those left out are undefined.
    fn adjust<'a>(
        &self,
        mut args: Vec<Value<'a>>,
        from: usize,
        visits: &mut Visits<'_>,
    ) -> Result<Vec<Value<'a>>> {
        let given = self.params.iter().zip(&mut args).skip(from);
        for (index, (param, arg)) in given.enumerate().filter(|(_, (p, _))| p.ty == "a") {
            let symbol = arg.signature_symbol();
            let mut single = [0; 4];
            let single = symbol.encode_utf8(&mut single);
            *arg = array_arg(param, symbol, single, std::mem::take(arg), index, visits)?;
        }
        args.resize_with(self.params.len(), Value::default);
        Ok(args)
    }

    /// [`Self::check`] by a match of the arguments, whichever parameters take them.
    #[inline(never)]
    fn match_and_adjust<'a>(
        &self,
        mut args: Vec<Value<'a>>,
        context: Option<&Value<'a>>,
        visits: &mut Visits<'_>,
        host: bool,
    ) -> Result<Vec<Value<'a>>> {
        let mut pieces: Vec<(&str, Quantifier)> = self.params.iter().map(Param::piece).collect();
        if context.is_none() {
            // A parameter that takes several arguments leaves those after it no place.
            let placed = pieces.iter_mut().take(args.len());
            for (_, quantifier) in placed.take_while(|(_, q)| q.repeat.max().is_some()) {
                *quantifier = Repeat::One.into();
            }
            let left_out = pieces.iter().skip(args.len());
            let undefined = left_out.filter(|(set, _)| set.contains('m')).count();
            args.resize_with(args.len() + undefined, Value::default);
        }
        let context = context.unwrap_or(&Value::Undefined);
        let symbols: Vec<char> = args.iter().map(Value::signature_symbol).collect();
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
                if param.context {
                    validated.push(param.context_value(context, arg_index, visits, host)?);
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
    /// The context value for this parameter, which takes it (`-`), left out before the argument
    /// at `index`; `T0411` when it cannot be.
    fn context_value<'a>(
        &self,
        context: &Value<'a>,
        index: usize,
        visits: &mut Visits<'_>,
        host: bool,
    ) -> Result<Value<'a>> {
        let symbol = context.signature_symbol();
        if !self.takes_context(symbol) {
            let mut err = Error::new("T0411").with("index", index + 1);
            if let Some(v) = context.to_json_detail(visits.poll()) {
                err = err.with("value", v);
            }
            return Err(err);
        }
        if host && self.ty == "a" {
            let single = symbol.to_string();
            return array_arg(self, symbol, &single, context.clone(), index, visits);
        }
        Ok(context.clone())
    }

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
        pieces: &[(&str, Quantifier)],
        symbols: &[char],
        pos: usize,
        spans: &mut [(usize, usize)],
        anchored: bool,
    ) -> bool {
        let Some(((set, Quantifier { repeat: r, lazy }), rest)) = pieces.split_first() else {
            return !anchored || pos == symbols.len();
        };
        let mut most = 0;
        while most < r.max().unwrap_or(usize::MAX)
            && pos + most < symbols.len()
            && set.contains(symbols[pos + most])
        {
            most += 1;
        }
        let mut takes: Vec<usize> = (r.min()..=most).collect();
        if !lazy {
            takes.reverse();
        }
        takes.into_iter().any(|n| {
            spans[0] = (pos, pos + n);
            backtrack(rest, symbols, pos + n, &mut spans[1..], anchored)
        })
    }

    fn reference(
        pieces: &[(&str, Quantifier)],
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

    /// Every list of up to `most` of `items`.
    fn lists<T: Copy>(items: &[T], most: usize) -> Vec<Vec<T>> {
        let mut all = vec![vec![]];
        let mut longest = 0..1;
        for _ in 0..most {
            let end = all.len();
            for i in longest {
                for item in items {
                    let mut list = all[i].clone();
                    list.push(*item);
                    all.push(list);
                }
            }
            longest = end..all.len();
        }
        all
    }

    /// Every signature of up to four parameters over two symbols, and of up to three that may
    /// be lazy, against every list of up to four arguments over three: the same ranges and the
    /// same failing index as backtracking.
    #[test]
    fn matches_as_backtracking_does() {
        let kinds = |sets: &[&'static str], quantifiers: &[Quantifier]| -> Vec<_> {
            let sets = sets.iter();
            sets.flat_map(|set| quantifiers.iter().map(move |q| (*set, *q)))
                .collect()
        };
        let repeats = [Repeat::One, Repeat::Optional, Repeat::OneOrMore];
        let mut quantifiers = repeats.map(Quantifier::from).to_vec();
        let mut signatures = lists(&kinds(&["a", "b", "ab"], &quantifiers), 4);
        quantifiers.extend(
            repeats[1..]
                .iter()
                .map(|&repeat| Quantifier { repeat, lazy: true }),
        );
        signatures.extend(lists(&kinds(&["a", "ab"], &quantifiers), 3));
        let args = lists(&['a', 'b', 'c'], 4);
        for pieces in &signatures {
            for symbols in &args {
                let got = match_arguments_within(
                    pieces,
                    symbols.len(),
                    |p| p.1,
                    |p, i| p.0.contains(symbols[i]),
                    &mut Visits::unwatched(),
                );
                let got = got.unwrap();
                assert_eq!(got, reference(pieces, symbols), "{pieces:?} {symbols:?}");
            }
        }
    }

    /// Every signature of up to three parameters of three types with each modifier against every
    /// list of up to three arguments of five kinds: where the arguments go in order, they are
    /// adjusted, or refused, as by the general match.
    #[test]
    fn arguments_in_order_are_adjusted_as_by_the_match() {
        let array = |items| Value::array(items, 0);
        let values = [
            Value::from_json(&"x".into()),
            Value::Number(1.0),
            Value::Undefined,
            array(vec![Value::Number(1.0)]),
            array(vec![Value::Number(1.0), Value::Bool(true)]),
        ];
        let written = |result: Result<Vec<Value<'_>>>| match result {
            Ok(args) => format!("{args:?}"),
            Err(e) => format!("{} {:?}", e.code(), e.detail("index")),
        };
        let mut kinds = Vec::new();
        for ty in ["s", "(sn)", "a<n>"] {
            kinds.extend(["", "?", "+", "-", "??", "+?"].map(|m| format!("{ty}{m}")));
        }
        let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let args = lists(&[0, 1, 2, 3, 4], 3);
        let (mut in_order, mut others) = ([0, 0], 0);
        for params in lists(&kinds, 3) {
            let signature = Signature::parse(&format!("<{}>", params.concat())).unwrap();
            for list in &args {
                let args: Vec<_> = list.iter().map(|&i| values[i].clone()).collect();
                for context in [None, Some(&values[0]), Some(&values[1])] {
                    let Some(from) = signature.in_order(&args, context.is_none()) else {
                        others += 1;
                        continue;
                    };
                    in_order[from] += 1;
                    let visits = &mut Visits::unwatched();
                    let matched = signature.match_and_adjust(args.clone(), context, visits, true);
                    assert_eq!(
                        written(signature.check(args.clone(), context, visits, true)),
                        written(matched),
                        "{} {args:?} {context:?}",
                        signature.definition
                    );
                }
            }
        }
        let met = in_order.into_iter().chain([others]).all(|n| n > 1_000);
        assert!(met, "{in_order:?} {others}");
    }

    #[test]
    fn rejects_invalid_type_parameters() {
        assert_eq!(Signature::parse("<n<s>>").unwrap_err().code(), "S0401");
        assert_eq!(Signature::parse("<(sa<n>)>").unwrap_err().code(), "S0402");
    }
}
