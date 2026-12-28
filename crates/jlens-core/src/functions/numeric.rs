//! Numeric functions, including `$formatNumber` (XPath F&O 3.1 `fn:format-number`).

use std::ops::Range;
use std::rc::Rc;

use super::{Call, arg, num, text};
use crate::error::{Error, Result};
use crate::eval::Evaluator;
use crate::value::{Poll, Unpolled, Value, is_js_space, js_number};

type R<'a> = Result<Value<'a>>;

pub(super) fn number<'a>(ev: &mut Evaluator<'_, 'a>, a: Vec<Value<'a>>, _: &Call<'_, 'a>) -> R<'a> {
    Ok(match arg(&a, 0) {
        Value::Undefined => Value::Undefined,
        Value::Number(n) => Value::Number(n),
        Value::Bool(b) => Value::Number(if b { 1.0 } else { 0.0 }),
        Value::String(s) => {
            if is_decimal_literal(&s)
                && let Ok(v) = s.parse::<f64>()
                && v.is_finite()
            {
                Value::Number(v)
            } else if let Some(v) = radix_literal(&s) {
                // D1001 for a literal past `f64::MAX`, as for any number that overflows.
                return crate::value::finite(v);
            } else {
                return Err(Error::new("D3030")
                    .with("value", s.as_ref())
                    .with("index", 1));
            }
        }
        other => {
            let mut err = Error::new("D3030").with("index", 1);
            if let Some(v) = other.to_json_detail(&*ev) {
                err = err.with("value", v);
            }
            return Err(err);
        }
    })
}

/// `^-?[0-9]+(\.[0-9]+)?([Ee][-+]?[0-9]+)?$`
fn is_decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    if !digits(&mut i) {
        return false;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if !digits(&mut i) {
            return false;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return false;
        }
    }
    i == b.len()
}

/// Hexadecimal, octal and binary literals (`0x1F`, `0o17`, `0b101`). jsonata-js accepts any
/// string its (loosely anchored) regex matches and returns `Number(arg)`, which is NaN unless
/// the whole string is a valid literal. The regex tries each place a prefix occurs, so
/// `"0o90o7"` matches at its second `0o`.
fn radix_literal(s: &str) -> Option<f64> {
    let is = |prefix: &[&str], valid: fn(char) -> bool, at_start: bool, at_end: bool| -> bool {
        prefix.iter().any(|p| {
            s.match_indices(p)
                .take_while(|&(i, _)| !at_start || i == 0)
                .any(|(i, _)| {
                    let rest = &s[i + 2..];
                    let n = rest.chars().take_while(|&c| valid(c)).count();
                    n > 0 && (!at_end || i + 2 + n == s.len())
                })
        })
    };
    let hex = is(&["0x", "0X"], |c| c.is_ascii_hexdigit(), true, false);
    let oct = is(&["0o", "0O"], |c| ('0'..='7').contains(&c), false, false);
    let bin = is(&["0b", "0B"], |c| c == '0' || c == '1', false, true);
    if !(hex || oct || bin) {
        return None;
    }
    // `Number` trims JavaScript white space and line terminators first.
    let s = s.trim_matches(is_js_space);
    let (radix, digits) = match s.get(..2).map(str::to_ascii_lowercase).as_deref() {
        Some("0x") => (16, &s[2..]),
        Some("0o") => (8, &s[2..]),
        Some("0b") => (2, &s[2..]),
        _ => return Some(f64::NAN),
    };
    Some(radix_value(digits, radix))
}

/// The digits of a literal in radix 2, 8 or 16, rounded to the nearest double (ties to even)
/// as V8 does, however many there are: NaN for a digit outside the radix, infinity past
/// `f64::MAX`.
pub(crate) fn radix_value(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return f64::NAN;
    }
    let width = radix.trailing_zeros();
    let bits = digits
        .chars()
        .filter_map(|c| c.to_digit(radix))
        .flat_map(|d| (0..width).rev().map(move |k| (d >> k) & 1 == 1))
        .skip_while(|&bit| !bit);
    // The first 64 significant bits, whether any later bit is set, and how many there are.
    let (mut high, mut sticky, mut count) = (0u64, false, 0usize);
    for bit in bits {
        if count < 64 {
            high = high << 1 | u64::from(bit);
        } else {
            sticky |= bit;
        }
        count += 1;
        // Past 1,024 bits the value is infinite, whatever the bits after (0.40 #29).
        if count > 1024 {
            break;
        }
    }
    if count <= 64 {
        return high as f64;
    }
    if count > 1024 {
        return f64::INFINITY;
    }
    // 64 bits hold the 53 kept and the rounding bit; a set lowest bit stands for the dropped
    // ones, so the conversion rounds as the exact value would. The scale is a power of two.
    let scale = f64::from_bits(((count - 64 + 1023) as u64) << 52);
    (high | u64::from(sticky)) as f64 * scale
}

/// `Math.round`: the nearest integer, halves rounding towards +∞.
fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// Shifts the decimal point by editing the number's JavaScript string form, as jsonata-js
/// does to avoid binary floating-point errors.
fn shift(x: f64, places: f64) -> f64 {
    let mut digits = ryu_js::Buffer::new();
    let s = if x == 0.0 { "0" } else { digits.format(x) };
    let (mantissa, exp) = match s.split_once('e') {
        Some((m, e)) => (m, e.parse::<f64>().unwrap_or(0.0)),
        None => (s, 0.0),
    };
    let exp = exp + places;
    // The usual case, an integral exponent, is written on the stack.
    let mut buf = [0u8; 64];
    if exp.fract() == 0.0 && exp.abs() < 1e6 && mantissa.len() < 48 {
        let mut n = mantissa.len();
        buf[..n].copy_from_slice(mantissa.as_bytes());
        buf[n] = b'e';
        n += 1;
        let mut e = exp as i32;
        if e < 0 {
            buf[n] = b'-';
            n += 1;
            e = -e;
        }
        let start = n;
        loop {
            buf[n] = b'0' + (e % 10) as u8;
            n += 1;
            e /= 10;
            if e == 0 {
                break;
            }
        }
        buf[start..n].reverse();
        return std::str::from_utf8(&buf[..n])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(f64::NAN);
    }
    format!("{mantissa}e{exp}").parse().unwrap_or(f64::NAN)
}

