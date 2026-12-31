//! How much the entries of an answer may say again of what a schema says once.
//!
//! A definition says once what every place that refers to it has: its values, its description, the
//! keywords of an application. An answer has an entry for each place, so the 1,000 fields that refer to
//! one list of 1,000 values had a million of them, for a schema of 40 KB (0.41 #29). So what an entry
//! says at length is told where it is said first, which is as long as the schema, and again only
//! while there is room for it. Where there is none the entry leaves it out, and has a digest of it, by
//! which two answers can still be compared.

use std::collections::{BTreeMap, HashSet};
use std::hash::{DefaultHasher, Hasher};

use indexmap::IndexMap;
use jlens_core::clone_json;
use serde_json::Value as JsonValue;

use crate::address::ByAddress;
use crate::counted::looked;
use crate::values::{PER_VALUE, bytes_of, digest, digest_of_text, distinct};

/// What an entry leaves out: the members, by their names in JSON, with a digest of what each says.
pub(crate) type Omitted = BTreeMap<String, String>;

/// A digest as an answer has it.
pub(crate) fn written(digest: u64) -> String {
    format!("{digest:016x}")
}

/// How large an answer may be, beside its schema.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// The bytes that the entries of one value may say again of what the schema says once: four times
    /// those of the schema of SchemaStore whose entries say the most.
    pub again: usize,
    /// The bytes in which an entry says anything at all, however many said it before.
    pub short: usize,
    /// About the bytes that all that is found of one value may hold, unless the schema itself is
    /// large: some 500,000 paths, two and a half times those of the schema of SchemaStore that has the
    /// most. Where a schema has the same in many places, all that is under each of them is a product.
    pub held: usize,
    /// As many times the bytes of the schema as may be held, where that is more: what holds each value
    /// of it once takes fewer.
    pub of_schema: usize,
    /// The shapes of a definition that are kept at each place that refers to it: more are kept once.
    pub few: usize,
    /// The bytes that the documentation of the fields of one list may say again: a list is asked for at
    /// each key that is pressed.
    pub docs: usize,
}

impl Limits {
    pub const OURS: Limits = Limits {
        again: 8 << 20,
        short: 256,
        held: 256 << 20,
        of_schema: 16,
        few: 16,
        docs: 1 << 20,
    };

    /// The limits of an answer that is asked for now, which a test may lower.
    pub fn now() -> Limits {
        #[cfg(test)]
        if let Some(limits) = tests::LIMITS.get() {
            return limits;
        }
        Self::OURS
    }
}

/// What one shape says of a value, which may be long. It is told from the same said elsewhere by
/// where it is in memory: in the schema, which stays there while an answer is made.
#[derive(Clone, Copy)]
pub(crate) enum Said<'r> {
    Text(&'r str),
    Values(&'r [JsonValue]),
    Keywords(&'r IndexMap<String, JsonValue>),
}

impl Said<'_> {
    fn address(self) -> usize {
        match self {
            Said::Text(text) => text.as_ptr().addr(),
            Said::Values(list) => list.as_ptr().addr(),
            Said::Keywords(keywords) => std::ptr::from_ref(keywords).addr(),
        }
    }

    /// About the bytes that it takes in an answer, counted no further than past `most`. One that is
    /// empty takes one too, as there may be many.
    fn bytes(self, most: usize) -> usize {
        looked(1);
        let mut bytes = match self {
            Said::Text(text) => text.len(),
            Said::Values(list) => bytes_of(list, most),
            Said::Keywords(_) => 0,
        };
        if let Said::Keywords(keywords) = self {
            for (name, value) in keywords {
                bytes += name.len() + bytes_of(std::slice::from_ref(value), most);
                if bytes > most {
                    break;
                }
            }
        }
        bytes.max(1)
    }

    fn digests(self) -> Digests {
        let mut digests = Digests::default();
        let mut add = |part: u64| {
            looked(1);
            if digests.parts.insert(part) {
                digests.sum = digests.sum.wrapping_add(part);
            }
        };
        match self {
            Said::Text(text) => add(digest_of_text(text)),
            Said::Values(list) => list.iter().for_each(|value| add(digest(value))),
            Said::Keywords(keywords) => {
                for (name, value) in keywords {
                    add(digest_of_text(name).rotate_left(1) ^ digest(value));
                }
            }
        }
        digests
    }

    /// A digest of it, whatever the order of its values and however many times it has each.
    pub fn digest(self) -> u64 {
        self.digests().sum
    }
}

/// What a value has from one shape, or from all those that a definition stands for, gathered once for
/// all the places that refer to it.
#[derive(Clone, Copy)]
pub(crate) enum Source<'r> {
    One(Said<'r>),
    All(&'r [Said<'r>]),
}

