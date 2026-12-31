//! JSON values as JSONata and JSON Schema compare them, and sets of them: the values that a
//! schema lists (`enum`, `const`, `examples`), and the literals compared with them.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::{Number, Value as JsonValue};

use crate::counted::looked;

/// Whether two JSON values are equal as JSONata and JSON Schema compare them: numbers by value,
/// at any depth, so that `2` and `2.0` are the same, and `0` and `-0.0`. Two integers are compared
/// by their digits, as JSON Schema does: past 2^53, JSONata reads several as one number, but a list
/// that has two such codes has both. It keeps a stack of its own, as a literal may nest as deep as
/// the parser allows.
pub(crate) fn same_value(a: &JsonValue, b: &JsonValue) -> bool {
    looked(1);
    let same_number = |x: &Number, y: &Number| match (x.as_i64(), y.as_i64()) {
        (Some(x), Some(y)) => x == y,
        _ => match (x.as_u64(), y.as_u64()) {
            (Some(x), Some(y)) => x == y,
            _ => x.as_f64() == y.as_f64(),
        },
    };
    // Whether the two are the same, but for what they hold.
    let alike = |a: &JsonValue, b: &JsonValue| match (a, b) {
        (JsonValue::Number(x), JsonValue::Number(y)) => same_number(x, y),
        (JsonValue::String(x), JsonValue::String(y)) => x == y,
        (JsonValue::Bool(x), JsonValue::Bool(y)) => x == y,
        (JsonValue::Null, JsonValue::Null) => true,
        (JsonValue::Array(x), JsonValue::Array(y)) => x.len() == y.len(),
        (JsonValue::Object(x), JsonValue::Object(y)) => {
            x.len() == y.len() && x.keys().all(|name| y.contains_key(name))
        }
        _ => false,
    };
    if !alike(a, b) {
        return false;
    }
    if !matches!(a, JsonValue::Array(_) | JsonValue::Object(_)) {
        return true;
    }
    let mut pending = vec![(a, b)];
    while let Some(pair) = pending.pop() {
        let from = pending.len();
        match pair {
            (JsonValue::Array(x), JsonValue::Array(y)) => pending.extend(x.iter().zip(y)),
            (JsonValue::Object(x), JsonValue::Object(y)) => {
                pending.extend(x.iter().filter_map(|(name, v)| Some((v, y.get(name)?))));
            }
            _ => {}
        }
        if !pending[from..].iter().all(|(a, b)| alike(a, b)) {
            return false;
        }
    }
    true
}

/// A value to look for in a set, equal to those that are the same ([`same_value`]).
#[derive(Clone, Copy)]
struct ByValue<'a>(&'a JsonValue);

impl PartialEq for ByValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        same_value(self.0, other.0)
    }
}

impl Eq for ByValue<'_> {}

impl Hash for ByValue<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.0 {
            JsonValue::Array(_) | JsonValue::Object(_) => {
                state.write_u64(hash_within::<DefaultHasher>(self.0, hash_one));
            }
            _ => hash_one(self.0, state),
        }
    }
}

/// Hashes what `value` is, but for what it holds.
fn hash_one<H: Hasher>(value: &JsonValue, state: &mut H) {
    match value {
        JsonValue::Null => state.write_u8(0),
        JsonValue::Bool(b) => state.write_u8(1 + u8::from(*b)),
        // Adding zero makes `-0.0` a `0.0`.
        JsonValue::Number(n) => {
            state.write_u64((n.as_f64().unwrap_or(f64::NAN) + 0.0).to_bits());
        }
        JsonValue::String(s) => hash_text(s, state),
        JsonValue::Array(items) => state.write_usize(items.len()),
        JsonValue::Object(members) => state.write_usize(members.len()),
    }
}

/// Hashes a text as any hasher does now, which `std` does not say of its own `Hash`.
fn hash_text<H: Hasher>(text: &str, state: &mut H) {
    state.write(text.as_bytes());
    state.write_u8(0xff);
}