/// `$round`: round half to even, optionally to `precision` decimal places.
pub(crate) fn round(arg: f64, precision: f64) -> f64 {
    let precision = if precision.is_nan() { 0.0 } else { precision };
    let mut value = if precision != 0.0 {
        shift(arg, precision)
    } else {
        arg
    };
    if value.is_infinite() && arg.is_finite() {
        // Shifting overflowed: `arg` is too large to have fractional digits. jsonata-js shifts
        // back from `Infinity` and gets NaN.
        return arg;
    }
    let mut result = js_round(value);
    let diff = result - value;
    if diff.abs() == 0.5 && (result % 2.0).abs() == 1.0 {
        result -= 1.0;
    }
    value = result;
    if precision != 0.0 {
        value = shift(value, -precision);
    }
    if value == 0.0 { 0.0 } else { value }
}

pub(super) fn sqrt<'a>(_: &mut Evaluator<'_, 'a>, a: Vec<Value<'a>>, _: &Call<'_, 'a>) -> R<'a> {
    let Some(v) = num(&a, 0) else {
        return Ok(Value::Undefined);
    };
    if v < 0.0 {
        return Err(Error::new("D3060").with("value", v).with("index", 1));
    }
    Ok(Value::Number(v.sqrt()))
}

/// JavaScript's `Math.pow`, which unlike IEEE `pow` gives NaN for 1^NaN and (±1)^±Infinity.
pub(crate) fn pow(base: f64, exponent: f64) -> f64 {
    if base.abs() == 1.0 && !exponent.is_finite() {
        return f64::NAN;
    }
    #[cfg(target_arch = "wasm32")]
    {
        POW.get()(base, exponent)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        base.powf(exponent)
    }
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static POW: std::cell::Cell<fn(f64, f64) -> f64> = const { std::cell::Cell::new(f64::powf) };
}

/// Has `$power`, and `$parseInteger` of letters, compute with `pow` from now on: the host's, in
/// JavaScript `Math.pow`. Rust's own for WebAssembly gives another last digit than JavaScript
/// engines for one power in ten, where that of the other platforms gives the same (0.41 #13).
#[cfg(target_arch = "wasm32")]
pub fn use_pow(pow: fn(f64, f64) -> f64) {
    POW.set(pow);
}

pub(super) fn power<'a>(_: &mut Evaluator<'_, 'a>, a: Vec<Value<'a>>, _: &Call<'_, 'a>) -> R<'a> {
    let Some(base) = num(&a, 0) else {
        return Ok(Value::Undefined);
    };
    let given = num(&a, 1);
    let exp = given.unwrap_or(f64::NAN);
    let result = pow(base, exp);
    if !result.is_finite() {
        let error = Error::new("D3061").with("value", base).with("index", 1);
        return Err(match given {
            Some(exp) => error.with("exp", exp),
            None => error,
        });
    }
    Ok(Value::Number(result))
}

pub(super) fn format_base<'a>(
    _: &mut Evaluator<'_, 'a>,
    a: Vec<Value<'a>>,
    _: &Call<'_, 'a>,
) -> R<'a> {
    let Some(value) = num(&a, 0) else {
        return Ok(Value::Undefined);
    };
    let value = round(value, 0.0);
    let radix = num(&a, 1).map_or(10.0, |r| round(r, 0.0));
    if !(2.0..=36.0).contains(&radix) {
        return Err(Error::new("D3100").with("value", radix));
    }
    Ok(Value::string(to_radix(value, radix as u32)))
}

/// `Number.prototype.toString(radix)` for integral values, with every digit exact: from 2^53, V8
/// writes zeros for the digits below the number's precision in a radix that is not a power of two.
fn to_radix(value: f64, radix: u32) -> String {
    if radix == 10 || !value.is_finite() {
        return js_number(value);
    }
    let negative = value < 0.0;
    // The integer as 32-bit limbs, least significant first: its mantissa shifted by its exponent.
    let bits = value.abs().to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i64;
    let fraction = bits & ((1 << 52) - 1);
    let (mantissa, shift) = if exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | 1 << 52, exponent - 1075)
    };
    let mut limbs = if shift < 0 {
        let n = mantissa >> shift.unsigned_abs().min(63);
        vec![n as u32, (n >> 32) as u32]
    } else {
        let mut limbs = vec![0; (shift / 32) as usize];
        let wide = u128::from(mantissa) << (shift % 32);
        limbs.extend([wide as u32, (wide >> 32) as u32, (wide >> 64) as u32]);
        limbs
    };
    let divisor = u64::from(radix);
    let mut digits = Vec::new();
    loop {
        let mut remainder = 0;
        for limb in limbs.iter_mut().rev() {
            let current = remainder << 32 | u64::from(*limb);
            *limb = (current / divisor) as u32;
            remainder = current % divisor;
        }
        digits.push(std::char::from_digit(remainder as u32, radix).unwrap_or('0'));
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        if limbs.is_empty() {
            break;
        }
    }
    if negative {
        digits.push('-');
    }
    digits.iter().rev().collect()
}

/// A non-negative decimal number: its digits, with no leading zero (`0` alone for zero), and the
/// power of ten of the last one.
///
/// `$formatNumber` and `$formatInteger` work on these digits, not on the double: XPath F&O 3.1
/// §4.7.5 converts the number to the decimal with the fewest digits that converts back to it,
/// then scales and rounds that decimal, both of which are exact on digits. jsonata-js does the
/// same since its pull request #868.
#[derive(Debug, PartialEq)]
pub(crate) struct Decimal {
    /// ASCII digits.
    digits: Vec<u8>,
    exponent: i64,
}