impl<'r> Source<'r> {
    fn address(self) -> usize {
        match self {
            Source::One(said) => said.address(),
            Source::All(all) => all.as_ptr().addr(),
        }
    }

    fn each(&self) -> &[Said<'r>] {
        match self {
            Source::One(said) => std::slice::from_ref(said),
            Source::All(all) => all,
        }
    }
}

/// The first `most` values that `lists` have, each once where `several` list them.
pub(crate) fn listed<'r>(lists: &[Source<'r>], several: bool, most: usize) -> Vec<&'r JsonValue> {
    let mut values = Vec::new();
    for source in lists {
        looked(source.each().len());
        for said in source.each() {
            if let Said::Values(list) = said {
                values.extend(list.iter().take(most - values.len()));
            }
        }
    }
    looked(values.len());
    match several {
        true => distinct(values),
        false => values,
    }
}

/// The digests of the parts of what is said, each once: of each value, of each keyword. Their sum is
/// the digest of it all.
#[derive(Default)]
struct Digests {
    sum: u64,
    parts: HashSet<u64>,
}

/// What is known of what was said at length: many places ask for it.
#[derive(Default)]
struct Known {
    /// An entry told it, or it never fits.
    told: bool,
    bytes: Option<usize>,
    /// Once an entry leaves it out.
    digests: Option<Digests>,
}

/// What is left for the entries of an answer to say again.
pub(crate) struct Room {
    left: usize,
    short: usize,
    known: ByAddress<Known>,
    /// The digests of what is said at one place, by a hash of the addresses of those that say it, of
    /// which the map has as many bits as an address has.
    together: ByAddress<(u64, u64)>,
    /// The parts that may still be gone through to tell which of them several say.
    parts: usize,
}

impl Room {
    pub fn within(limits: Limits) -> Room {
        Room {
            left: limits.again,
            short: limits.short,
            known: ByAddress::default(),
            together: ByAddress::default(),
            parts: 1 << 20,
        }
    }

    /// Room for anything, as often as it is said: for an answer of one entry.
    pub fn endless() -> Room {
        Room::within(Limits {
            again: usize::MAX,
            ..Limits::now()
        })
    }

    /// The bytes of what is short, which says anything at all.
    pub fn short(&self) -> usize {
        self.short
    }

    fn known(&mut self, address: usize) -> &mut Known {
        self.known.or_insert_with(address, Known::default)
    }

