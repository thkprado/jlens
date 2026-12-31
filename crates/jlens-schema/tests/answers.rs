//! How large the answers over a schema may be: what a definition says once is told at each place that
//! refers to it while there is room for it, and then left out, with a digest of it (0.41 #29).

use jlens_core::Expression;
use jlens_schema::{LanguageService, ListedField, Schema, Use, Uses};
use serde_json::{Map, Value, json};

/// A service over an object of `n` fields that refer to a definition.
fn service(n: usize, field: fn(usize) -> Value, definition: Value) -> LanguageService {
    let fields: Map<String, Value> = (0..n).map(|i| (format!("f{i:04}"), field(i))).collect();
    let schema = json!({"type": "object", "properties": fields, "$defs": {"code": definition}});
    LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()))
}

fn referring(_: usize) -> Value {
    json!({"$ref": "#/$defs/code"})
}

fn uses(service: &LanguageService, text: &str) -> Uses {
    service.uses_of(&Expression::compile(text).unwrap())
}

fn length(answer: &impl serde::Serialize) -> usize {
    serde_json::to_string(answer).unwrap().len()
}

/// Values that take 8 KB in an answer: past 1,000 places there is no room for them.
fn codes(first: &str) -> Value {
    let others = (1..400).map(|i| json!(format!("{i:04}")));
    let codes: Vec<Value> = std::iter::once(json!(first)).chain(others).collect();
    json!({"type": "string", "enum": codes})
}

#[test]
fn the_values_of_a_definition_are_told_while_there_is_room() {
    let service = service(3_000, referring, codes("0000"));
    let answer = uses(&service, "**");
    let fields: Vec<(&String, &Use)> = answer.input.iter().flatten().skip(1).collect();
    assert_eq!(fields.len(), 3_000);
    let told = fields
        .iter()
        .take_while(|(_, one)| one.enumeration.is_some());
    let told = told.count();
    // 8 MiB, at 20 bytes for each value.
    assert_eq!(told, 1 + (8 << 20) / (400 * 20));
    for (path, one) in &fields[..told] {
        assert!(
            one.enumeration.as_ref().unwrap().len() == 400 && one.omitted.is_empty(),
            "{path}"
        );
    }
    let digest = &fields[told].1.omitted["enum"];
    for (path, one) in &fields[told..] {
        assert!(one.enumeration.is_none() && one.closed, "{path}");
        assert_eq!(
            one.omitted.iter().collect::<Vec<_>>(),
            [(&"enum".to_owned(), digest)]
        );
    }
    let length = length(&answer);
    assert!(length < 4 << 20, "{length}");

    // The list of fields tells the same.
    let listed = service.fields();
    for ((path, one), field) in fields.iter().zip(&listed[1..]) {
        assert_eq!((*path, &one.omitted), (&field.path, &field.omitted));
        assert_eq!(
            (&one.enumeration, one.closed),
            (&field.enumeration, field.closed)
        );
        assert_eq!(field.type_summary, "string");
    }

    // An answer is read back as it was.
    let kept = serde_json::to_value(&answer).unwrap();
    assert_eq!(Uses::from_json(&kept).unwrap(), answer);
    let kept = serde_json::to_value(&listed[told + 1]).unwrap();
    assert_eq!(kept["omitted"], json!({"enum": digest}));
    assert_eq!(
        serde_json::from_value::<ListedField>(kept).unwrap(),
        listed[told + 1]
    );
}

#[test]
fn what_changed_is_told_where_the_values_are_left_out() {
    let of = |definition| uses(&service(2_000, referring, definition), "**");
    let old = of(codes("0000"));
    assert!(old.changes(&of(codes("0000"))).is_empty());
    let new = of(codes("last"));
    let changes = old.changes(&new).input;
    assert!(changes.added.is_empty() && changes.removed.is_empty());
    assert_eq!(changes.changed.len(), 2_000);
    for (path, change) in &changes.changed {
        let told = old.input.as_ref().unwrap()[path].enumeration.is_some();
        match &change.enumeration {
            Some(values) => {
                assert!(told && change.omitted.is_empty(), "{path}");
                assert_eq!(values.added, [json!("last")]);
                assert_eq!(values.removed, [json!("0000")]);
            }
            None => assert!(!told && change.omitted == ["enum"], "{path}"),
        }
    }
}