impl Decimal {
    /// The shortest decimal that converts back to `|value|`, a finite number: the digits of
    /// JavaScript's `String(value)`.
    pub(crate) fn of(value: f64) -> Decimal {
        let mut buffer = ryu_js::Buffer::new();
        let s = if value == 0.0 {
            "0"
        } else {
            buffer.format(value.abs())
        };
        let (mantissa, exponent) = match s.split_once('e') {
            Some((m, e)) => (m, e.parse::<i64>().unwrap_or(0)),
            None => (s, 0),
        };
        let (int, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits: Vec<u8> = int
            .bytes()
            .chain(fraction.bytes())
            .skip_while(|&b| b == b'0')
            .collect();
        if digits.is_empty() {
            return Decimal::zero();
        }
        Decimal {
            digits,
            exponent: exponent - fraction.len() as i64,
        }
    }

    fn zero() -> Decimal {
        Decimal {
            digits: vec![b'0'],
            exponent: 0,
        }
    }

    fn is_zero(&self) -> bool {
        self.digits == b"0"
    }

    /// How many digits the integer part has, or a negative count of the zeros after the decimal
    /// point before the first digit.
    fn magnitude(&self) -> i64 {
        self.digits.len() as i64 + self.exponent
    }

    /// Rounds to `dp` decimal places, half to even.
    pub(crate) fn round(&mut self, dp: i64) {
        let Ok(dropped) = usize::try_from(-self.exponent - dp) else {
            return;
        };
        if dropped == 0 {
            return;
        }
        // The digits are padded with zeros on the left to more than `dropped`.
        let len = self.digits.len();
        let kept = len.saturating_sub(dropped);
        let first = if dropped > len {
            b'0'
        } else {
            self.digits[kept]
        };
        let last_kept_odd = kept > 0 && self.digits[kept - 1] % 2 == 1;
        let up = first > b'5'
            || (first == b'5'
                && (self.digits[kept + 1..].iter().any(|&d| d != b'0') || last_kept_odd));
        self.digits.truncate(kept);
        if up {
            match self.digits.iter().rposition(|&d| d != b'9') {
                Some(i) => {
                    self.digits[i] += 1;
                    self.digits[i + 1..].fill(b'0');
                }
                None => {
                    self.digits.fill(b'0');
                    self.digits.insert(0, b'1');
                }
            }
        }
        if self.digits.is_empty() {
            self.digits.push(b'0');
        }
        self.exponent = -dp;
    }

    /// Writes the number in full, never in exponent notation, with `dp` decimal places, in the
    /// digits of `family`. It must already be rounded to at most `dp` places.
    pub(crate) fn write(&self, dp: usize, family: &[char], out: &mut Vec<char>) {
        let digit = |d: u8| family[usize::from(d - b'0')];
        let start = out.len();
        let mut fraction = 0;
        if self.exponent >= 0 {
            if !self.is_zero() {
                out.extend(self.digits.iter().map(|&d| digit(d)));
                out.extend(std::iter::repeat_n(family[0], self.exponent as usize));
            }
        } else {
            fraction = (-self.exponent) as usize;
            let int_len = self.digits.len().saturating_sub(fraction);
            out.extend(self.digits[..int_len].iter().map(|&d| digit(d)));
            if dp > 0 {
                out.push('.');
            }
            out.extend(std::iter::repeat_n(
                family[0],
                fraction.saturating_sub(self.digits.len()),
            ));
            out.extend(self.digits[int_len..].iter().map(|&d| digit(d)));
        }
        if out.len() == start || out[start] == '.' {
            out.insert(start, family[0]);
        }
        if dp > 0 {
            if fraction == 0 {
                out.push('.');
            }
            out.extend(std::iter::repeat_n(family[0], dp.saturating_sub(fraction)));
        }
    }
}

/// Settings of a picture string (`$formatNumber`'s third argument overrides them). The strings
/// are the option's own, shared, or none for the default one.
#[derive(PartialEq)]
struct Props {
    decimal: char,
    grouping: char,
    exponent: char,
    minus: Option<Rc<str>>,
    infinity: Option<Rc<str>>,
    nan: Option<Rc<str>>,
    percent: char,
    per_mille: char,
    zero: char,
    digit: char,
    pattern: char,
}

impl Default for Props {
    fn default() -> Self {
        Props {
            decimal: '.',
            grouping: ',',
            exponent: 'e',
            minus: None,
            infinity: None,
            nan: None,
            percent: '%',
            per_mille: '\u{2030}',
            zero: '0',
            digit: '#',
            pattern: ';',
        }
    }
}

impl Props {
    fn minus(&self) -> &str {
        self.minus.as_deref().unwrap_or("-")
    }

    fn infinity(&self) -> &str {
        self.infinity.as_deref().unwrap_or("Infinity")
    }

    fn nan(&self) -> &str {
        self.nan.as_deref().unwrap_or("NaN")
    }

    /// The bytes of the strings the options give.
    fn weight(&self) -> usize {
        let strings = [&self.minus, &self.infinity, &self.nan];
        strings.into_iter().flatten().map(|s| s.len()).sum()
    }

    /// Whether `c` is one of the ten digits from the zero digit, or what stands for those that
    /// are no character ([`Props::family`]).
    fn is_digit(&self, c: char) -> bool {
        let zero = self.zero as u32;
        (c as u32).wrapping_sub(zero) < 10
            || (c == '\u{FFFD}' && (0..10).any(|i| char::from_u32(zero + i).is_none()))
    }

    /// Whether `c` stands for a digit, one that can be left out too.
    fn counts(&self, c: char) -> bool {
        c == self.digit || self.is_digit(c)
    }