    /// Whether what `sources` say takes no more than the bytes in which anything is said.
    fn are_short(&self, sources: &[Source<'_>]) -> bool {
        let mut bytes = 0;
        for source in sources {
            for said in source.each() {
                bytes += said.bytes(self.short);
                if bytes > self.short {
                    return false;
                }
            }
        }
        true
    }

    /// The bytes of `source`, which are counted once.
    fn bytes(&mut self, source: Source<'_>) -> usize {
        let address = source.address();
        if let Some(bytes) = self.known(address).bytes {
            return bytes;
        }
        let mut all = 0;
        for said in source.each() {
            let known = &mut self.known(said.address()).bytes;
            all += *known.get_or_insert_with(|| said.bytes(usize::MAX));
        }
        self.known(address).bytes = Some(all);
        all
    }

    /// Those of its bytes that an entry told before.
    fn again(&mut self, source: Source<'_>) -> usize {
        let told = |room: &Room, address| room.known.get(address).is_some_and(|known| known.told);
        looked(1);
        if told(self, source.address()) {
            return self.bytes(source);
        }
        let mut again = 0;
        if let Source::All(all) = source {
            looked(all.len());
            for said in all {
                if told(self, said.address()) {
                    again += self.bytes(Source::One(*said));
                }
            }
        }
        again
    }

    /// Whether an entry may say what `sources` say: what was told before takes of the room, unless all
    /// is short.
    pub fn fits(&mut self, sources: &[Source<'_>]) -> bool {
        if self.are_short(sources) {
            return true;
        }
        let mut again = 0_usize;
        for source in sources {
            again = again.saturating_add(self.again(*source));
        }
        let fits = again <= self.left;
        if fits {
            self.left -= again;
        }
        for source in sources {
            // What does not fit by itself never will, and is not asked for each of its shapes again.
            if fits || self.again(*source) > self.left {
                self.known(source.address()).told = true;
            }
            if fits && let Source::All(all) = source {
                for said in *all {
                    self.known(said.address()).told = true;
                }
            }
        }
        fits
    }

    /// Leaves out of an entry its member `name`, which `sources` say, with the digest of their parts.
    fn omit(&mut self, name: &str, sources: &[Source<'_>], omitted: &mut Omitted) {
        let mut key = DefaultHasher::new();
        for source in sources {
            key.write_usize(source.address());
        }
        let key = key.finish();
        let kept = self.together.get(key as usize);
        let digest = match kept.filter(|kept| kept.0 == key) {
            Some((_, digest)) => *digest,
            None => {
                let digest = self.digest(sources);
                self.together.or_insert_with(key as usize, || (key, digest));
                digest
            }
        };
        omitted.insert(name.to_owned(), written(digest));
    }

    /// The digest of the parts of `sources`, each once: the same as of one that says them all. Past
    /// [`Room::parts`], one that several say counts for each.
    fn digest(&mut self, sources: &[Source<'_>]) -> u64 {
        let mut all: Vec<Said<'_>> = Vec::new();
        for source in sources {
            all.extend_from_slice(source.each());
        }
        // The parts of the largest are not gone through: it may be beside another at each of many
        // places.
        let (mut largest, mut most, mut others) = (0, 0, 0);
        for (at, said) in all.iter().enumerate() {
            let digests = &mut self.known(said.address()).digests;
            let parts = digests.get_or_insert_with(|| said.digests()).parts.len();
            others += parts;
            if parts > most {
                (largest, most) = (at, parts);
            }
        }
        others -= most;
        looked(all.len() + others);
        let once = others <= self.parts;
        if once {
            self.parts -= others;
        }
        let digests = |at: usize| {
            let known = self.known.get(all[at].address());
            known.and_then(|known| known.digests.as_ref())
        };
        let mut sum = 0_u64;
        let mut new: HashSet<u64> = HashSet::new();
        for at in 0..all.len() {
            let (Some(one), Some(main)) = (digests(at), digests(largest)) else {
                continue;
            };
            if at == largest || !once {
                sum = sum.wrapping_add(one.sum);
                continue;
            }
            for part in &one.parts {
                if !main.parts.contains(part) && new.insert(*part) {
                    sum = sum.wrapping_add(*part);
                }
            }
        }
        sum
    }

    /// The member `name` of an entry, `text`.
    pub fn text(
        &mut self,
        name: &str,
        text: Option<&String>,
        omitted: &mut Omitted,
    ) -> Option<String> {
        let text = text?;
        let source = [Source::One(Said::Text(text))];
        if self.fits(&source) {
            looked(text.len() / PER_VALUE);
            return Some(text.clone());
        }
        self.omit(name, &source, omitted);
        None
    }

    /// The member `name` of an entry, the values of `lists`: of one that `alone` says all, as it
    /// lists them; of several, each once. `None` where there is no list.
    pub fn values(
        &mut self,
        name: &str,
        lists: &[Source<'_>],
        alone: bool,
        omitted: &mut Omitted,
    ) -> Option<Vec<JsonValue>> {
        if lists.is_empty() {
            return None;
        }
        if !self.fits(lists) {
            self.omit(name, lists, omitted);
            return None;
        }
        let values = listed(lists, !alone, usize::MAX);
        Some(values.into_iter().map(clone_json).collect())
    }

    /// The keywords of an application that `sources` have, those of the first before those of the
    /// others. Where there is no room for all, those of the first few that are short: the one by which
    /// an application knows the field, at its place, among them.
    pub fn extensions(
        &mut self,
        sources: &[Source<'_>],
        omitted: &mut Omitted,
    ) -> IndexMap<String, JsonValue> {
        let mut out = IndexMap::new();
        if sources.is_empty() {
            return out;
        }
        let fits = self.fits(sources);
        if !fits {
            self.omit("extensions", sources, omitted);
        }
        let (mut most, mut left) = match fits {
            true => (usize::MAX, usize::MAX),
            false => (self.short / PER_VALUE, self.short),
        };
        for source in sources {
            for said in source.each() {
                let Said::Keywords(keywords) = said else {
                    continue;
                };
                for (name, value) in *keywords {
                    if most == 0 {
                        return out;
                    }
                    most -= 1;
                    looked(1);
                    if !fits {
                        let bytes = name.len() + bytes_of(std::slice::from_ref(value), left);
                        match left.checked_sub(bytes) {
                            Some(rest) => left = rest,
                            None => continue,
                        }
                    }
                    (out.entry(name.clone())).or_insert_with(|| clone_json(value));
                }
            }
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    use serde_json::json;

    use super::*;

    thread_local! {
        pub static LIMITS: Cell<Option<Limits>> = const { Cell::new(None) };
    }

    /// The least room, where only what is short is said again.
    const NONE: Limits = Limits {
        again: 0,
        ..Limits::OURS
    };

    /// What an entry tells of `lists`, and what it leaves out.
    fn values(room: &mut Room, lists: &[&[JsonValue]]) -> (Option<Vec<JsonValue>>, Omitted) {
        let lists = lists.iter().map(|list| Source::One(Said::Values(list)));
        told(room, &lists.collect::<Vec<_>>())
    }

    fn told(room: &mut Room, lists: &[Source<'_>]) -> (Option<Vec<JsonValue>>, Omitted) {
        let mut omitted = Omitted::new();
        let told = room.values("enum", lists, false, &mut omitted);
        (told, omitted)
    }

    fn list(range: std::ops::Range<usize>) -> Vec<JsonValue> {
        range.map(|i| format!("value {i}").into()).collect()
    }

    #[test]
    fn what_is_long_is_told_again_while_there_is_room() {
        let long = list(0..100);
        let bytes = bytes_of(&long, usize::MAX);
        assert_eq!(bytes, 100 * PER_VALUE + 790);
        let mut room = Room::within(Limits {
            again: 2 * bytes,
            ..Limits::OURS
        });
        for _ in 0..3 {
            assert_eq!(
                values(&mut room, &[&long]),
                (Some(long.clone()), Omitted::new())
            );
        }
        let (told, omitted) = values(&mut room, &[&long]);
        assert_eq!(told, None);
        assert_eq!(omitted.keys().collect::<Vec<_>>(), ["enum"]);
        // One that nothing told before is told, and what is short is told always.
        let other = list(100..200);
        assert_eq!(values(&mut room, &[&other]).0, Some(other.clone()));
        assert_eq!(values(&mut room, &[&other]).0, None);
        let short = list(0..5);
        for _ in 0..100 {
            assert_eq!(values(&mut room, &[&short]).0, Some(short.clone()));
        }
    }

    /// A union is gathered once, and says what its definitions say: their lists were told, whether by
    /// it or by one of them, however many other unions have them too.
    #[test]
    fn what_a_union_says_is_what_each_of_its_parts_says() {
        let lists: Vec<_> = (0..4).map(|i| list(i * 100..(i + 1) * 100)).collect();
        let said: Vec<_> = lists.iter().map(|list| Said::Values(list)).collect();
        let mut room = Room::within(NONE);
        assert!(told(&mut room, &[Source::All(&said)]).0.is_some());
        for union in [&said[..], &said[1..], &said[..2]] {
            assert_eq!(told(&mut room, &[Source::All(union)]).0, None);
        }
        assert_eq!(told(&mut room, &[Source::One(said[3])]).0, None);
        // The other way round, and where one of them alone is new.
        let mut room = Room::within(NONE);
        assert!(told(&mut room, &[Source::One(said[3])]).0.is_some());
        assert_eq!(told(&mut room, &[Source::All(&said)]).0, None);
        let others = said[..3].to_vec();
        assert!(told(&mut room, &[Source::All(&others)]).0.is_some());
        let bytes = bytes_of(&lists[3], usize::MAX);
        let mut room = Room::within(Limits {
            again: bytes,
            ..NONE
        });
        assert!(told(&mut room, &[Source::One(said[3])]).0.is_some());
        assert!(told(&mut room, &[Source::All(&said)]).0.is_some());
        assert_eq!(room.left, 0);
    }

    /// Many places may refer to a union for which there is no room.
    #[test]
    fn what_does_not_fit_is_asked_for_once() {
        let lists: Vec<_> = (0..100).map(|i| list(i * 100..(i + 1) * 100)).collect();
        let said: Vec<_> = lists.iter().map(|list| Said::Values(list)).collect();
        let mut room = Room::within(NONE);
        assert!(told(&mut room, &[Source::One(said[0])]).0.is_some());
        let looks = crate::counted::looks(|| {
            for _ in 0..1_000 {
                assert_eq!(told(&mut room, &[Source::All(&said)]).0, None);
            }
        });
        assert!(looks < 50_000, "{looks}");
        // Nor are those that say nothing gone through at each place.
        let nothing = vec![Vec::new(); 10_000];
        let said: Vec<_> = nothing.iter().map(|list| Said::Values(list)).collect();
        assert!(told(&mut room, &[Source::All(&said)]).0.is_some());
        let looks = crate::counted::looks(|| {
            for _ in 0..1_000 {
                assert_eq!(told(&mut room, &[Source::All(&said)]).0, None);
            }
        });
        assert!(looks < 400_000, "{looks}");
    }

    #[test]
    fn a_digest_is_of_what_several_say_together() {
        let (all, some, more) = (list(0..90), list(30..60), list(60..120));
        let digest = |lists: &[&[JsonValue]]| {
            let mut room = Room::within(NONE);
            assert!(values(&mut room, lists).0.is_some());
            let (told, omitted) = values(&mut room, lists);
            assert_eq!(told, None);
            // It is kept for the next, and is the same.
            assert_eq!(values(&mut room, lists).1, omitted);
            omitted["enum"].clone()
        };
        let of = |list: &[JsonValue]| written(Said::Values(list).digest());
        assert_eq!(digest(&[&all]), of(&all));
        assert_eq!(digest(&[&all, &some]), of(&all));
        assert_eq!(digest(&[&some, &all]), of(&all));
        for lists in [[&all[..], &some, &more], [&more[..], &all, &some]] {
            assert_eq!(digest(&lists), of(&list(0..120)));
        }
        // A value that is not in the longest list, and is in two of the others.
        assert_eq!(digest(&[&more, &list(100..130), &all]), of(&list(0..130)));
        // Whatever the order, and however many times a value is there.
        let mut turned: Vec<_> = all.iter().rev().chain(&some).cloned().collect();
        assert_eq!(digest(&[&turned]), of(&all));
        turned[7] = json!("another");
        assert_ne!(digest(&[&turned]), of(&all));
    }

    /// An answer is kept, and compared with one of another machine: a digest is the same on each.
    #[test]
    fn a_digest_is_the_same_everywhere() {
        let text = |text| written(digest_of_text(text));
        assert_eq!(text("open"), "58f7cc3feda29a10");
        assert_eq!(text(""), "f52a15e9a9b5e89b");
        let value = |value: JsonValue| written(digest(&value));
        assert_eq!(value(json!("open")), "f6526d554c7eb199");
        assert_eq!(
            value(json!({"a": [1, null], "b": true})),
            "ec6d211cf9d7b0a8"
        );
    }

    #[test]
    fn a_long_text_is_left_out_as_values_are() {
        let long = "word ".repeat(100);
        let mut room = Room::within(NONE);
        let mut omitted = Omitted::new();
        assert_eq!(room.text("domain", None, &mut omitted), None);
        assert_eq!(
            room.text("domain", Some(&long), &mut omitted).as_ref(),
            Some(&long)
        );
        assert_eq!(
            room.text("domain", Some(&"short".to_owned()), &mut omitted)
                .as_deref(),
            Some("short")
        );
        assert_eq!(omitted, Omitted::new());
        assert_eq!(room.text("domain", Some(&long), &mut omitted), None);
        assert_eq!(omitted["domain"], written(digest_of_text(&long)));
    }

    /// The keywords that a field has at its place are kept, where they are short, and so are the
    /// first of those of its definition.
    #[test]
    fn keywords_that_are_short_stay() {
        let keywords = |value: JsonValue| -> IndexMap<String, JsonValue> {
            let JsonValue::Object(keywords) = value else {
                panic!("{value}");
            };
            keywords.into_iter().collect()
        };
        let notes: Vec<_> = (0..200).map(|i| json!({"note": i})).collect();
        let own = keywords(json!({"x-id": 17, "x-kind": "own"}));
        let shared = keywords(json!({"x-notes": notes, "x-kind": "shared", "x-unit": "kg"}));
        let both = [&own, &shared].map(|one| Source::One(Said::Keywords(one)));
        let mut room = Room::within(NONE);
        let mut omitted = Omitted::new();
        let told = room.extensions(&both, &mut omitted);
        assert_eq!(
            told.keys().collect::<Vec<_>>(),
            ["x-id", "x-kind", "x-notes", "x-unit"]
        );
        assert_eq!((told["x-kind"].as_str(), omitted.len()), (Some("own"), 0));
        let told = room.extensions(&both, &mut omitted);
        assert_eq!(
            told.keys().collect::<Vec<_>>(),
            ["x-id", "x-kind", "x-unit"]
        );
        assert_eq!(omitted.keys().collect::<Vec<_>>(), ["extensions"]);
        // Of very many that are short, the first few.
        let many: Vec<_> = (0..1_000).map(|i| (format!("x-{i}"), json!(i))).collect();
        let many = many.into_iter().collect();
        let many = [Source::One(Said::Keywords(&many))];
        assert_eq!(room.extensions(&many, &mut omitted).len(), 1_000);
        assert_eq!(room.extensions(&many, &mut omitted).len(), 13);
        // One that comes after many that are long is not looked for.
        for (long, short) in [(15, 1), (16, 0)] {
            let mut room = Room::within(NONE);
            let all = (0..long).map(|i| (format!("x-{i}"), json!("long ".repeat(60))));
            let all = all.chain([("x-id".to_owned(), json!(17))]).collect();
            let all = [Source::One(Said::Keywords(&all))];
            assert_eq!(room.extensions(&all, &mut omitted).len(), long + 1);
            assert_eq!(room.extensions(&all, &mut omitted).len(), short);
        }
    }

    /// What `run` gives where answers have these limits.
    pub(crate) fn within<T>(limits: Limits, run: impl FnOnce() -> T) -> T {
        LIMITS.set(Some(limits));
        let told = run();
        LIMITS.set(None);
        told
    }
}