/// The hash of `value` with all that it holds: each value inside, at any depth, is hashed with the
/// path to it, by `one`, and the hashes are added up, so that the order of the members of an object
/// tells no two apart. The stack is its own, as that of `same_value`.
fn hash_within<H: Hasher + Default>(value: &JsonValue, one: fn(&JsonValue, &mut H)) -> u64 {
    let (mut sum, mut pending) = (0_u64, vec![(value, 0_u64)]);
    let hashed = |path: u64, hash: &dyn Fn(&mut H)| {
        let mut hasher = H::default();
        hasher.write_u64(path);
        hash(&mut hasher);
        hasher.finish()
    };
    while let Some((value, path)) = pending.pop() {
        sum = sum.wrapping_add(hashed(path, &|hasher| one(value, hasher)));
        match value {
            JsonValue::Array(items) => {
                let items = items.iter().enumerate();
                pending
                    .extend(items.map(|(at, item)| (item, hashed(path, &|h| h.write_usize(at)))));
            }
            JsonValue::Object(members) => {
                let members = members.iter();
                pending.extend(members.map(|(name, v)| (v, hashed(path, &|h| hash_text(name, h)))));
            }
            _ => {}
        }
    }
    sum
}

/// Digests of what an answer leaves out ([`Room`](crate::room::Room)), which another answer is
/// compared with: the same on every machine, in every package and in every build, as no hasher of
/// `std` says that its own are. FNV-1a, whose bits are then mixed as SplitMix64 does, as digests are
/// added up.
struct Digest(u64);

impl Default for Digest {
    fn default() -> Self {
        Digest(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for Digest {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.write(&n.to_le_bytes());
    }

    // As wide in WebAssembly, whose `usize` has 32 bits.
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn finish(&self) -> u64 {
        let n = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        n ^ (n >> 31)
    }
}

/// A digest of `value`, the same for two values that are the same, but for a whole number past
/// 2^53, which is told from one written with a fraction or an exponent: a code is one of its digits.
pub(crate) fn digest(value: &JsonValue) -> u64 {
    hash_within::<Digest>(value, |value, state| {
        state.write_u8(match value {
            JsonValue::Null => 0,
            JsonValue::Bool(_) => 1,
            JsonValue::Number(_) => 2,
            JsonValue::String(_) => 3,
            JsonValue::Array(_) => 4,
            JsonValue::Object(_) => 5,
        });
        hash_one(value, state);
        let digits = |n: &Number| {
            n.as_u64()
                .or_else(|| n.as_i64().map(|n| n.unsigned_abs()))
                .filter(|n| *n > 1 << 53)
        };
        if let Some(digits) = value.as_number().and_then(digits) {
            state.write_u64(digits);
        }
    })
}

/// A digest of a text.
pub(crate) fn digest_of_text(text: &str) -> u64 {
    let mut digest = Digest::default();
    digest.write(text.as_bytes());
    digest.finish()
}

/// About the bytes that `values` take in an answer: those of each text and name, and
/// [`PER_VALUE`] for each value, of which a short one takes more in memory than in JSON. No more are
/// counted past `most`.
pub(crate) fn bytes_of(values: &[JsonValue], most: usize) -> usize {
    let mut bytes = 0;
    let mut pending: Vec<&JsonValue> = Vec::new();
    for value in values {
        bytes += PER_VALUE;
        let mut next = Some(value);
        while let Some(value) = next {
            // What a value holds counts with it, so that a long list is not gone through past `most`.
            bytes += match value {
                JsonValue::String(text) => text.len(),
                JsonValue::Array(items) => PER_VALUE * items.len(),
                JsonValue::Object(members) => PER_VALUE * members.len(),
                _ => 0,
            };
            if bytes > most {
                return bytes;
            }
            match value {
                JsonValue::Array(items) => pending.extend(items),
                JsonValue::Object(members) => {
                    bytes += members.keys().map(String::len).sum::<usize>();
                    pending.extend(members.values());
                }
                _ => {}
            }
            next = pending.pop();
        }
    }
    bytes
}

/// The bytes that a value counts for besides its text ([`bytes_of`]).
pub(crate) const PER_VALUE: usize = 16;

/// A set of JSON values, the same as [`same_value`] tells. A few are looked for one by one, as most
/// schemas list a few, and many by a hash, so that two long lists are united, or compared, in time
/// that grows with their length.
#[derive(Default)]
pub(crate) struct Values<'a> {
    few: Vec<&'a JsonValue>,
    /// All of them, once there are more than [`Values::FEW`].
    many: HashSet<ByValue<'a>>,
}

impl<'a> Values<'a> {
    const FEW: usize = 16;