    /// The ten digits, from the zero digit. One that would be a lone surrogate, or past
    /// U+10FFFF, becomes U+FFFD.
    fn family(&self) -> [char; 10] {
        let zero = self.zero as u32;
        std::array::from_fn(|i| char::from_u32(zero + i as u32).unwrap_or('\u{FFFD}'))
    }
}

/// A picture string of `$formatNumber`, parsed and validated. An evaluation keeps the last few
/// (`Evaluator::pictures`), so that a call in a loop parses its picture once.
pub(crate) struct Picture {
    source: Rc<str>,
    props: Props,
    family: [char; 10],
    /// The sub-pictures for positive and for negative values.
    variables: [Analysis; 2],
}

/// How many parsed pictures an evaluation keeps.
pub(crate) const PICTURES: usize = 8;

/// The longest picture an evaluation keeps parsed, with the strings of its options: a longer
/// one is parsed at each call, so that a picture of 50 MB is not held after its call
/// (0.40 #28), nor are its signs (0.40 #54).
const KEPT_PICTURE: usize = 1024;

/// The parts of a sub-picture, each a run of its characters.
struct Parts<'p> {
    prefix: &'p str,
    suffix: &'p str,
    active: &'p str,
    mantissa: &'p str,
    exponent: Option<&'p str>,
    integer: &'p str,
    fractional: &'p str,
    sub: &'p str,
}

/// A sub-picture, analysed. The runs of the picture it writes, or reads its separators from,
/// stay where they are, as ranges of its bytes: each copied, and an index kept for each
/// separator, they took many times the picture's length before the result was checked against
/// the size limit (0.40 #28, #54).
#[derive(Clone)]
struct Analysis {
    /// The digits between two separators of the integer part, 0 when they are not regular.
    regular_grouping: usize,
    /// Whether the integer part has separators that are not regular.
    integer_grouped: bool,
    /// The digits the integer part stands for, those that can be left out too.
    integer_digits: usize,
    min_integer: usize,
    scaling: usize,
    /// Whether the minus sign goes before the prefix: in a negative value of a picture that has
    /// one sub-picture.
    minus: bool,
    prefix: Range<usize>,
    integer: Range<usize>,
    fractional: Range<usize>,
    /// Whether the fraction has separators.
    fractional_grouped: bool,
    min_fraction: usize,
    max_fraction: usize,
    min_exponent: usize,
    suffix: Range<usize>,
    /// Whether the sub-picture holds the percent sign, which scales the number by 100.
    percent: bool,
    /// Whether it holds the per-mille sign, which scales it by 1000.
    per_mille: bool,
}

/// Inserts `separator` at each index of `at`, an index of the text as it is when that separator
/// goes in, as inserting them one at a time would, but in one pass when the indexes never
/// decrease, as the groupings of a picture give them: one at a time moved the rest of the text
/// each time, which made a long grouped picture quadratic (0.36 #23). A few, as most pictures
/// have, still go in one at a time, which allocates nothing.
fn insert_all(s: &mut Vec<char>, separator: char, at: impl Iterator<Item = usize> + Clone) {
    if at.clone().nth(16).is_none() || !at.clone().is_sorted() {
        for i in at {
            s.insert(i.min(s.len()), separator);
        }
        return;
    }
    insert_sorted(s, separator, at);
}

/// [`insert_all`] in one pass, for indexes that never decrease.
fn insert_sorted(s: &mut Vec<char>, separator: char, at: impl Iterator<Item = usize>) {
    let mut out = Vec::with_capacity(s.len());
    let mut chars = s.iter().copied();
    for index in at {
        // What is before the index is written: the next separator goes there or after. At the
        // index of the last one, it goes next to it, on either side the same.
        let missing = index.saturating_sub(out.len());
        out.extend(chars.by_ref().take(missing));
        out.push(separator);
    }
    out.extend(chars);
    *s = out;
}

pub(super) fn format_number<'a>(
    ev: &mut Evaluator<'_, 'a>,
    a: Vec<Value<'a>>,
    _: &Call<'_, 'a>,
) -> R<'a> {
    let Some(value) = num(&a, 0) else {
        return Ok(Value::Undefined);
    };
    let picture = text(&a, 1).unwrap_or_default().into_rc();
    let mut p = Props::default();
    if let Value::Object(options) = arg(&a, 2) {
        let options = options.borrow();
        // Each option is a visit, and so are the bytes of the strings taken whole: neither
        // counted, they passed any step limit (0.40 #54).
        ev.visit(options.len())?;
        for (key, v) in options.iter() {
            let Value::String(s) = v else { continue };
            // The strings are taken whole, an empty one too (no sign), as in jsonata-js. The
            // characters take the first of the string and keep the default for an empty one,
            // where jsonata-js takes the string (compatibility.md).
            let whole = match key.as_ref() {
                "infinity" => Some(&mut p.infinity),
                "NaN" => Some(&mut p.nan),
                "minus-sign" => Some(&mut p.minus),
                _ => None,
            };
            if let Some(whole) = whole {
                ev.visit_bytes(s.len())?;
                *whole = Some(s.clone().into_rc());
                continue;
            }
            let Some(c) = s.chars().next() else { continue };
            match key.as_ref() {
                "decimal-separator" => p.decimal = c,
                "grouping-separator" => p.grouping = c,
                "exponent-separator" => p.exponent = c,
                "percent" => p.percent = c,
                "per-mille" => p.per_mille = c,
                "zero-digit" => p.zero = c,
                "digit" => p.digit = c,
                "pattern-separator" => p.pattern = c,
                _ => {}
            }
        }
    }
    let max = ev.max_string_length();
    if picture.len().saturating_add(p.weight()) > KEPT_PICTURE {
        // Each pass over a long picture reads the clock.
        let parsed = Picture::parse(picture, p, &*ev)?;
        return format_picture(&parsed, value, max, &*ev).map(Value::string);
    }
    let pictures = ev.pictures();
    let i = match pictures
        .iter()
        .position(|c| c.source == picture && c.props == p)
    {
        Some(i) => i,
        None => {
            let parsed = Picture::parse(picture, p, &Unpolled)?;
            if pictures.len() == PICTURES {
                pictures.remove(0);
            }
            pictures.push(parsed);
            pictures.len() - 1
        }
    };
    format_picture(&pictures[i], value, max, &Unpolled).map(Value::string)
}