/// What one answer tells and another leaves out is the same: fields before it may leave less room.
#[test]
fn what_one_answer_leaves_out_and_another_tells_is_no_change() {
    let long: Vec<Value> = (0..800).map(|i| json!(format!("{i:04}"))).collect();
    let of = |first: &str| {
        let field = |i: usize| match i {
            0..1_000 => json!({"$ref": format!("#/$defs/{first}")}),
            _ => referring(i),
        };
        let fields: Map<String, Value> =
            (0..2_000).map(|i| (format!("f{i:04}"), field(i))).collect();
        let schema = json!({
            "type": "object",
            "properties": fields,
            "$defs": {"code": codes("0000"), "long": {"type": "string", "enum": long}}
        });
        let schema = Schema::from_json_schema(&schema).unwrap();
        uses(&LanguageService::new(Some(schema)), "**")
    };
    let (old, new) = (of("code"), of("long"));
    let told = |answer: &Uses| {
        let fields = answer.input.iter().flatten();
        let after = fields.filter(|(path, _)| path.as_str() >= "f1000");
        after.filter(|(_, one)| one.enumeration.is_some()).count()
    };
    assert_eq!((told(&old), told(&new)), (49, 1));
    for (old, new) in [(&old, &new), (&new, &old)] {
        let changes = old.changes(new).input.changed;
        assert_eq!(changes.len(), 1_000);
        assert!(changes.keys().all(|path| path.as_str() < "f1000"));
    }
}

/// Definitions that are each a union of all those before say what those say, and there is room for
/// that as if they said it themselves.
#[test]
fn what_unions_say_of_one_another_is_said_again() {
    let mut definitions = Map::new();
    let mut fields = Map::new();
    for i in 0..60 {
        // Each leads back to itself, so that a load keeps it once.
        let own = (0..200).map(|j| json!([format!("{i:03}{j:05}")]));
        let own = json!({
            "type": "array",
            "items": {"$ref": format!("#/$defs/d{i}")},
            "enum": own.collect::<Vec<Value>>()
        });
        definitions.insert(format!("own{i}"), own);
        let before = (0..i).map(|j| json!({"$ref": format!("#/$defs/d{j}")}));
        let own = json!({"$ref": format!("#/$defs/own{i}")});
        let all: Vec<Value> = before.chain([own]).collect();
        definitions.insert(format!("d{i}"), json!({"anyOf": all}));
        // The union of the most is told first.
        for j in 0..20 {
            let name = format!("f{:02}{j:02}", 59 - i);
            fields.insert(name, json!({"$ref": format!("#/$defs/d{i}")}));
        }
    }
    let schema = json!({"type": "object", "properties": fields, "$defs": definitions});
    let service = LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()));
    let input = uses(&service, "**").input.unwrap();
    let fields = || input.iter().filter(|(path, _)| path.len() == 5);
    assert_eq!(fields().count(), 60 * 20);
    let mut told = 0;
    let mut left_out = 0;
    for (path, one) in fields() {
        let lists = 60 - path[1..3].parse::<usize>().unwrap();
        match &one.enumeration {
            Some(values) => {
                assert!(
                    values.len() == 200 * lists && one.omitted.is_empty(),
                    "{path}"
                );
                told += values.len();
            }
            None => {
                assert!(one.omitted.contains_key("enum"), "{path}");
                left_out += 1;
            }
        }
        let first = &input[&format!("{}00", &path[..3])];
        assert!(
            first.omitted.is_empty() || first.omitted == one.omitted,
            "{path}"
        );
    }
    // Each list is told once, however many unions have it, and what is told beside that has room for
    // 8 MiB: a value takes 40 bytes at least.
    let again = (told - 60 * 200) * 40;
    assert!((4 << 20..=8 << 20).contains(&again), "{again}");
    assert!(left_out > 0);
}