    /// The set of `values`.
    pub fn of(values: impl IntoIterator<Item = &'a JsonValue>) -> Self {
        let mut set = Values::default();
        for value in values {
            set.insert(value);
        }
        set
    }

    /// Adds a value; false when the set had it.
    pub fn insert(&mut self, value: &'a JsonValue) -> bool {
        if !self.many.is_empty() {
            looked(1);
            return self.many.insert(ByValue(value));
        }
        let new = !self.contains(value);
        if new {
            self.few.push(value);
            if self.few.len() > Self::FEW {
                self.many.extend(self.few.drain(..).map(ByValue));
            }
        }
        new
    }

    /// Whether the set has `value`.
    pub fn contains(&self, value: &JsonValue) -> bool {
        match self.many.is_empty() {
            true => self.few.iter().any(|v| same_value(v, value)),
            false => {
                looked(1);
                self.many.contains(&ByValue(value))
            }
        }
    }
}

/// `values` in their order, each once.
pub(crate) fn distinct<'a>(values: impl IntoIterator<Item = &'a JsonValue>) -> Vec<&'a JsonValue> {
    let mut seen = Values::default();
    let values = values.into_iter();
    values.filter(|value| seen.insert(value)).collect()
}

/// Drops from `list` the values that are the same as one before them.
pub(crate) fn keep_first(list: &mut Vec<JsonValue>) {
    if list.len() < 2 {
        return;
    }
    let mut seen = Values::default();
    let first: Vec<bool> = list.iter().map(|value| seen.insert(value)).collect();
    let mut first = first.into_iter();
    list.retain(|_| first.next().unwrap_or(true));
}