impl Picture {
    /// Parses a picture, polling `poll` between the passes over it, for no steps.
    fn parse(source: Rc<str>, props: Props, poll: &dyn Poll) -> Result<Picture> {
        let variables = analyse_picture(&source, &props, poll)?;
        Ok(Picture {
            source,
            family: props.family(),
            props,
            variables,
        })
    }

    /// The indexes the separators of `pic`'s integer part go in at, when they are not regular,
    /// for a number whose integer part has `digits` digits.
    ///
    /// A separator needs a digit on its left. jsonata-js inserts one anyway, counting a negative
    /// index from the end (`$formatNumber(1234, '#,##,##0')` is "12,34,"); jlens skips it
    /// (compatibility.md).
    fn integer_separators(
        &self,
        pic: &Analysis,
        digits: usize,
    ) -> impl Iterator<Item = usize> + Clone {
        let p = &self.props;
        let mut left = pic.integer_digits;
        let mut end = digits;
        self.source[pic.integer.clone()]
            .chars()
            .filter_map(move |c| {
                // The digits from here to the end of the integer part.
                let position = left;
                if p.counts(c) {
                    left -= 1;
                }
                if c != p.grouping || position >= end {
                    return None;
                }
                end += 1;
                Some(end - 1 - position)
            })
    }

    /// The digits of `pic`'s fraction before each of its separators: the first where the
    /// fraction has one, the next ones where the integer part has one after that index, as
    /// jsonata-js searches for them.
    fn fraction_separators(&self, pic: &Analysis) -> impl Iterator<Item = usize> + Clone {
        let p = &self.props;
        let fraction = &self.source[pic.fractional.clone()];
        let first = fraction.chars().position(|c| c == p.grouping);
        let integer = &self.source[pic.integer.clone()];
        let integer = if first.is_some() { integer } else { "" };
        let next = integer
            .chars()
            .enumerate()
            .skip(first.map_or(0, |first| first + 1))
            .filter(|&(_, c)| c == p.grouping)
            .map(|(i, _)| i);
        let mut rest = fraction.chars();
        let (mut read, mut digits) = (0, 0);
        first.into_iter().chain(next).map(move |index| {
            let missing = index - read;
            digits += rest.by_ref().take(missing).filter(|&c| p.counts(c)).count();
            read = index;
            digits
        })
    }
}

/// The sub-pictures of `picture` for positive and for negative values, analysed.
fn analyse_picture(picture: &str, p: &Props, poll: &dyn Poll) -> Result<[Analysis; 2]> {
    let mut separators = picture.match_indices(p.pattern).map(|(i, _)| i);
    let (first, second) = match (separators.next(), separators.next()) {
        (None, _) => (picture, None),
        (Some(i), None) => (&picture[..i], Some(&picture[i + p.pattern.len_utf8()..])),
        (Some(_), Some(_)) => return Err(Error::new("D3080")),
    };
    poll.poll(0)?;
    let first = split_parts(first, p);
    let second = second.map(|sub| split_parts(sub, p));
    validate_parts(&first, p, poll)?;
    if let Some(second) = &second {
        validate_parts(second, p, poll)?;
    }
    let positive = analyse_parts(&first, picture, p, poll)?;
    let negative = match second {
        Some(second) => analyse_parts(&second, picture, p, poll)?,
        None => Analysis {
            minus: true,
            ..positive.clone()
        },
    };
    Ok([positive, negative])
}

/// Whether `c` is one of the characters that make the active part of a sub-picture.
fn is_active(c: char, p: &Props) -> bool {
    p.is_digit(c) || [p.decimal, p.exponent, p.grouping, p.digit, p.pattern].contains(&c)
}

fn split_parts<'p>(sub: &'p str, p: &Props) -> Parts<'p> {
    let is_mark = |c: char| is_active(c, p) && c != p.exponent;
    let prefix = &sub[..sub.find(is_mark).unwrap_or(0)];
    let suffix = match sub.char_indices().rev().find(|&(_, c)| is_mark(c)) {
        Some((i, c)) => &sub[i + c.len_utf8()..],
        None => "",
    };
    let active = &sub[prefix.len()..sub.len() - suffix.len()];
    // An index of its characters, or its end.
    let index = |n: usize| {
        active
            .char_indices()
            .nth(n)
            .map_or(active.len(), |(i, _)| i)
    };
    let (mantissa, exponent) = match sub[prefix.len()..].find(p.exponent) {
        Some(at) if at <= active.len() => {
            // jsonata-js indexes the active part with a position taken from the whole
            // sub-picture; reproduced as is.
            let position = sub[..prefix.len() + at].chars().count();
            (
                &active[..index(position)],
                Some(&active[index(position + 1)..]),
            )
        }
        _ => (active, None),
    };
    let (integer, fractional) = mantissa.split_once(p.decimal).unwrap_or((mantissa, suffix));
    Parts {
        prefix,
        suffix,
        active,
        mantissa,
        exponent,
        integer,
        fractional,
        sub,
    }
}