/// What a field says at its place is told whatever its definition says, and so is what is short.
#[test]
fn what_a_field_says_itself_is_told() {
    let field =
        |i: usize| json!({"$ref": "#/$defs/code", "title": format!("Field {i}"), "x-id": i});
    // One that leads to itself is not copied by a load, however few refer to it.
    let definition = json!({
        "type": "object",
        "properties": {"next": {"$ref": "#/$defs/code"}},
        "enum": [{}, {"next": {}}],
        "description": "What a code stands for. ".repeat(400),
        "x-jlens-domain": "codes",
        "x-notes": "Each note. ".repeat(400),
        "x-unit": "kg"
    });
    let listed = service(3_000, field, definition).fields();
    let fields: Vec<&ListedField> = (listed.iter())
        .filter(|field| field.path.len() == 5)
        .collect();
    let left_out = fields.iter().filter(|field| !field.omitted.is_empty());
    let left_out = left_out.count();
    assert!((2_000..2_999).contains(&left_out), "{left_out}");
    for (i, field) in fields.into_iter().enumerate() {
        assert_eq!(field.label, Some(format!("Field {i}")));
        assert_eq!(field.enumeration.as_ref().map(Vec::len), Some(2));
        assert_eq!(field.domain.as_deref(), Some("codes"));
        assert_eq!(
            (&field.extensions["x-id"], &field.extensions["x-unit"]),
            (&json!(i), &json!("kg"))
        );
        let told = [
            ("description", field.description.is_some()),
            ("extensions", field.extensions.contains_key("x-notes")),
        ];
        for (member, told) in told {
            assert_eq!(
                field.omitted.contains_key(member),
                !told,
                "{member} of {}",
                field.path
            );
        }
    }
    let length = length(&listed);
    assert!(length < 10 << 20, "{length}");
}

/// What is short is told at any number of places: most definitions of a real schema are.
#[test]
fn what_is_short_is_never_left_out() {
    let definition = json!({"enum": ["open", "closed", "held"], "format": "code", "title": "Code"});
    let service = service(20_000, referring, definition);
    let fields = service.fields();
    assert!(fields.iter().all(|field| field.omitted.is_empty()));
    let answer = uses(&service, "**");
    assert!(
        answer
            .input
            .iter()
            .flatten()
            .all(|(_, one)| one.omitted.is_empty())
    );
}

/// Completion says in full what a definition says once while there is room, and then the beginning of
/// each part: hovering over a field tells all.
#[test]
fn completion_says_again_the_beginning_of_what_is_long() {
    let description = "What a code stands for. ".repeat(400);
    let mut definition = codes("0000");
    definition["description"] = description.clone().into();
    let field = |i: usize| match i % 2 {
        0 => json!({"$ref": "#/$defs/code"}),
        _ => json!({"$ref": "#/$defs/code", "description": "Its own words. ".repeat(20)}),
    };
    let service = service(1_000, field, definition);
    let items = service.complete("", 0).items;
    let docs: Vec<&str> = items
        .iter()
        .filter_map(|item| item.documentation.as_deref())
        .collect();
    let whole = docs
        .iter()
        .filter(|docs| docs.contains("`\"0399\"`"))
        .count();
    assert!((50..200).contains(&whole), "{whole}");
    let length: usize = docs.iter().map(|docs| docs.len()).sum();
    assert!(length < 2 << 20, "{length}");
    let last = &docs[998];
    assert_eq!(
        *last,
        format!("{}…\n\nValues: {}, …", &description[..256], values_in(256))
    );
    assert_eq!(
        docs[999],
        format!(
            "{}\n\nValues: {}, …",
            "Its own words. ".repeat(20),
            values_in(256)
        )
    );
    let hover = service.hover("f0998", 2).unwrap().contents;
    assert!(hover.contains(&description) && hover.contains("`\"0399\"`"));
}

/// The values that documentation lists in about `most` bytes.
fn values_in(most: usize) -> String {
    let mut out = String::from("`\"0000\"`");
    for i in 1.. {
        if out.len() >= most {
            return out;
        }
        out += &format!(", `\"{i:04}\"`");
    }
    out
}