/// Adds to `list` the values of `others` that it does not have, each once.
pub(crate) fn unite(list: &mut Vec<JsonValue>, others: Vec<JsonValue>) {
    if others.is_empty() {
        return;
    }
    let mut seen = Values::of(list.iter());
    let new: Vec<bool> = others.iter().map(|value| seen.insert(value)).collect();
    let others = others.into_iter().zip(new);
    list.extend(others.filter_map(|(value, new)| new.then_some(value)));
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::counted::looks;

    fn hash(value: &JsonValue) -> u64 {
        let mut hasher = DefaultHasher::new();
        ByValue(value).hash(&mut hasher);
        hasher.finish()
    }

    /// Values close to one another: of few names and few scalars, some of which are the same
    /// number written in two ways.
    fn value() -> impl Strategy<Value = JsonValue> {
        let scalar = prop::sample::select(vec![
            json!(null),
            json!(true),
            json!(false),
            json!(0),
            json!(-0.0),
            json!(1),
            json!(1.0),
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_993_u64),
            json!(9_007_199_254_740_992_u64),
            json!(""),
            json!("a"),
            json!("1"),
        ]);
        scalar.prop_recursive(3, 12, 3, |inner| {
            let names = prop::sample::select(vec!["a", "b", "c"]);
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..3).prop_map(JsonValue::from),
                prop::collection::vec((names, inner), 0..3).prop_map(|members| {
                    let members = members.into_iter().map(|(n, v)| (n.to_owned(), v));
                    JsonValue::Object(members.collect())
                }),
            ]
        })
    }

    #[test]
    fn numbers_are_the_same_by_value_and_objects_in_any_order() {
        for (a, b) in [
            (json!(1), json!(1.0)),
            (json!(0), json!(-0.0)),
            (
                json!([1, {"a": 1, "b": [2]}]),
                json!([1.0, {"b": [2.0], "a": 1}]),
            ),
        ] {
            assert!(same_value(&a, &b), "{a} {b}");
            assert_eq!(hash(&a), hash(&b), "{a} {b}");
            assert_eq!(digest(&a), digest(&b), "{a} {b}");
        }
        for (a, b) in [
            (json!(1), json!("1")),
            (json!(1), json!(true)),
            (json!(null), json!(0)),
            (json!([]), json!({})),
            (json!([1, 2]), json!([2, 1])),
            (json!([[1], 2]), json!([1, [2]])),
            (json!({"a": 1, "b": 2}), json!({"a": 2, "b": 1})),
            (json!({"a": {"b": 1}}), json!({"b": {"a": 1}})),
        ] {
            assert!(!same_value(&a, &b), "{a} {b}");
            assert_ne!(digest(&a), digest(&b), "{a} {b}");
        }
    }

    /// Many values of any kind are looked for in a set at about one comparison each, and uniting
    /// them with others keeps the order in which each comes first.
    #[test]
    fn a_long_list_compares_each_value_once_or_so() {
        type Kind = fn(usize) -> JsonValue;
        let kinds: [Kind; 5] = [
            |i| json!(format!("code-{i}")),
            |i| json!(i),
            |i| json!([i]),
            |i| json!({"code": i, "kind": "x"}),
            |i| json!([[{"deep": [i]}]]),
        ];
        for kind in kinds {
            let list: Vec<JsonValue> = (0..4_000).map(kind).collect();
            let others: Vec<JsonValue> = (2_000..6_000).rev().map(kind).collect();
            let mut united = list.clone();
            let count = looks(|| unite(&mut united, others.clone()));
            // Each is looked for once. Those compared are the first few, those in both, and here
            // and there two whose hashes begin alike.
            assert!(count < 8_000 + 3_000, "{count}: {}", list[0]);
            let expected = (0..4_000).chain((4_000..6_000).rev()).map(kind);
            assert!(united.into_iter().eq(expected), "{}", list[0]);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        /// Two values that are the same have one hash, so that a set finds one by the other, and one
        /// digest, which no other value has.
        #[test]
        fn the_same_values_have_the_same_hash(a in value(), b in value()) {
            prop_assert!(same_value(&a, &a.clone()));
            if same_value(&a, &b) {
                prop_assert_eq!(hash(&a), hash(&b));
            }
            prop_assert_eq!(digest(&a) == digest(&b), same_value(&a, &b));
        }

        /// A set tells what looking for a value one by one does, few or many as they are.
        #[test]
        fn a_set_tells_what_a_list_does(
            list in prop::collection::vec(value(), 0..60),
            others in prop::collection::vec(value(), 0..60),
        ) {
            let mut expected: Vec<&JsonValue> = Vec::new();
            for value in list.iter().chain(&others) {
                if !expected.iter().any(|v| same_value(v, value)) {
                    expected.push(value);
                }
            }
            prop_assert_eq!(&distinct(list.iter().chain(&others)), &expected);
            let mut united: Vec<JsonValue> = distinct(&list).into_iter().cloned().collect();
            unite(&mut united, others.clone());
            prop_assert_eq!(united.iter().collect::<Vec<_>>(), expected.clone());
            let mut all: Vec<JsonValue> = list.iter().chain(&others).cloned().collect();
            keep_first(&mut all);
            prop_assert_eq!(all.iter().collect::<Vec<_>>(), expected);
            let set = Values::of(&list);
            for value in &others {
                let listed = list.iter().any(|v| same_value(v, value));
                prop_assert_eq!(set.contains(value), listed);
            }
        }
    }
}