/// The first rule, the last one checked, that a sub-picture breaks.
fn validate_parts(parts: &Parts<'_>, p: &Props, poll: &dyn Poll) -> Result<()> {
    let is_digit = |c: char| p.is_digit(c);
    let sub = parts.sub;
    let mut error = None;
    let decimal_pos = sub.find(p.decimal);
    if decimal_pos != sub.rfind(p.decimal) {
        error = Some("D3081");
    }
    if sub.find(p.percent) != sub.rfind(p.percent) {
        error = Some("D3082");
    }
    if sub.find(p.per_mille) != sub.rfind(p.per_mille) {
        error = Some("D3083");
    }
    if sub.contains(p.percent) && sub.contains(p.per_mille) {
        error = Some("D3084");
    }
    if !parts.mantissa.contains(|c| p.counts(c)) {
        error = Some("D3085");
    }
    poll.poll(0)?;
    if parts.active.contains(|c| !is_active(c, p)) {
        error = Some("D3086");
    }
    poll.poll(0)?;
    match decimal_pos {
        Some(d) => {
            if sub[..d].ends_with(p.grouping)
                || sub[d + p.decimal.len_utf8()..].starts_with(p.grouping)
            {
                error = Some("D3087");
            }
        }
        None => {
            if parts.integer.ends_with(p.grouping) {
                error = Some("D3088");
            }
        }
    }
    let mut grouped = false;
    if sub
        .chars()
        .any(|c| std::mem::replace(&mut grouped, c == p.grouping) && grouped)
    {
        error = Some("D3089");
    }
    poll.poll(0)?;
    if let Some(pos) = parts.integer.find(p.digit)
        && parts.integer[..pos].contains(is_digit)
    {
        error = Some("D3090");
    }
    if let Some(pos) = parts.fractional.rfind(p.digit)
        && parts.fractional[pos..].contains(is_digit)
    {
        error = Some("D3091");
    }
    if let Some(exponent) = parts.exponent {
        if !exponent.is_empty() && (sub.contains(p.percent) || sub.contains(p.per_mille)) {
            error = Some("D3092");
        }
        if exponent.is_empty() || exponent.contains(|c| !is_digit(c)) {
            error = Some("D3093");
        }
    }
    poll.poll(0)?;
    match error {
        Some(code) => Err(Error::new(code)),
        None => Ok(()),
    }
}

/// Analyses a sub-picture of `picture`.
fn analyse_parts(parts: &Parts<'_>, picture: &str, p: &Props, poll: &dyn Poll) -> Result<Analysis> {
    let digits = |part: &str| part.chars().filter(|&c| p.is_digit(c)).count();
    let counts = |part: &str| part.chars().filter(|&c| p.counts(c)).count();
    // The integer part's separators from the right, each with the digits from it to the end:
    // regular when they are the multiples of the first one's, each once.
    let (mut integer_digits, mut separators, mut step, mut regular) = (0, 0, 0, true);
    for c in parts.integer.chars().rev() {
        integer_digits += usize::from(p.counts(c));
        if c == p.grouping {
            separators += 1;
            if separators == 1 {
                step = integer_digits;
            }
            regular &= integer_digits == separators * step;
        }
    }
    let regular_grouping = if regular { step } else { 0 };
    poll.poll(0)?;
    let mut min_integer = digits(parts.integer);
    let scaling = min_integer;
    let mut min_fraction = digits(parts.fractional);
    let mut max_fraction = counts(parts.fractional);
    if min_integer == 0 && max_fraction == 0 {
        if parts.exponent.is_some() {
            min_fraction = 1;
            max_fraction = 1;
        } else {
            min_integer = 1;
        }
    }
    if parts.exponent.is_some() && min_integer == 0 && parts.integer.contains(p.digit) {
        min_integer = 1;
    }
    if min_integer == 0 && min_fraction == 0 {
        min_fraction = 1;
    }
    let min_exponent = parts.exponent.map_or(0, digits);
    poll.poll(0)?;
    // Every part is a slice of the picture, or empty.
    let range = |part: &str| {
        let start = (part.as_ptr() as usize).wrapping_sub(picture.as_ptr() as usize);
        if part.is_empty() {
            0..0
        } else {
            start..start + part.len()
        }
    };
    Ok(Analysis {
        regular_grouping,
        integer_grouped: separators > 0 && regular_grouping == 0,
        integer_digits,
        min_integer,
        scaling,
        minus: false,
        prefix: range(parts.prefix),
        integer: range(parts.integer),
        fractional: range(parts.fractional),
        fractional_grouped: parts.fractional.contains(p.grouping),
        min_fraction,
        max_fraction,
        min_exponent,
        suffix: range(parts.suffix),
        percent: parts.sub.contains(p.percent),
        per_mille: parts.sub.contains(p.per_mille),
    })
}

/// Formats `value`, failing with `U1001` when the text would be longer than `max` bytes, before
/// the digits and the separators the picture asks for are written.
fn format_picture(picture: &Picture, value: f64, max: usize, poll: &dyn Poll) -> Result<String> {
    let p = &picture.props;
    let family = &picture.family;
    let check = |len: usize| match len > max {
        true => Err(crate::value::string_too_long(max)),
        false => Ok(()),
    };
    // JSON has no NaN, but a host can bind one.
    if value.is_nan() {
        check(p.nan().len())?;
        return Ok(p.nan().to_owned());
    }
    let pic = &picture.variables[usize::from(value < 0.0)];
    let minus = if pic.minus { p.minus() } else { "" };
    let prefix = &picture.source[pic.prefix.clone()];
    let suffix = &picture.source[pic.suffix.clone()];
    let affixes = minus.len() + prefix.len() + suffix.len();
    let adjusted = if pic.percent {
        value * 100.0
    } else if pic.per_mille {
        value * 1000.0
    } else {
        value
    };
    // A number that `%` or `‰` scales past the largest double.
    if !adjusted.is_finite() {
        check(affixes + p.infinity().len())?;
        return Ok([minus, prefix, p.infinity(), suffix].concat());
    }

    // The mantissa and the exponent are scaled and rounded on the number's decimal digits.
    let mut mantissa = Decimal::of(adjusted);
    let scaling = pic.scaling as i64;
    let mut exponent = (pic.min_exponent != 0).then(|| {
        // `scaling` digits before the decimal point; zero has a zero exponent.
        let e = if mantissa.is_zero() {
            0
        } else {
            mantissa.magnitude() - scaling
        };
        mantissa.exponent -= e;
        e
    });
    let dp = pic.max_fraction as i64;
    mantissa.round(dp);
    if let Some(e) = &mut exponent
        && !mantissa.is_zero()
        && mantissa.magnitude() > scaling
    {
        // Rounding carried the mantissa up to 10^scaling.
        mantissa.exponent -= 1;
        mantissa.round(dp);
        *e += 1;
    }
    // What goes around the mantissa: a digit takes a byte at least.
    let around = match exponent {
        Some(e) if e < 0 => affixes + p.exponent.len_utf8() + p.minus().len() + pic.min_exponent,
        Some(_) => affixes + p.exponent.len_utf8() + pic.min_exponent,
        None => affixes,
    };
    check(around + pic.min_integer + pic.min_fraction)?;
    let mut s = Vec::with_capacity(32);
    // The zeros at the end are taken off below: those past the number's own digits, which the
    // optional digits of the picture ask for, are not written, but for the decimal point.
    let places = usize::try_from(-mantissa.exponent).unwrap_or(0);
    mantissa.write(places.max(pic.max_fraction.min(1)), family, &mut s);
    match s.iter().position(|&c| c == '.') {
        None => s.push(p.decimal),
        Some(i) => s[i] = p.decimal,
    }
    let leading = s.iter().take_while(|&&c| c == p.zero).count();
    s.drain(..leading);
    while s.last() == Some(&p.zero) {
        s.pop();
    }
    let decimal_index = |s: &[char]| s.iter().position(|&c| c == p.decimal).unwrap_or(s.len());
    let mut decimal_pos = decimal_index(&s);
    let pad_left = pic.min_integer as isize - decimal_pos as isize;
    let pad_right = pic.min_fraction as isize - (s.len() as isize - decimal_pos as isize - 1);
    if pad_left > 0 {
        s.splice(0..0, std::iter::repeat_n(p.zero, pad_left as usize));
    }
    if pad_right > 0 {
        s.extend(std::iter::repeat_n(p.zero, pad_right as usize));
    }
    decimal_pos = decimal_index(&s);
    poll.poll(0)?;
    // The separators, counted before they are written. The decimal point may go.
    let groups = decimal_pos
        .saturating_sub(1)
        .checked_div(pic.regular_grouping);
    let mut separators = groups.unwrap_or(0);
    if pic.integer_grouped {
        separators += picture.integer_separators(pic, decimal_pos).count();
    }
    if pic.fractional_grouped {
        separators += picture.fraction_separators(pic).count();
    }
    check(around + s.len() - 1 + separators.saturating_mul(p.grouping.len_utf8()))?;
    poll.poll(0)?;
    // The indexes each separator goes in at, as one inserted at a time sees the text.
    if let Some(groups) = groups {
        // From the left, each after the ones already in, where jsonata-js goes from the right.
        let group = pic.regular_grouping;
        let at = (1..=groups)
            .rev()
            .enumerate()
            .map(move |(done, n)| decimal_pos - n * group + done);
        insert_all(&mut s, p.grouping, at);
    } else if pic.integer_grouped {
        let at = picture.integer_separators(pic, decimal_pos);
        insert_all(&mut s, p.grouping, at);
    }
    if pic.fractional_grouped {
        decimal_pos = decimal_index(&s);
        let len = s.len();
        let at = picture
            .fraction_separators(pic)
            .enumerate()
            .map(move |(done, digits)| (digits + decimal_pos + 1).min(len + done));
        insert_all(&mut s, p.grouping, at);
    }
    decimal_pos = decimal_index(&s);
    // Only a separator with no digit after it: an exponent picture with no separator, such as
    // `#e0`, still has a fractional digit (jsonata-js #896, after 2.3.3).
    if decimal_pos + 1 == s.len() {
        s.pop();
    }
    let mut out = String::with_capacity(around + s.len() + 8);
    out.push_str(minus);
    out.push_str(prefix);
    out.extend(s);
    if let Some(e) = exponent {
        let mut digits = Vec::new();
        Decimal {
            digits: e.unsigned_abs().to_string().into_bytes(),
            exponent: 0,
        }
        .write(0, family, &mut digits);
        out.push(p.exponent);
        if e < 0 {
            out.push_str(p.minus());
        }
        out.extend(std::iter::repeat_n(
            p.zero,
            pic.min_exponent.saturating_sub(digits.len()),
        ));
        out.extend(digits);
    }
    out.push_str(suffix);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt_with(v: f64, picture: &str, props: Props) -> String {
        let picture = Picture::parse(picture.into(), props, &Unpolled).unwrap();
        format_picture(&picture, v, usize::MAX, &Unpolled).unwrap()
    }

    fn fmt(v: f64, picture: &str) -> String {
        fmt_with(v, picture, Props::default())
    }

    #[test]
    fn format_number_examples() {
        assert_eq!(fmt(12345.6, "#,###.00"), "12,345.60");
        assert_eq!(fmt(1234.5678, "00.000e0"), "12.346e2");
        assert_eq!(fmt(0.14, "01%"), "14%");
        assert_eq!(fmt(-6.0, "000"), "-006");
        assert_eq!(fmt(1e6, "#,##0"), "1,000,000");
    }

    #[test]
    fn digits_past_valid_code_points_are_replaced() {
        let p = Props {
            zero: '\u{D7FF}',
            ..Props::default()
        };
        assert_eq!(fmt_with(5.0, "\u{D7FF}", p), "\u{FFFD}");
    }

    #[test]
    fn format_number_from_1e21_writes_digits() {
        assert_eq!(fmt(1e21, "#,##0.00"), "1,000,000,000,000,000,000,000.00");
        assert_eq!(fmt(1e20, "0%"), "10000000000000000000000%");
        assert_eq!(fmt(-1.5e22, "0"), "-15000000000000000000000");
        // The shortest digits that convert back, then zeros, not the exact binary value
        // (99999999999999991611392).
        assert_eq!(fmt(1e23, "0"), "100000000000000000000000");
        assert_eq!(fmt(1e300, "#,##0").len(), 301 + 100);
    }

    /// The cases of jsonata-js's pull request #868 in its own tests, which keeps them out of the
    /// suite.
    #[test]
    fn format_number_rounds_the_shortest_decimal_digits() {
        assert_eq!(fmt(1.1, "0.00000000000000000000"), "1.10000000000000000000");
        assert_eq!(
            fmt(0.1 + 0.2, "0.##################"),
            "0.30000000000000004"
        );
        assert_eq!(fmt(531135999999999.94, "0.00"), "531135999999999.94");
        assert_eq!(fmt(9007199254740994.0, "0.00"), "9007199254740994.00");
        assert_eq!(fmt(12345678901234567000.0, "0"), "12345678901234567000");
        assert_eq!(
            fmt(123456789012345678901234.0, "0.000"),
            "123456789012345690000000.000"
        );
        assert_eq!(
            fmt(1.5, &format!("0.{}", "0".repeat(101))),
            format!("1.5{}", "0".repeat(100))
        );
        assert_eq!(
            fmt(1.0, &format!("{}e0", "0".repeat(309))),
            format!("1{}e-308", "0".repeat(308))
        );
        // Half to even on the decimal digits, which the double 1.005 (1.00499…) is not below.
        assert_eq!(fmt(1.005, "0.00"), "1.00");
        assert_eq!(fmt(1.015, "0.00"), "1.02");
        assert_eq!(fmt(0.5, "0"), "0");
        assert_eq!(fmt(-2.5, "0"), "-2");
        assert_eq!(fmt(0.004, "0.00"), "0.00");
        assert_eq!(fmt(5e-324, "0.0"), "0.0");
        assert_eq!(fmt(5e-324, "0.0e0"), "5.0e-324");
        assert_eq!(fmt(0.0012, ".0e0"), ".1e-2");
    }

    /// `insert_sorted` gives the text inserting one separator at a time gives, for every sorted
    /// list of up to four indexes into a text of three characters.
    #[test]
    fn separators_go_in_as_one_at_a_time() {
        let mut lists = vec![vec![]];
        for _ in 0..4 {
            let longer: Vec<Vec<usize>> = lists
                .iter()
                .filter(|l| l.len() == lists.last().unwrap().len())
                .flat_map(|l| (0..=3 + l.len()).map(move |i| [l.as_slice(), &[i]].concat()))
                .collect();
            lists.extend(longer);
        }
        for at in lists.into_iter().filter(|l| l.is_sorted()) {
            let mut one = vec!['a', 'b', 'c'];
            for &i in &at {
                one.insert(i.min(one.len()), ',');
            }
            let mut all = vec!['a', 'b', 'c'];
            insert_sorted(&mut all, ',', at.iter().copied());
            assert_eq!(all, one, "{at:?}");
        }
    }

    /// A long grouped picture formats in linear time: 64,000 separators took seconds.
    #[test]
    fn long_grouped_pictures_take_linear_time() {
        let picture = format!("{}0", "0,".repeat(64_000));
        let started = std::time::Instant::now();
        let out = fmt(1234567.0, &picture);
        assert_eq!(out.len(), picture.len());
        assert!(out.ends_with("1,2,3,4,5,6,7"));
        // The fraction's separators, which jsonata-js finds in the integer part.
        let picture = format!("{}0.{}0", "0,".repeat(32_000), "0,".repeat(32_000));
        assert!(fmt(1.5, &picture).starts_with("0,0,"));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn format_number_writes_nan_and_infinity() {
        assert_eq!(fmt(f64::NAN, "£#,##0.00"), "NaN");
        assert_eq!(fmt(f64::INFINITY, "£#,##0.00"), "£Infinity");
        assert_eq!(fmt(f64::NEG_INFINITY, "£#,##0.00"), "-£Infinity");
        assert_eq!(fmt(f64::NEG_INFINITY, "#,##0.00;(#,##0.00)"), "(Infinity)");
        assert_eq!(fmt(f64::INFINITY, "0.0e0"), "Infinity");
        assert_eq!(fmt(1e308, "0%"), "Infinity%");
        let props = || Props {
            nan: Some("not a number".into()),
            infinity: Some("∞".into()),
            ..Props::default()
        };
        assert_eq!(fmt_with(f64::NAN, "0.00", props()), "not a number");
        assert_eq!(fmt_with(f64::INFINITY, "0.00", props()), "∞");
    }

    #[test]
    fn format_base_writes_exact_digits() {
        assert_eq!(
            to_radix(1e30, 3),
            "212120220222112010021212002200000020022221100201112201012210221"
        );
        assert_eq!(to_radix(2e30, 36), "5dwijtb562osg8s15iww");
        assert_eq!(
            to_radix(1e300, 16),
            format!("17e43c8800759c{}", "0".repeat(236))
        );
        assert_eq!(
            to_radix(-f64::MAX, 2),
            format!("-{}", "1".repeat(53) + &"0".repeat(971))
        );
        assert_eq!(to_radix(0.0, 7), "0");
        assert_eq!(to_radix(-0.0, 7), "0");
        assert_eq!(to_radix(f64::NAN, 16), "NaN");
    }

    #[test]
    fn rounding_helpers() {
        assert_eq!(round(2.5, 0.0), 2.0);
        assert_eq!(round(3.5, 0.0), 4.0);
        assert_eq!(round(-2.5, 0.0), -2.0);
        assert_eq!(round(1.005, 2.0), 1.0);
        assert_eq!(round(12345.0, -2.0), 12300.0);
        assert_eq!(round(-1e300, 20.0), -1e300);
        assert_eq!(to_radix(255.0, 16), "ff");
        assert_eq!(to_radix(-5.0, 2), "-101");
    }
}
