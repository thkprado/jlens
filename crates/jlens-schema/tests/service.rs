//! Table-driven tests of the language service. `|` marks the cursor in each expression.

use jlens_schema::{CompletionKind, JsonType, LanguageService, Override, Schema};
use serde_json::{Value, json};

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn service() -> LanguageService {
    let doc: Value = serde_json::from_str(&fixture("online-store-order.json")).unwrap();
    let mut schema = Schema::infer(&[doc]);
    let overrides: std::collections::BTreeMap<String, Override> = serde_json::from_value(json!({
        "items[].type": {"description": "Product category", "enum": ["apparel", "electronic", "toy"]},
        "items[].tax": {"title": "Import tax"},
        "number": {"x-jlens-hidden": true}
    }))
    .unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    LanguageService::new(Some(schema)).with_variable("approved", None)
}

/// Splits `"items[|"` into the text and the cursor offset.
fn cursor(marked: &str) -> (String, usize) {
    let at = marked.find('|').expect("cursor marker");
    (marked.replacen('|', "", 1), at)
}

fn labels(svc: &LanguageService, marked: &str, kind: Option<CompletionKind>) -> Vec<String> {
    let (text, offset) = cursor(marked);
    svc.complete(&text, offset)
        .items
        .into_iter()
        .filter(|i| kind.is_none_or(|k| i.kind == k))
        .map(|i| i.label)
        .collect()
}

const ITEM_FIELDS: &[&str] = &["code", "color", "type", "unitPrice", "quantity", "tax"];

#[test]
fn field_completion_follows_the_context() {
    let svc = service();
    let cases: &[(&str, &[&str])] = &[
        // Root fields; `number` is hidden by an override.
        ("|", &["customer", "items"]),
        ("cus|", &["customer"]),
        ("customer.|", &["login", "name"]),
        ("customer.lo|x", &["login"]),
        // Array items are flattened, as during evaluation.
        ("items.|", ITEM_FIELDS),
        ("items[type = 'electronic'].|", ITEM_FIELDS),
        // Inside a predicate the context is one item.
        ("items[|]", ITEM_FIELDS),
        ("items[quantity > 1 and c|]", &["code", "color"]),
        // Inside a block applied to each item.
        ("$sum(items.(unitPrice * q|))", &["quantity"]),
        // Group-by keys and values see the items.
        ("items{ty|: 1}", &["type"]),
        // Order-by terms see the items.
        ("items^(>t|)", &["type", "tax"]),
        // Variables keep the type of what they were bound to.
        ("($i := items[0]; $i.|)", ITEM_FIELDS),
        ("($o := customer; $o.n|)", &["name"]),
        // Focus variables bind the step's items.
        ("items@$it.$it.u|", &["unitPrice"]),
        // Callback parameters of $map / $filter / $sort get the item type.
        ("$map(items, function($i){ $i.c| })", &["code", "color"]),
        ("$filter(items, function($i){ $i.q| > 1 })", &["quantity"]),
        // Functions that return their input keep its type.
        (
            "$sort(items, function($a, $b){ $a.tax > $b.tax })[0].u|",
            &["unitPrice"],
        ),
        (
            "(items ~> $filter(function($i){ $i.tax > 0 })).t|",
            &["type", "tax"],
        ),
        // Parsing recovers from the rest of the expression being incomplete.
        ("items[type = 'x' and |", ITEM_FIELDS),
        ("$count(items[|", ITEM_FIELDS),
        // Quoted names.
        ("items.`ty|", &["type"]),
        // The parent operator: the item the step it refers to is evaluated against.
        ("items.%.|", &["customer", "items"]),
        ("items[%.c|]", &["customer"]),
        ("items.{'n': %.customer.|}", &["login", "name"]),
        ("customer.%.items.%.c|", &["customer"]),
        ("items.code.%.ta|", &["tax"]),
        ("items.code.%.%.c|", &["customer"]),
        ("items@$i.%.c|", &["customer"]),
    ];
    for (marked, expected) in cases {
        let got = labels(&svc, marked, Some(CompletionKind::Field));
        assert_eq!(got, *expected, "{marked}");
    }
}

#[test]
fn variables_functions_and_operators() {
    let svc = service();
    let vars = labels(&svc, "($total := 1; $t|)", Some(CompletionKind::Variable));
    assert_eq!(vars, ["$total"]);
    let fns = labels(&svc, "$su|", Some(CompletionKind::Function));
    assert_eq!(
        fns,
        ["$sum", "$substring", "$substringBefore", "$substringAfter"]
    );
    let external = labels(&svc, "$appr|", None);
    assert_eq!(external, ["$approved"]);
    // After a complete operand and a space, an operator is expected.
    let ops = labels(&svc, "items[type = 'x' a|]", None);
    assert_eq!(ops, ["and"]);
    let ops = labels(&svc, "customer.login |", None);
    assert_eq!(ops, ["and", "or", "in"]);
    // No suggestions inside comments, or strings that are not compared with an enumeration.
    assert!(labels(&svc, "$uppercase('ele|')", None).is_empty());
    assert!(labels(&svc, "items[code = 'ele|']", None).is_empty());
    assert!(labels(&svc, "/* it| */ items", None).is_empty());
}

#[test]
fn value_completion_offers_the_left_hand_sides_enumeration() {
    let svc = service();
    let all: &[&str] = &[r#""apparel""#, r#""electronic""#, r#""toy""#];
    let cases: &[(&str, &[&str])] = &[
        ("items[type = |]", all),
        ("items[type != |]", all),
        ("items[type = e|]", &[r#""electronic""#]),
        ("items[type = E|]", &[r#""electronic""#]),
        ("items[type in |]", all),
        ("items[type in [|]]", all),
        // Values already in the array are left out.
        (
            r#"items[type in ["apparel", |]]"#,
            &[r#""electronic""#, r#""toy""#],
        ),
        // Inside quotes: the quote is kept, and only strings are offered.
        (r#"items[type = "ap|"]"#, &[r#""apparel""#]),
        ("items[type = 'ap|']", &["'apparel'"]),
        (
            r#"items[type in ["toy", "|"]]"#,
            &[r#""apparel""#, r#""electronic""#],
        ),
        (r#"items[type = "|"#, all),
        // Not on the left-hand side, after `<`, nor for a field without an enumeration.
        ("items[| = type]", &[]),
        ("items[type < |]", &[]),
        ("items[code = |]", &[]),
        ("items.type = |", all),
    ];
    for (marked, expected) in cases {
        let got = labels(&svc, marked, Some(CompletionKind::Value));
        assert_eq!(got, *expected, "{marked}");
    }
    // Values come first; fields, variables and functions follow.
    let (text, offset) = cursor("items[type = |]");
    let items = svc.complete(&text, offset).items;
    assert_eq!(items[0].kind, CompletionKind::Value);
    assert!(items.iter().any(|i| i.kind == CompletionKind::Field));

    // Inside quotes the whole literal is replaced; an unclosed one up to the cursor.
    let (text, offset) = cursor(r#"items[type = "ap|p"]"#);
    let completions = svc.complete(&text, offset);
    assert_eq!((completions.range.start, completions.range.end), (13, 18));
    assert_eq!(completions.items[0].insert_text, r#""apparel""#);
    let (text, offset) = cursor(r#"items[type = "ap|"#);
    let completions = svc.complete(&text, offset);
    assert_eq!((completions.range.start, completions.range.end), (13, 16));

    // A `const`, non-string values, and strings that need escaping or keep double quotes.
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "kind": {"const": "order"},
            "level": {"enum": [1, 2.5, true, null]},
            "label": {"enum": ["say \"hi\"", "it's"]}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    assert_eq!(
        labels(&svc, "kind = |", Some(CompletionKind::Value)),
        [r#""order""#]
    );
    assert_eq!(
        labels(&svc, "level = |", Some(CompletionKind::Value)),
        ["1", "2.5", "true", "null"]
    );
    assert!(labels(&svc, "level = '|'", Some(CompletionKind::Value)).is_empty());
    // Numbers are compared by value: `1.0` is `1`.
    assert_eq!(
        labels(&svc, "level in [1.0, |]", Some(CompletionKind::Value)),
        ["2.5", "true", "null"]
    );
    assert_eq!(
        labels(&svc, "label = '|'", Some(CompletionKind::Value)),
        [r#"'say \"hi\"'"#, r#""it's""#]
    );
}

/// A text or a quoted name not closed yet is replaced up to the cursor: the next quote, which opens
/// another, closes it only as the lexer reads the expression until the user writes the end.
#[test]
fn completion_of_a_text_not_closed_keeps_what_follows() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "status": {"enum": ["open", "on hold"]},
            "op": {"enum": ["+=", "="]},
            "items": {"type": "array", "items": {"type": "object", "properties": {
                "kind": {"enum": ["book", "toy"]},
                "odd name": {"type": "number"},
                "first one": {"type": "number"}
            }}}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let cases = [
        // The next quote is on another line.
        (
            "$s := status = \"op|\n$k := items[kind = \"book\"];",
            "$s := status = \"open\"\n$k := items[kind = \"book\"];",
        ),
        (
            "status = 'op|\r\nor items.kind = 'toy'",
            "status = 'open'\r\nor items.kind = 'toy'",
        ),
        (
            "items[`odd|\nand `first one` > 1]",
            "items[`odd name`\nand `first one` > 1]",
        ),
        // It is on the same line, and opens the next text.
        (
            r#"status = "op| and items[kind = "book"]"#,
            r#"status = "open" and items[kind = "book"]"#,
        ),
        (
            r#"status = "op| and items.kind = """#,
            r#"status = "open" and items.kind = """#,
        ),
        (
            r#"status = "op| and items.kind = "-5""#,
            r#"status = "open" and items.kind = "-5""#,
        ),
        (
            r#"status = "op| and items.kind = "book"#,
            r#"status = "open" and items.kind = "book"#,
        ),
        (
            r#"(status = "op|) and items.kind in ["book", "toy"]"#,
            r#"(status = "open") and items.kind in ["book", "toy"]"#,
        ),
        (
            r#"status in ["op|, "on hold"]"#,
            r#"status in ["open", "on hold"]"#,
        ),
        (
            r#"status = "op| and op = '=' and items.kind = "toy""#,
            r#"status = "open" and op = '=' and items.kind = "toy""#,
        ),
        (
            "«{status = \"op|} is what \"it\" is»",
            "«{status = \"open\"} is what \"it\" is»",
        ),
        (
            "items[`odd| > 1 and `first one` > 1]",
            "items[`odd name` > 1 and `first one` > 1]",
        ),
        // The quote closes the text, as the one that an editor writes with the first does, though
        // the rest is not written to its end, or lacks an operator.
        (r#"status = "op|""#, r#"status = "open""#),
        (
            r#"status = "op|" and items[kind = "#,
            r#"status = "open" and items[kind = "#,
        ),
        (
            r#"status = "op|" and items.kind = ""#,
            r#"status = "open" and items.kind = ""#,
        ),
        (
            r#"status = "op|" items.kind = "toy""#,
            r#"status = "open" items.kind = "toy""#,
        ),
        (
            r#"status = "op|xyz" and items.kind = "toy""#,
            r#"status = "open" and items.kind = "toy""#,
        ),
        (
            r#"status = "o|n hold" /* it's */"#,
            r#"status = "open" /* it's */"#,
        ),
        (
            "«{status = \"op|\"} is what it's»",
            "«{status = \"open\"} is what it's»",
        ),
        (
            "items[`odd|` > 1 and `first one` > 1]",
            "items[`odd name` > 1 and `first one` > 1]",
        ),
        // A value that an operator is in.
        (
            r#"op = "|+=" and items.kind = "toy""#,
            r#"op = "+=" and items.kind = "toy""#,
        ),
        (r#"op = "+|=""#, r#"op = "+=""#),
    ];
    for (marked, expected) in cases {
        let (text, offset) = cursor(marked);
        let completions = svc.complete(&text, offset);
        let (range, item) = (completions.range, &completions.items[0]);
        let (before, after) = (&text[..range.start], &text[range.end..]);
        let completed = format!("{before}{}{after}", item.insert_text);
        assert_eq!(completed, expected, "{marked}");
    }
}

#[test]
fn completion_items_carry_types_docs_and_ranges() {
    let svc = service();
    let (text, offset) = cursor("items.ty|pe");
    let completions = svc.complete(&text, offset);
    assert_eq!((completions.range.start, completions.range.end), (6, 10));
    let item = &completions.items[0];
    assert_eq!(item.label, "type");
    assert_eq!(item.detail.as_deref(), Some("string"));
    let docs = item.documentation.as_deref().unwrap();
    assert!(docs.contains("Product category"), "{docs}");
    assert!(docs.contains("`\"electronic\"`"), "{docs}");

    let schema = Schema::infer(&[json!({"first name": 1, "and": 2, "ok": 3})]);
    let svc = LanguageService::new(Some(schema));
    let inserts: Vec<String> = svc
        .complete("", 0)
        .items
        .into_iter()
        .filter(|i| i.kind == CompletionKind::Field)
        .map(|i| i.insert_text)
        .collect();
    assert_eq!(inserts, ["`first name`", "`and`", "ok"]);
}

#[test]
fn diagnostics_report_unknown_fields() {
    let svc = service();
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("items[type = 'electronic'].unitPrice", &[]),
        (
            "items.typ",
            &[(
                "W0201",
                "Field \"typ\" is not in the schema; did you mean `type`?",
            )],
        ),
        (
            "customer.nick",
            &[("W0201", "Field \"nick\" is not in the schema")],
        ),
        // Under the parent operator, the fields of the parent.
        ("items.%.customer.name", &[]),
        ("items[%.customer.name = 'x'].code", &[]),
        ("items.code.%.tax", &[]),
        (
            "items.%.custmer",
            &[(
                "W0201",
                "Field \"custmer\" is not in the schema; did you mean `customer`?",
            )],
        ),
        (
            "items.code.%.nick",
            &[("W0201", "Field \"nick\" is not in the schema")],
        ),
        // The step a parent refers to may be inside a block, which gives what it holds.
        (
            "customer.(login).%.anything",
            &[("W0201", "Field \"anything\" is not in the schema")],
        ),
        ("customer.(login).%.name", &[]),
        // A parent the typing does not know is not checked: one under an unknown value.
        ("$lookup(customer, 'x').a.%.anything", &[]),
        // Unknown contexts are not checked.
        ("$lookup(customer, 'x').anything", &[]),
        ("{'a': 1}.b", &[]),
        // Syntax errors come from the parser.
        (
            "items[",
            &[
                ("S0203", "Expected \"]\" before end of expression"),
                ("S0207", "Unexpected end of expression"),
            ],
        ),
    ];
    for (text, expected) in cases {
        let got: Vec<(String, String)> = svc
            .diagnostics(text)
            .into_iter()
            .map(|d| (d.code, d.message))
            .collect();
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(c, m)| ((*c).into(), (*m).into()))
            .collect();
        assert_eq!(got, expected, "{text}");
    }
    let d = &svc.diagnostics("items.typ")[0];
    assert_eq!((d.span.start, d.span.end), (6, 9));
}

#[test]
fn objects_open_to_other_fields() {
    use jlens_schema::JsonType::Boolean;
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["closed", "sealed", "empty", "meta", "totals", "labels", "tagged", "anything", "regions"],
        "properties": {
            "closed": {"type": "object", "properties": {"a": {"type": "number"}}},
            "sealed": {
                "type": "object",
                "properties": {"a": {"type": "number"}},
                "additionalProperties": false
            },
            "empty": {"type": "object", "additionalProperties": false},
            "meta": {"type": "object"},
            "totals": {
                "type": "object",
                "required": ["count"],
                "properties": {"count": {"type": "integer"}},
                "additionalProperties": {"type": "number", "description": "A total by currency"}
            },
            "labels": {"type": "object", "patternProperties": {"^x-": {"type": "string"}}},
            "tagged": {
                "type": "object",
                "patternProperties": {"^x-": {"type": "string"}, "^n-": {"type": "number"}},
                "additionalProperties": false
            },
            "anything": {
                "type": "object",
                "properties": {"a": {"type": "number"}},
                "additionalProperties": true
            },
            "regions": {
                "type": "object",
                "additionalProperties": {
                    "type": "object",
                    "required": ["qty"],
                    "properties": {"qty": {"type": "number"}}
                }
            },
            "either": {"anyOf": [
                {"type": "object", "properties": {"a": {"type": "number"}}},
                {"type": "object", "additionalProperties": {"type": "string"}}
            ]}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema.clone()));
    for (text, expected) in [
        // `properties` alone list the fields, as `additionalProperties: false` does.
        ("closed.b", vec![("W0201", "b")]),
        ("sealed.b", vec![("W0201", "b")]),
        ("empty.b", vec![("W0201", "b")]),
        // No field listed at all, or other fields declared: any field may be there.
        ("meta.b", vec![]),
        ("meta.b + 1", vec![]),
        ("anything.b.c", vec![]),
        ("labels.color", vec![]),
        ("either.b", vec![]),
        // `additionalProperties` gives the other fields their type, a pattern those it
        // matches.
        ("totals.usd + 1", vec![]),
        ("totals.usd > 'a'", vec![("W0208", "totals.usd > 'a'")]),
        ("labels.`x-color` + 1", vec![("W0209", "labels.`x-color`")]),
        ("tagged.`n-count` + 1", vec![]),
        ("tagged.`x-color` & tagged.`n-count`", vec![]),
        ("tagged.`x-color` + 1", vec![("W0209", "tagged.`x-color`")]),
        ("tagged.color", vec![("W0201", "color")]),
        ("regions.north.qty > 1", vec![]),
        ("regions.north.qtx", vec![("W0201", "qtx")]),
        ("either.b & 'x'", vec![]),
        // The values of `*` are several, and of a type the other fields give.
        ("$sum(totals.*) > 1", vec![]),
        ("totals.* > 1", vec![("W0215", "totals.*")]),
    ] {
        let got = located(&svc, text);
        let got: Vec<(&str, &str)> = got.iter().map(|(c, s)| (c.as_str(), s.as_str())).collect();
        assert_eq!(got, expected, "{text}");
    }
    // A field the schema does not list may be absent.
    let boolean = LanguageService::new(Some(schema)).with_result_type([Boolean]);
    assert_eq!(located(&boolean, "totals.count > 1"), []);
    assert_eq!(
        located(&boolean, "totals.usd > 1"),
        [("W0214".to_owned(), "usd".to_owned())]
    );
    let (text, offset) = cursor("totals.u|sd");
    let hover = svc.hover(&text, offset).unwrap();
    assert_eq!(hover.contents, "`usd`: number\n\nA total by currency");
}

#[test]
fn diagnostics_report_unknown_functions_and_argument_counts() {
    use jlens_schema::FunctionDecl;
    let svc = LanguageService::new(None)
        .with_variable("callback", None)
        .with_function(FunctionDecl::new("shipping", "").signature("<ns?:n>"))
        .with_function(FunctionDecl::new("audit", ""));
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("$sum([1]) & $substring('abc', 1) & $string()", &[]),
        (
            "$summ([1])",
            &[("W0202", "Unknown function $summ; did you mean `$sum`?")],
        ),
        (
            "$frobnicate(1)",
            &[("W0202", "Unknown function $frobnicate")],
        ),
        (
            "$count()",
            &[("W0203", "Function $count takes 1 argument but is given 0")],
        ),
        (
            "$substring('abc', 1, 2, 3)",
            &[(
                "W0203",
                "Function $substring takes 1 to 3 arguments but is given 4",
            )],
        ),
        (
            "$string(1, true, 3)",
            &[(
                "W0203",
                "Function $string takes at most 2 arguments but is given 3",
            )],
        ),
        (
            "$zip()",
            &[(
                "W0203",
                "Function $zip takes at least 1 argument but is given 0",
            )],
        ),
        // The value applied with `~>` is the first argument.
        ("'abc' ~> $substring(1)", &[]),
        (
            "'abc' ~> $uppercase(1)",
            &[(
                "W0203",
                "Function $uppercase takes at most 1 argument but is given 2",
            )],
        ),
        // Partial application counts the placeholders.
        ("$substring(?, 1)('abc')", &[]),
        (
            "$sum(?, ?)",
            &[("W0203", "Function $sum takes 1 argument but is given 2")],
        ),
        // Names bound in the expression, wherever they are bound, and declared names.
        (
            "($f := function($n) { $n < 1 ? 0 : $f($n - 1) }; $f(3))",
            &[],
        ),
        (
            "($g := function() { $h() }; $h := function() { 1 }; $g())",
            &[],
        ),
        ("function($fn) { $fn(1, 2) }", &[]),
        (
            "($count := function($a, $b) { $a + $b }; $count(1, 2))",
            &[],
        ),
        ("a@$x.$x()", &[]),
        ("$callback(1) + $audit(1, 2, 3)", &[]),
        // Declared functions with a signature are checked against it.
        ("$shipping(1)", &[]),
        (
            "$shipping(1, 'eu', 3)",
            &[(
                "W0203",
                "Function $shipping takes 1 to 2 arguments but is given 3",
            )],
        ),
        // `$` and `$$` hold values, not functions, but are not names to suggest for.
        ("$()", &[]),
    ];
    for (text, expected) in cases {
        let got: Vec<(String, String)> = svc
            .diagnostics(text)
            .into_iter()
            .map(|d| (d.code, d.message))
            .collect();
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(c, m)| ((*c).into(), (*m).into()))
            .collect();
        assert_eq!(got, expected, "{text}");
    }
    let d = &svc.diagnostics("1 + $summ(2)")[0];
    assert_eq!((d.span.start, d.span.end), (4, 9));
}

fn assert_diagnostics(svc: &LanguageService, cases: &[(&str, &[(&str, &str)])]) {
    for (text, expected) in cases {
        let got: Vec<(String, String)> = svc
            .diagnostics(text)
            .into_iter()
            .map(|d| (d.code, d.message))
            .collect();
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(c, m)| ((*c).into(), (*m).into()))
            .collect();
        assert_eq!(got, expected, "{text}");
    }
}

#[test]
fn diagnostics_report_values_outside_a_declared_enumeration() {
    let svc = service();
    let outside = |value: &str, hint: &str| {
        format!("The value {value} is not one of the allowed values{hint}")
    };
    let aparel = outside("'aparel'", "; did you mean `'apparel'`?");
    let aparel_dq = outside(r#""aparel""#, r#"; did you mean `"apparel"`?"#);
    let food = outside("'food'", "");
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("items[type = 'apparel']", &[]),
        ("items[type = 'aparel']", &[("W0206", &aparel)]),
        (r#"items[type != "aparel"]"#, &[("W0206", &aparel_dq)]),
        ("items[type in ['toy', 'food']]", &[("W0206", &food)]),
        ("items[type in 'food']", &[("W0206", &food)]),
        ("items[0].type = 'food'", &[("W0206", &food)]),
        // A number outside a string enumeration has no suggestion.
        ("items[type = 1]", &[("W0206", &outside("1", ""))]),
        // An enumeration inferred from samples is a guess: `quantity` was only seen as 1 and 2.
        ("items[quantity = 3]", &[]),
        // Values that are not literals, and literals on the left-hand side, are not checked.
        ("items[type = color]", &[]),
        ("items[type = 'f' & 'ood']", &[]),
        ("items['food' = type]", &[]),
        ("items[type = 'food'[false]]", &[]),
        ("items[type in ['toy', 'food'][0]]", &[]),
        // Nor fields without an enumeration, nor unknown values.
        ("items[code = 'x']", &[]),
        ("$lookup(items, 'type') = 'food'", &[]),
    ];
    assert_diagnostics(&svc, cases);
    let d = &svc.diagnostics("items[type in ['toy', 'food']]")[0];
    assert_eq!((d.span.start, d.span.end), (22, 28));

    // `const`, numbers compared by value, and enumerations of array items.
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "kind": {"const": "order"},
            "level": {"type": "integer", "enum": [1, 2]},
            "tags": {"type": "array", "items": {"enum": ["new", "sale"]}},
            "guess": {"type": "integer", "enum": [1, 2], "x-jlens-enum-inferred": true}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let ordr = outside("'ordr'", "; did you mean `'order'`?");
    // A number has no nearest value.
    let level = outside("3", "");
    let sael = outside(r#""sael""#, r#"; did you mean `"sale"`?"#);
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("kind = 'ordr'", &[("W0206", &ordr)]),
        ("level = 2.0", &[]),
        ("level in [1, 3]", &[("W0206", &level)]),
        // The items' `enum` gives no `type`: its values type them, so `=` on the array warns.
        (
            r#""new" in tags or tags = "sael""#,
            &[
                (
                    "W0215",
                    r#"The left side of = is an array, which never equals one value; to look for the value among its items, write `"sael" in tags`"#,
                ),
                ("W0206", &sael),
            ],
        ),
        ("guess = 3", &[]),
    ];
    assert_diagnostics(&svc, cases);
}

#[test]
fn open_domains_request_their_values_from_the_application() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "customer": {"type": "object", "properties": {
                "country": {"type": "string", "x-jlens-domain": "countries", "enum": ["BR"]}
            }},
            "orders": {"type": "array", "items": {"type": "object", "properties": {
                "sku": {"type": "string", "x-jlens-domain": "products"}
            }}},
            "tags": {"type": "array", "items": {"type": "string", "x-jlens-domain": "tags"}},
            "kind": {"type": "string"}
        }
    }))
    .unwrap();
    let home = schema.shape_at("customer.country").unwrap().clone();
    let svc = LanguageService::new(Some(schema)).with_variable("home", Some(home));
    // (expression, domain, path, prefix, replaced range, quote)
    type Case<'a> = (
        &'a str,
        &'a str,
        Option<&'a str>,
        &'a str,
        (usize, usize),
        char,
    );
    let cases: &[Case] = &[
        (
            "customer.country = |",
            "countries",
            Some("customer.country"),
            "",
            (19, 19),
            '"',
        ),
        (
            "customer.country != Bra|zil",
            "countries",
            Some("customer.country"),
            "Bra",
            (20, 26),
            '"',
        ),
        (
            r#"orders[sku = "ab|"]"#,
            "products",
            Some("orders[].sku"),
            "ab",
            (13, 17),
            '"',
        ),
        (
            "orders[sku in ['x', 'y|",
            "products",
            Some("orders[].sku"),
            "y",
            (20, 22),
            '\'',
        ),
        (
            "orders[sku in [|]]",
            "products",
            Some("orders[].sku"),
            "",
            (15, 15),
            '"',
        ),
        ("tags = |", "tags", Some("tags[]"), "", (7, 7), '"'),
        // A variable's shape is not a field of the schema: no path.
        ("$home = |", "countries", None, "", (8, 8), '"'),
    ];
    for &(marked, domain, path, prefix, (start, end), quote) in cases {
        let (text, offset) = cursor(marked);
        let completions = svc.complete(&text, offset);
        let request = completions
            .value_request
            .unwrap_or_else(|| panic!("no value request for {marked}"));
        assert_eq!(request.domain, domain, "{marked}");
        assert_eq!(request.path.as_deref(), path, "{marked}");
        assert_eq!(request.prefix, prefix, "{marked}");
        assert_eq!(
            (request.range.start, request.range.end),
            (start, end),
            "{marked}"
        );
        assert_eq!(request.range, completions.range, "{marked}");
        assert_eq!(request.quote, quote, "{marked}");
    }
    // The declared values are still offered beside the request.
    assert_eq!(
        labels(&svc, "customer.country = |", Some(CompletionKind::Value)),
        [r#""BR""#]
    );
    // Not where a value is not expected, nor for a field without a domain.
    for marked in [
        "customer.|",
        "customer = |",
        "kind = |",
        "customer.country & |",
        "$|",
        "customer.country = 'BR' and |",
    ] {
        let (text, offset) = cursor(marked);
        assert!(
            svc.complete(&text, offset).value_request.is_none(),
            "{marked}"
        );
    }
    // A value outside an open domain is never warned about, even with an `enum`.
    assert_diagnostics(
        &svc,
        &[("customer.country = 'XX'", &[]), ("'z' in tags", &[])],
    );
    // Hover names the domain.
    let hover = svc.hover("customer.country", 12).unwrap();
    assert!(
        hover.contents.contains("Domain: `countries`"),
        "{}",
        hover.contents
    );

    // An override's `type` is one name or a list, as in JSON Schema, and is written back as the
    // export writes it.
    let one: Override = serde_json::from_value(json!({"type": "integer"})).unwrap();
    let list: Override = serde_json::from_value(json!({"type": ["integer"]})).unwrap();
    assert_eq!(one, list);
    assert_eq!(
        serde_json::to_value(&one).unwrap()["type"],
        json!("integer")
    );
    // A list is kept as a shape keeps its types: each once, in order, an integer within a
    // number; an empty list is refused, as JSON Schema refuses it.
    let union: Override = serde_json::from_value(json!({"type": ["string", "null"]})).unwrap();
    assert_eq!(
        serde_json::to_value(&union).unwrap()["type"],
        json!(["null", "string"])
    );
    for (written, kept) in [
        (json!(["string", "string"]), json!("string")),
        (
            json!(["number", "integer", "null"]),
            json!(["null", "number"]),
        ),
    ] {
        let o: Override = serde_json::from_value(json!({"type": written})).unwrap();
        assert_eq!(serde_json::to_value(&o).unwrap()["type"], kept);
    }
    assert!(serde_json::from_value::<Override>(json!({"type": []})).is_err());
    assert!(serde_json::from_value::<Override>(json!({"type": "int"})).is_err());
    assert!(serde_json::from_value::<Override>(json!({"type": 1})).is_err());
    // One built in Rust is applied the same way.
    let mut schema = Schema::infer(&[json!({"a": "x"})]);
    let built = Override {
        types: Some(vec![JsonType::String, JsonType::Null, JsonType::String]),
        ..Override::default()
    };
    let overrides = std::collections::BTreeMap::from([("a".to_owned(), built)]);
    assert!(schema.apply_overrides(&overrides).is_empty());
    let a = schema.shape_at("a").unwrap();
    assert_eq!(a.types, [JsonType::Null, JsonType::String]);
    assert_eq!(a.type_summary(), "string | null");

    // An override declares a domain on an inferred schema, and literals keep the request's quote.
    let mut schema = Schema::infer(&[json!({"status": "open"}), json!({"status": "closed"})]);
    let overrides: std::collections::BTreeMap<String, Override> =
        serde_json::from_value(json!({"status": {"x-jlens-domain": "statuses"}})).unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    let svc = LanguageService::new(Some(schema));
    let request = svc.complete("status = 'op", 12).value_request.unwrap();
    assert_eq!(
        (request.domain.as_str(), request.path.as_deref()),
        ("statuses", Some("status"))
    );
    assert_eq!(request.literal(&json!("open")), "'open'");
    assert_eq!(request.literal(&json!("it's")), r#""it's""#);
    assert_eq!(request.literal(&json!(2)), "2");
    let json = serde_json::to_value(svc.complete("status = ", 9)).unwrap();
    assert_eq!(
        json["valueRequest"],
        json!({
            "domain": "statuses", "path": "status", "prefix": "", "range": {"start": 9, "end": 9},
            "quote": "\"", "conditions": [], "inArray": false, "listed": []
        })
    );
}

#[test]
fn value_requests_carry_the_conditions_beside_them() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "country": {"type": "string", "x-jlens-domain": "countries"},
            "state": {"type": "string", "x-jlens-domain": "states"},
            "year": {"type": "integer"},
            "items": {"type": "array", "items": {"type": "object", "properties": {
                "code": {"type": "integer"},
                "categories": {"type": "array", "items": {"type": "object", "properties": {
                    "group": {"type": "string", "x-jlens-domain": "groups"},
                    "subgroup": {"type": "string", "x-jlens-domain": "subgroups"}
                }}}
            }}}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let group = "items[].categories[].group";
    // (expression, the conditions as (path, values), whether the value is in an array)
    let cases: &[(&str, Value, bool)] = &[
        // Unfinished, as while typing.
        (
            "items[categories[group = 'Electronics' and subgroup = '|",
            json!([[group, ["Electronics"]]]),
            false,
        ),
        (
            "items[categories[group in ['A', 'B'] and subgroup in ['x', |]]]",
            json!([[group, ["A", "B"]]]),
            true,
        ),
        (
            "items[categories[subgroup = | and group = 'A']]",
            json!([[group, ["A"]]]),
            false,
        ),
        // Through `or` and parentheses: `group = 'A'` holds whichever side does.
        (
            "items[categories[group = 'A' and (subgroup = | or subgroup = 'y')]]",
            json!([[group, ["A"]]]),
            false,
        ),
        // The other conditions of the same predicate, not those of an outer one.
        (
            "items[code = 1].categories[group = 'A' and subgroup = |]",
            json!([[group, ["A"]]]),
            false,
        ),
        (
            "country = 'BR' and state = |",
            json!([["country", ["BR"]]]),
            false,
        ),
        // Numbers keep the value written: an integer stays one.
        (
            "year in [2025, 2026.5] and country = 'BR' and state = |",
            json!([["year", [2025, 2026.5]], ["country", ["BR"]]]),
            false,
        ),
        ("state = |", json!([]), false),
        // Not a condition: one side of `or`, `!=`, a value that is not a literal, a negation, a
        // comparison in another predicate, or something that is not a field.
        (
            "items[categories[(group = 'A' or group = 'B') and subgroup = |]]",
            json!([]),
            false,
        ),
        (
            "items[categories[group != 'A' and subgroup = |]]",
            json!([]),
            false,
        ),
        (
            "items[categories[group = $g and subgroup = |]]",
            json!([]),
            false,
        ),
        (
            "items[categories[$not(group = 'A') and subgroup = |]]",
            json!([]),
            false,
        ),
        (
            "items[categories[group = 'A']] and items[categories[subgroup = |]]",
            json!([]),
            false,
        ),
        ("$x = 'A' and 'B' = country and state = |", json!([]), false),
    ];
    for (marked, conditions, in_array) in cases {
        let (text, offset) = cursor(marked);
        let request = svc
            .complete(&text, offset)
            .value_request
            .unwrap_or_else(|| panic!("no value request for {marked}"));
        let found: Vec<Value> = request
            .conditions
            .iter()
            .map(|c| json!([c.path, c.values]))
            .collect();
        assert_eq!(Value::from(found), *conditions, "{marked}");
        assert_eq!(request.in_array, *in_array, "{marked}");
    }
    let json = serde_json::to_value(svc.complete("country = 'BR' and state = ", 27)).unwrap();
    assert_eq!(
        json["valueRequest"]["conditions"],
        json!([{"path": "country", "values": ["BR"]}])
    );

    // The literals already in the array of `in`, wherever the cursor is in it; none elsewhere.
    for (marked, listed) in [
        ("state in ['SP', 'RJ', |]", json!(["SP", "RJ"])),
        ("state in ['SP', '|', 'RJ']", json!(["SP", "RJ"])),
        ("state in [|", json!([])),
        ("year = 1 and state in ['SP', $x, 2, |]", json!(["SP", 2])),
        ("state = |", json!([])),
    ] {
        let (text, offset) = cursor(marked);
        let request = svc.complete(&text, offset).value_request.unwrap();
        assert_eq!(Value::from(request.listed), listed, "{marked}");
    }
}

#[test]
fn diagnostics_report_undeclared_variables_when_variables_are_declared() {
    use jlens_schema::FunctionDecl;
    let svc = LanguageService::new(None)
        .with_variable("limit", None)
        .with_variable("region", None)
        .with_function(FunctionDecl::new("rate", ""));
    assert_diagnostics(
        &svc,
        &[
            ("$limit + $count($region)", &[]),
            (
                "$limt",
                &[(
                    "W0204",
                    "Variable $limt is not declared; did you mean `$limit`?",
                )],
            ),
            ("$other", &[("W0204", "Variable $other is not declared")]),
            // Names bound anywhere in the expression, the context, the input and functions.
            ("($f := function($n) { $n + $m }; $m := 1; $f(2))", &[]),
            ("items@$i#$p.($i + $p)", &[]),
            ("$ + $$.a", &[]),
            ("$map([1], $string) ~> $rate", &[]),
            // A call of an unknown name gets `W0202` alone.
            ("$other()", &[("W0202", "Unknown function $other")]),
        ],
    );
    let d = &svc.diagnostics("1 + $other")[0];
    assert_eq!((d.span.start, d.span.end), (4, 10));

    // Without declarations, variables are not checked: the bindings are not known.
    let undeclared = LanguageService::new(None);
    assert!(undeclared.diagnostics("$other").is_empty());
}

#[test]
fn diagnostics_report_argument_types_the_signature_rejects() {
    use jlens_schema::FunctionDecl;
    let schema = Schema::infer(&[
        json!({
            "name": "Ann",
            "age": 30,
            "tags": ["a", "b"],
            "scores": [1, 2],
            "items": [{"price": 1.5, "label": "x"}],
            "mixed": "1",
        }),
        json!({"mixed": 2}),
    ]);
    let svc = LanguageService::new(Some(schema))
        .with_variable("limit", Some(Schema::infer(&[json!(5)]).root))
        .with_variable("anything", None)
        .with_function(FunctionDecl::new("rate", "").signature("<sn?:n>"));
    let message = |index: usize, function: &str, ty: &str, signature: &str| {
        format!(
            "Argument {index} of ${function} is {ty}, which does not match the signature \
             {signature}"
        )
    };
    let cases: Vec<(&str, Vec<(&str, String)>)> = vec![
        // Known types that match, and types that are not known.
        (
            "$uppercase(name) & $sum(scores) & $sum(items.price) & $string(age)",
            vec![],
        ),
        ("$join(tags, ', ') & $count(tags) & $length(mixed)", vec![]),
        (
            "$uppercase($anything) & $sum({'a': 1}.a) & $abs(1 + 2)",
            vec![],
        ),
        (
            "$substring(name, 1) & $substring(1) & 'abc' ~> $substring(1)",
            vec![],
        ),
        (
            "$map(scores, function($v) { $v * 2 }) & $map(scores, $string)",
            vec![],
        ),
        // The context value fills in a missing first argument.
        ("items.label.$uppercase()", vec![]),
        (
            "$uppercase(age)",
            vec![("W0205", message(1, "uppercase", "a number", "<s-:s>"))],
        ),
        (
            "$sum(tags)",
            vec![(
                "W0205",
                message(1, "sum", "an array of strings", "<a<n>:n>"),
            )],
        ),
        (
            "$sum(items.label)",
            vec![(
                "W0205",
                message(1, "sum", "a string or an array of strings", "<a<n>:n>"),
            )],
        ),
        (
            "$substring(name, 'x')",
            vec![("W0205", message(2, "substring", "a string", "<s-nn?:s>"))],
        ),
        (
            "$length($limit)",
            vec![("W0205", message(1, "length", "a number", "<s-:n>"))],
        ),
        (
            "$map(scores, 5)",
            vec![("W0205", message(2, "map", "a number", "<af>"))],
        ),
        (
            "$not(true) and $uppercase(1 = 1)",
            vec![("W0205", message(1, "uppercase", "a boolean", "<s-:s>"))],
        ),
        (
            "age ~> $join()",
            vec![("W0205", message(1, "join", "a number", "<a<s>s?:s>"))],
        ),
        // Declared functions are checked against their signature.
        ("$rate(name, age)", vec![]),
        (
            "$rate(age)",
            vec![("W0205", message(1, "rate", "a number", "<sn?:n>"))],
        ),
        // Partial applications and functions bound in the expression are not checked.
        ("$uppercase(?)(1)", vec![]),
        ("($length := function($x) { $x }; $length(1))", vec![]),
    ];
    for (text, expected) in &cases {
        let got: Vec<(String, String)> = svc
            .diagnostics(text)
            .into_iter()
            .map(|d| (d.code, d.message))
            .collect();
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(c, m)| ((*c).into(), m.clone()))
            .collect();
        assert_eq!(got, expected, "{text}");
    }
    // The warning points at the argument.
    let d = &svc.diagnostics("$uppercase(age)")[0];
    assert_eq!((d.span.start, d.span.end), (11, 14));

    // The signature is matched as the core matches it, in polynomial time (0.38 #4): twenty
    // `n+` against forty arguments backtracked for hours.
    let signature = format!("<{}:n>", "n+".repeat(20));
    let svc = LanguageService::new(None)
        .with_function(FunctionDecl::new("many", "").signature(&signature));
    let numbers = (1..=40)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let got: Vec<(String, String)> = svc
        .diagnostics(&format!("$many({numbers}, 'x')"))
        .into_iter()
        .map(|d| (d.code, d.message))
        .collect();
    assert_eq!(
        got,
        [("W0205".into(), message(41, "many", "a string", &signature))]
    );
}

#[test]
fn diagnostics_report_operands_the_operator_cannot_take() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["total"],
        "properties": {
            "total": {"type": "string"},
            "amount": {"type": "number"},
            "count": {"type": "integer"},
            "active": {"type": "string"},
            "flag": {"type": "boolean"},
            "note": {"type": ["string", "null"]},
            "code": {"type": ["string", "number"]},
            "kind": {"enum": ["a", "b"]},
            "tags": {"type": "array", "items": {"type": "string"}},
            "scores": {"type": "array", "items": {"type": "number"}},
            "grid": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}},
            "customer": {"type": "object", "properties": {"name": {"type": "string"}}},
            "free": {}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema))
        .with_variable("limit", Some(Schema::infer(&[json!(5)]).root));
    let side = |code: &str, side: &str, op: &str, ty: &str| {
        let tail = if code == "W0207" {
            "which has no order"
        } else {
            "not a number"
        };
        (
            code.to_owned(),
            format!("The {side} side of {op} is {ty}, {tail}"),
        )
    };
    let sides = |op: &str, lhs: &str, rhs: &str| {
        (
            "W0208".to_owned(),
            format!("The sides of {op} are {lhs} and {rhs}, which cannot be compared"),
        )
    };
    let never = |value: &str, ty: &str| {
        (
            "W0210".to_owned(),
            format!("The value {value} never equals {ty}"),
        )
    };
    let cases: Vec<(&str, Vec<(String, String)>)> = vec![
        // Types the operator takes, and types that are not known.
        (
            "amount > 1000 and count <= $limit and total < 'm' and code > 1 and code < 'x'",
            vec![],
        ),
        ("amount + count * 2 - $limit / 4 % 3 + $sum(scores)", vec![]),
        (
            "free > 1 and free + 1 = 2 and missing > 1 and $lookup($, 'x') + 1",
            vec![(
                "W0201".to_owned(),
                "Field \"missing\" is not in the schema".to_owned(),
            )],
        ),
        // An array stands for its items, which `W0215` warns about on its own; arrays of
        // arrays are left.
        (
            "scores > 1 and scores + 1 = 2 and grid > 1 and grid + 1 = 2",
            vec![],
        ),
        // Order comparisons (`T2010`, `T2009` when evaluated).
        ("total > 1000", vec![sides(">", "a string", "a number")]),
        ("1000 <= total", vec![sides("<=", "a number", "a string")]),
        (
            "amount >= 'x' & ''",
            vec![sides(">=", "a number", "a string")],
        ),
        ("flag < 1", vec![side("W0207", "left", "<", "a boolean")]),
        (
            "1 < customer",
            vec![side("W0207", "right", "<", "an object")],
        ),
        (
            "tags > 1",
            vec![sides(">", "an array of strings", "a number")],
        ),
        (
            "(amount > 1) > (flag = true)",
            vec![
                side("W0207", "left", ">", "a boolean"),
                side("W0207", "right", ">", "a boolean"),
            ],
        ),
        ("note > 'a'", vec![]),
        ("note > 1", vec![sides(">", "null or a string", "a number")]),
        // Arithmetic (`T2001`, `T2002`).
        ("total + 1", vec![side("W0209", "left", "+", "a string")]),
        (
            "1 - (amount & '')",
            vec![side("W0209", "right", "-", "a string")],
        ),
        (
            "flag * customer",
            vec![
                side("W0209", "left", "*", "a boolean"),
                side("W0209", "right", "*", "an object"),
            ],
        ),
        (
            "tags / 2",
            vec![side("W0209", "left", "/", "an array of strings")],
        ),
        (
            "note % 2",
            vec![side("W0209", "left", "%", "null or a string")],
        ),
        ("code + 1", vec![]),
        // Negation (`D1002`).
        ("-amount + -scores + -code + -free + -$limit", vec![]),
        (
            "-total",
            vec![(
                "W0211".to_owned(),
                "The operand of - is a string, not a number".to_owned(),
            )],
        ),
        (
            "-(flag) + -tags",
            vec![
                (
                    "W0211".to_owned(),
                    "The operand of - is a boolean, not a number".to_owned(),
                ),
                (
                    "W0211".to_owned(),
                    "The operand of - is an array of strings, not a number".to_owned(),
                ),
            ],
        ),
        // A field compared with a literal of another type is always false.
        ("active = true", vec![never("true", "a string")]),
        ("amount != '1'", vec![never("'1'", "a number")]),
        (
            "count in [1, '2', null]",
            vec![never("'2'", "a number"), never("null", "a number")],
        ),
        (
            "note = null and note = 'x' and code = 1 and code = 'x'",
            vec![],
        ),
        ("tags = 'a' and 'a' in tags and scores = 1", vec![]),
        ("tags = 1", vec![never("1", "an array of strings")]),
        // A declared enumeration has its own warning, `W0206`; two literals are left alone, as
        // are values that are not literals.
        (
            "kind = 1",
            vec![(
                "W0206".to_owned(),
                "The value 1 is not one of the allowed values".to_owned(),
            )],
        ),
        ("'3' = 3 and 'a' in [1, 2]", vec![]),
        (
            "active = flag and amount = 1 + 1 and active = 'a'[false]",
            vec![],
        ),
    ];
    for (text, expected) in &cases {
        let got: Vec<(String, String)> = svc
            .diagnostics(text)
            .into_iter()
            .filter(|d| d.code != "W0215")
            .map(|d| (d.code, d.message))
            .collect();
        assert_eq!(&got, expected, "{text}");
    }
    // An operand's warning points at the operand, `W0208` at the comparison, `W0210` at the
    // literal.
    let span = |text: &str| {
        let d = &svc.diagnostics(text)[0];
        (d.span.start, d.span.end)
    };
    assert_eq!(span("1 + total"), (4, 9));
    assert_eq!(span("1 + -total"), (5, 10));
    assert_eq!(span("total > 1000"), (0, 12));
    assert_eq!(span("active = true"), (9, 13));
}

#[test]
fn diagnostics_report_operands_that_may_be_several_values() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["items", "order", "meta", "tags"],
        "properties": {
            "items": {"type": "array", "items": {
                "type": "object",
                "required": ["qty", "price"],
                "properties": {
                    "qty": {"type": "number"},
                    "price": {"type": "number"},
                    "type": {"type": "string"}
                }
            }},
            "order": {"type": "object", "required": ["qty"], "properties": {"qty": {"type": "number"}}},
            "meta": {"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}},
            "tags": {"type": "array", "items": {"type": "string"}},
            "free": {}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let several = |side: &str, op: &str, cause: &str, hint: &str| {
        format!("The {side} of {op} may be several values, because of {cause}; {hint}")
    };
    let array = |side: &str, op: &str, reason: &str, hint: &str| {
        format!("The {side} of {op} is an array, {reason}; {hint}")
    };
    let compare = |value: &str| {
        format!("compare one of them, such as `$max({value})`, or test each one in a filter")
    };
    let compute = |value: &str| {
        format!("compute one of them, such as `$sum({value})`, or each one inside a step")
    };
    let look = |found: &str| format!("to look for the value among them, write `{found}`");
    let cases: Vec<(&str, Vec<String>)> = vec![
        // A step over an array gives a sequence: an error for two items (`T2010`, `T2001`,
        // `D1002`), and never equal to one value.
        (
            "items.qty > 1",
            vec![several("left side", ">", "items", &compare("items.qty"))],
        ),
        (
            "1 + items.qty",
            vec![several("right side", "+", "items", &compute("items.qty"))],
        ),
        (
            "-items.qty",
            vec![several("operand", "-", "items", &compute("items.qty"))],
        ),
        (
            "items.qty = 2",
            vec![several("left side", "=", "items", &look("2 in items.qty"))],
        ),
        // `!=` is false where a side is undefined: the rewrite keeps it with `$exists`.
        (
            "2 != items.qty",
            vec![several(
                "right side",
                "!=",
                "items",
                "to check that the value is not among them, write `$exists(items.qty) and $not(2 in items.qty)`",
            )],
        ),
        (
            "items.qty != order.qty",
            vec![several(
                "left side",
                "!=",
                "items",
                "to check that the value is not among them, write `$exists(items.qty) and $not(order.qty in items.qty)`",
            )],
        ),
        (
            "items.qty != meta.a",
            vec![several(
                "left side",
                "!=",
                "items",
                "to check that the value is not among them, write `$exists(items.qty) and $exists(meta.a) and $not(meta.a in items.qty)`",
            )],
        ),
        // A side longer than 40 characters is elided.
        (
            "items[type = 'a' and price > 100 and qty > 1].qty = 1",
            vec![several(
                "left side",
                "=",
                "items[type = 'a' and price > 100 and qty > 1]",
                &look("1 in …"),
            )],
        ),
        (
            "items.qty in [1, 2]",
            vec![several(
                "left side",
                "in",
                "items",
                "test each one in a filter",
            )],
        ),
        // A filter that may keep several items, the fields of an object, descendants and keys.
        (
            "items[type = 'a'].price > 1",
            vec![several(
                "left side",
                ">",
                "items[type = 'a']",
                &compare("items[type = 'a'].price"),
            )],
        ),
        (
            "meta.* = 1",
            vec![several("left side", "=", "*", &look("1 in meta.*"))],
        ),
        (
            "**.qty = 1",
            vec![several("left side", "=", "**", &look("1 in **.qty"))],
        ),
        (
            "$keys(meta) = 'a'",
            vec![several(
                "left side",
                "=",
                "$keys(meta)",
                &look("'a' in $keys(meta)"),
            )],
        ),
        // An array is an array even of one item: `["a"] > "a"` fails, `["a"] = "a"` is false,
        // whatever the document; the text says so.
        (
            "tags > 'a'",
            vec![array(
                "left side",
                ">",
                "which has no order",
                "compare one of them, such as `$sort(tags)[-1]`, or test each one in a filter",
            )],
        ),
        (
            "tags = 'a'",
            vec![array(
                "left side",
                "=",
                "which never equals one value",
                "to look for the value among its items, write `'a' in tags`",
            )],
        ),
        // `tags` is required, so the rewrite has no `$exists`: `[] != 'a'` is true, as
        // `$not('a' in [])` is.
        (
            "'a' != tags",
            vec![array(
                "right side",
                "!=",
                "which never equals one value",
                "to check that the value is not among its items, write `$not('a' in tags)`",
            )],
        ),
        (
            "tags in ['a']",
            vec![array(
                "left side",
                "in",
                "which is looked for whole among the items on the right",
                "test each one in a filter",
            )],
        ),
        (
            "[1, 2] + 1",
            vec![array(
                "left side",
                "+",
                "not a number",
                "compute one of them, such as `$sum([1, 2])`, or each one inside a step",
            )],
        ),
        // One value: a number filter, a filter of one object, an aggregate, a step's body, a
        // predicate, `in` with the sequence on the right.
        ("items[0].qty > 1 and items[-1].qty + 1 = 2", vec![]),
        (
            "items[qty > 1][0].price > 1 and items[0][qty > 1].price > 1",
            vec![],
        ),
        ("order[qty > 1].qty + 1 = 2", vec![]),
        ("$sum(items.qty) > 1 and $count(items[qty > 1]) > 0", vec![]),
        ("items.(qty * price) and items[qty > 1]", vec![]),
        ("2 in items.qty and 'a' in tags", vec![]),
        // Two sides that may be arrays, or a side whose type is not known, are compared whole.
        (
            "items.qty = items.price and tags = ['a'] and items.qty = free",
            vec![],
        ),
    ];
    for (text, expected) in &cases {
        let got: Vec<String> = svc
            .diagnostics(text)
            .into_iter()
            .map(|d| {
                assert_eq!(d.code, "W0215", "{text}");
                d.message
            })
            .collect();
        assert_eq!(&got, expected, "{text}");
    }
    // The warning points at the operand; nothing is known without a schema.
    let d = &svc.diagnostics("1 < items[0].qty + items.qty")[0];
    assert_eq!((d.span.start, d.span.end), (19, 28));
    assert!(
        LanguageService::new(None)
            .diagnostics("items.qty > 1 and items.qty = 2")
            .is_empty()
    );
    // A schema inferred from a sample with one item still has an array: a second item fails.
    let inferred = Schema::infer(&[json!({"Order": [{"Product": [{"Price": 1}]}]})]);
    let codes: Vec<String> = LanguageService::new(Some(inferred))
        .diagnostics("Order.Product.Price > 0")
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(codes, ["W0215"]);
}

/// Every operand built from these parts, under each operator: `W0215` is reported exactly where
/// the operand is an array on one of the documents that follow the schema.
#[test]
fn several_values_are_warned_about_exactly_where_an_operand_is_an_array() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["items", "order", "meta", "tags"],
        "properties": {
            "items": {"type": "array", "minItems": 1, "items": {
                "type": "object",
                "required": ["qty", "price", "type"],
                "properties": {
                    "qty": {"type": "number"},
                    "price": {"type": "number"},
                    "type": {"type": "string"}
                }
            }},
            "order": {"type": "object", "required": ["qty"], "properties": {"qty": {"type": "number"}}},
            "meta": {"type": "object", "required": ["a"], "properties": {"a": {"type": "number"}, "b": {"type": "number"}}},
            "tags": {"type": "array", "minItems": 1, "items": {"type": "string"}}
        }
    }))
    .unwrap();
    // One item of each, and two: every filter below keeps both.
    let documents = [
        json!({"items": [{"qty": 2, "price": 3, "type": "a"}], "order": {"qty": 2},
               "meta": {"a": 1}, "tags": ["a"]}),
        json!({"items": [{"qty": 2, "price": 3, "type": "a"}, {"qty": 5, "price": 1, "type": "a"}],
               "order": {"qty": 2}, "meta": {"a": 1, "b": 2}, "tags": ["a", "b"]}),
    ];
    let svc = LanguageService::new(Some(schema));
    let bases = [
        "items",
        "items[0]",
        "items[-1]",
        "items[qty > 1]",
        "items[type = 'a']",
        "items[qty > 1][0]",
        "order",
        "order[qty > 1]",
        "meta",
        "tags",
        "tags[0]",
        "**",
        "$keys(meta)",
        "$keys(meta)[0]",
        "(items)",
        "$",
    ];
    let tails = ["", ".qty", ".price", ".*", ".type", ".qty[0]"];
    let options = jlens_core::Options::default();
    let bindings = jlens_core::Bindings::new();
    let mut warned = 0;
    for base in bases {
        for tail in tails {
            let operand = format!("{base}{tail}");
            let expr = jlens_core::Expression::compile(&operand).unwrap();
            let array = documents.iter().any(|d| {
                matches!(
                    expr.evaluate_with(Some(d), &bindings, &options),
                    Ok(Some(Value::Array(_)))
                )
            });
            for text in [
                format!("{operand} > 1"),
                format!("1 + {operand}"),
                format!("-{operand}"),
                format!("{operand} = 1"),
                format!("{operand} in [1]"),
            ] {
                let found = svc.diagnostics(&text).iter().any(|d| d.code == "W0215");
                assert_eq!(found, array, "{text}");
                warned += usize::from(found);
            }
        }
    }
    assert!(warned > 100, "{warned}");
}

/// The rewrite that `W0215` gives for `=` and `!=` gives what the comparison gives on every
/// document where the operand is one value or undefined, so that it only changes the answer
/// where the operand is several values, which the comparison got wrong.
#[test]
fn several_values_rewrites_keep_the_answer_for_one_value() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "items": {"type": "array", "items": {
                "type": "object",
                "properties": {"qty": {"type": "number"}}
            }},
            "order": {"type": "object", "properties": {"qty": {"type": "number"}}},
            "tags": {"type": "array", "items": {"type": "number"}},
            "n": {"type": "number"}
        }
    }))
    .unwrap();
    let mut documents = Vec::new();
    for items in [
        None,
        Some(json!([])),
        Some(json!([{}])),
        Some(json!([{"qty": 1}])),
    ]
    .into_iter()
    .chain([Some(json!([{"qty": 2}, {"qty": 1}]))])
    {
        for tags in [None, Some(json!([])), Some(json!([1])), Some(json!([2, 1]))] {
            for n in [None, Some(json!(1)), Some(json!(2))] {
                let mut doc = serde_json::Map::new();
                let fields = [("items", &items), ("tags", &tags), ("n", &n)];
                for (name, value) in fields {
                    if let Some(value) = value {
                        doc.insert(name.to_owned(), value.clone());
                    }
                }
                doc.insert("order".to_owned(), json!({"qty": n.clone()}));
                documents.push(Value::Object(doc));
            }
        }
    }
    let svc = LanguageService::new(Some(schema));
    let options = jlens_core::Options::default();
    let bindings = jlens_core::Bindings::new();
    let eval = |text: &str, doc: &Value| {
        let expr = jlens_core::Expression::compile(text).unwrap();
        expr.evaluate_with(Some(doc), &bindings, &options).ok()
    };
    let mut compared = 0;
    for several in ["items.qty", "tags", "items[qty > 0].qty"] {
        for one in ["1", "n", "order.qty"] {
            for text in [
                format!("{several} = {one}"),
                format!("{one} = {several}"),
                format!("{several} != {one}"),
                format!("{one} != {several}"),
            ] {
                let diagnostics = svc.diagnostics(&text);
                assert_eq!(diagnostics.len(), 1, "{text}");
                let message = &diagnostics[0].message;
                let rewrite = message.rsplit('`').nth(1).unwrap();
                for doc in &documents {
                    if let Some(Some(Value::Array(_))) = eval(several, doc) {
                        continue;
                    }
                    assert_eq!(eval(&text, doc), eval(rewrite, doc), "{text}, {doc}");
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 1000, "{compared}");
}

#[test]
fn hover_and_signature_help() {
    let svc = service();
    let (text, offset) = cursor("items.t|ax");
    let hover = svc.hover(&text, offset).unwrap();
    assert!(
        hover.contents.starts_with("`tax`: number"),
        "{}",
        hover.contents
    );
    assert!(hover.contents.contains("Import tax"));

    let (text, offset) = cursor("$su|m(items.tax)");
    let hover = svc.hover(&text, offset).unwrap();
    assert!(hover.contents.contains("Sum of an array of numbers"));

    let (text, offset) = cursor("$substring(customer.name, |");
    let help = svc.signature_help(&text, offset).unwrap();
    assert_eq!(help.name, "$substring");
    assert_eq!(help.params, ["$str", "$start", "$length"]);
    assert_eq!(help.active_param, 1);
    let (text, offset) = cursor("$join(items[type = 'a'].code, |)");
    assert_eq!(svc.signature_help(&text, offset).unwrap().active_param, 1);
    assert!(svc.signature_help("items[0]", 7).is_none());
}

#[test]
fn template_strings_hold_text_and_code() {
    let svc = service();
    // A template's expressions are code: their fields complete, hover and are checked.
    let fields = |marked| labels(&svc, marked, Some(CompletionKind::Field));
    assert!(fields("«{items.ty|}»").contains(&"type".to_owned()));
    assert!(fields(r"<<a \{ '{items[0].t|}' >>").contains(&"tax".to_owned()));
    assert!(fields("«{ {'k': items.ty|} }»").contains(&"type".to_owned()));
    let (text, offset) = cursor("«x {items.t|ax}»");
    let hover = svc.hover(&text, offset).unwrap();
    assert!(
        hover.contents.starts_with("`tax`: number"),
        "{}",
        hover.contents
    );
    let codes: Vec<String> = svc
        .diagnostics("«{items.typ}»")
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(codes, ["W0201"]);
    // Their text is not, quotes and all.
    assert!(labels(&svc, "«it's {customer.name} ty|»", None).is_empty());
    assert!(labels(&svc, "<<a>><<<b |>>", None).is_empty());
    // A template's braces count as an object's for the call around the cursor.
    let (text, offset) = cursor("$substring(«{$uppercase(customer.name)}», |");
    let help = svc.signature_help(&text, offset).unwrap();
    assert_eq!((help.name.as_str(), help.active_param), ("$substring", 1));
    let (text, offset) = cursor("$join(«{ $string(1) }», «{ $f(2, 3) }», |)");
    assert_eq!(svc.signature_help(&text, offset).unwrap().active_param, 2);
    let (text, offset) = cursor("«{$substring(customer.name, |)}»");
    assert_eq!(svc.signature_help(&text, offset).unwrap().active_param, 1);
}

#[test]
fn works_without_a_schema() {
    let svc = LanguageService::new(None);
    assert!(svc.diagnostics("a.b.c").is_empty());
    let fns = labels(&svc, "$upp|", None);
    assert_eq!(fns, ["$uppercase"]);
}

#[test]
fn declared_host_functions_are_completed_and_documented() {
    use jlens_schema::FunctionDecl;
    let svc = service()
        .with_function(
            FunctionDecl::new("shipping", "Shipping cost of a weight to a region")
                .signature("<ns?:n>")
                .params(["weight", "region"]),
        )
        .with_function(FunctionDecl::new("sort", "The host's own sort"));

    // Declared functions come first and replace built-ins of the same name.
    let fns = labels(&svc, "$s|", Some(CompletionKind::Function));
    assert_eq!(fns[..2], ["$shipping", "$sort"]);
    assert_eq!(fns.iter().filter(|f| *f == "$sort").count(), 1);
    let (text, offset) = cursor("$shi|");
    let item = &svc.complete(&text, offset).items[0];
    assert_eq!(item.detail.as_deref(), Some("<ns?:n>"));
    assert_eq!(
        item.documentation.as_deref(),
        Some("Shipping cost of a weight to a region")
    );
    // Without a signature, there is no detail.
    let (text, offset) = cursor("$sor|");
    assert_eq!(svc.complete(&text, offset).items[0].detail, None);

    let (text, offset) = cursor("$ship|ping(3)");
    let hover = svc.hover(&text, offset).unwrap();
    assert_eq!(
        hover.contents,
        "`$shipping<ns?:n>`\n\nShipping cost of a weight to a region"
    );
    let (text, offset) = cursor("$shipping(3, |)");
    let help = svc.signature_help(&text, offset).unwrap();
    assert_eq!(help.params, ["$weight", "$region"]);
    assert_eq!(help.active_param, 1);
    assert_eq!(help.summary, "Shipping cost of a weight to a region");

    // The result of a host function is not typed as the built-in's.
    assert_eq!(service().diagnostics("$sort(items)[0].nick").len(), 1);
    assert!(svc.diagnostics("$sort(items)[0].nick").is_empty());
}

#[test]
fn function_declarations_deserialize_from_json() {
    use jlens_schema::FunctionDecl;
    let decl: FunctionDecl =
        serde_json::from_value(json!({"name": "tax", "signature": "<n:n>"})).unwrap();
    assert_eq!(decl, FunctionDecl::new("tax", "").signature("<n:n>"));
    // An object with a name alone: an array was taken for the fields in their order, and
    // `{}` declared a function `$` (0.40 #62).
    for refused in [
        json!({"name": "x", "sig": "<n>"}),
        json!(["tax", "<n:n>", ["x"], "A tax"]),
        json!([]),
        json!({}),
        json!({"signature": "<n:n>"}),
        json!({"name": ""}),
        json!({"name": "$"}),
        json!({"name": null}),
        json!("tax"),
        json!(null),
    ] {
        let read = serde_json::from_value::<FunctionDecl>(refused.clone());
        assert!(read.is_err(), "{refused}: {read:?}");
        let text = serde_json::from_str::<FunctionDecl>(&refused.to_string());
        assert!(text.is_err(), "{refused} as text: {text:?}");
    }
}

/// An order: `total` always there, `notes` optional, `status` a string or null, `items` an
/// array that may be empty, `lines` one with at least one item.
fn order_service() -> LanguageService {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["total", "status", "items", "lines"],
        "properties": {
            "total": {"type": "number"},
            "notes": {"type": "string"},
            "status": {"type": ["string", "null"]},
            "items": {"type": "array", "items": {
                "type": "object",
                "required": ["price"],
                "properties": {"price": {"type": "number"}, "type": {"type": "string"}}
            }},
            "lines": {"type": "array", "minItems": 1, "items": {
                "type": "object",
                "required": ["price"],
                "properties": {"price": {"type": "number"}}
            }}
        }
    }))
    .unwrap();
    LanguageService::new(Some(schema))
}

/// The code of each diagnostic of `text` in `svc`, with the text it points at.
fn located(svc: &LanguageService, text: &str) -> Vec<(String, String)> {
    svc.diagnostics(text)
        .into_iter()
        .map(|d| (d.code, text[d.span.start..d.span.end].to_owned()))
        .collect()
}

#[test]
fn diagnostics_compare_the_result_with_the_expected_type() {
    use jlens_schema::JsonType::{Array, Boolean, Number};
    let boolean = order_service().with_result_type([Boolean]);
    for (text, expected) in [
        // Always a boolean.
        ("total > 100", vec![]),
        ("total > 100 and $contains(notes, 'x')", vec![]),
        ("status = 'open' or $exists(notes)", vec![]),
        ("$count(items[type = 'a']) > 0", vec![]),
        // `lines` is never empty: its sum, and its largest price, are always there.
        ("$sum(lines.price) > 100", vec![]),
        ("$max(lines.price) > 100", vec![]),
        // Never a boolean.
        ("total", vec![("W0212", "total")]),
        ("lines.price", vec![("W0212", "lines.price")]),
        // A boolean or undefined, because of the operand that may give nothing.
        ("$contains(notes, 'x')", vec![("W0214", "notes")]),
        ("$sum(items.price) > 100", vec![("W0214", "items")]),
        ("$max(items.price) > 100", vec![("W0214", "items")]),
        // Several prices fail the comparison, `W0215`.
        (
            "items[type = 'a'].price > 1",
            vec![
                ("W0215", "items[type = 'a'].price"),
                ("W0214", "items[type = 'a']"),
            ],
        ),
        ("total > 1 ? true", vec![("W0214", "total > 1")]),
        // A boolean or another type.
        (
            "total > 1 ? true : status",
            vec![("W0213", "total > 1 ? true : status")],
        ),
        // A syntax error leaves the result alone.
        ("total >", vec![("S0207", "")]),
    ] {
        let found = located(&boolean, text);
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(c, s)| (c.as_str(), s.as_str()))
            .collect();
        assert_eq!(found, expected, "{text}");
    }

    // A variable declared without a shape may be anything: what is read from it is not known,
    // and gives no warning, but a step after it that does not read it, the root `$$`, is known,
    // undefined where the variable gives nothing, and several values where it is an array.
    let unknown = boolean.clone().with_variable("v", None);
    assert_eq!(located(&unknown, "$v.x"), []);
    assert_eq!(located(&unknown, "$v.x > 100"), []);
    assert_eq!(
        located(&unknown, "$v.$$.total > 100"),
        [
            ("W0215".to_owned(), "$v.$$.total".to_owned()),
            ("W0214".to_owned(), "$v".to_owned())
        ]
    );
    let number = order_service()
        .with_result_type([Number])
        .with_variable("v", None);
    assert_eq!(
        located(&number, "$v.$$.total ?? 0"),
        [("W0213".to_owned(), "$v".to_owned())]
    );

    let number = order_service().with_result_type([Number]);
    assert_eq!(located(&number, "$sum(lines.price)"), []);
    // An integer is a number; several prices, gathered by the step over `lines`, an array.
    assert_eq!(located(&number, "$count(items)"), []);
    assert_eq!(
        located(&number, "lines.price"),
        [("W0213".to_owned(), "lines".to_owned())]
    );
    assert_eq!(
        number.diagnostics("lines.price")[0].message,
        "The result may be an array, not a number"
    );
    let array = order_service().with_result_type([Array]);
    for text in [
        "items",
        "[total]",
        "$sort(lines.price)",
        "$split(status, ',') ?? []",
        "status[]",
    ] {
        assert_eq!(located(&array, text), [], "{text}");
    }
    assert_eq!(
        array.diagnostics("lines.price")[0].message,
        "The result may be a number, not an array"
    );
}

#[test]
fn result_type_tells_what_the_typing_knows() {
    use jlens_schema::JsonType::{Array, Boolean, Null, Number, String};
    use jlens_schema::ResultCheck::{Always, Maybe, Never, Unknown};
    let svc = order_service();
    let text = "lines.price";
    let result = svc.result_type(text);
    assert_eq!(result.types, Some(vec![Number, Array]));
    assert_eq!(result.undefined, None);
    let at = result.sequence.unwrap();
    assert_eq!(&text[at.start..at.end], "lines");
    assert_eq!(result.check(&[Number, Array]), Always);
    assert_eq!(result.check(&[Number]), Maybe);
    assert_eq!(result.check(&[Boolean]), Never);

    assert_eq!(svc.result_type("status").types, Some(vec![Null, String]));
    // `[]` keeps a path an array, of one item too.
    for text in ["status[]", "lines.price[]", "items[]"] {
        assert_eq!(svc.result_type(text).types, Some(vec![Array]), "{text}");
    }
    // `$x`, not declared, an object constructor and a tuple stream are not known, nor is a text
    // that does not parse.
    for text in ["$x > 1", "{'a': total}", "total#$i", "total >"] {
        assert_eq!(svc.result_type(text).check(&[Boolean]), Unknown, "{text}");
    }
    // Of `items@$v`, which gives the order once for each item, it is known that there may be none.
    for text in ["items@$v", "items#$i"] {
        assert_eq!(svc.result_type(text).check(&[Boolean]), Maybe, "{text}");
    }
    // Without a schema, neither are the fields.
    let none = LanguageService::new(None);
    assert_eq!(none.result_type("a > 1").check(&[Boolean]), Unknown);
    assert_eq!(none.result_type("a = 1").check(&[Boolean]), Always);
    // Nothing is known of a path of them, a sequence included: a step after one of no known
    // type gives several values where it is known (`$x.$$.total`), as 0.40 #34 has it, not
    // where it is not known either.
    let result = none.result_type("a.b");
    assert_eq!((result.types, result.sequence), (None, None));
    assert_eq!(
        svc.result_type("$x.$$.total").sequence.map(|s| s.start),
        Some(0)
    );
}

#[test]
fn a_path_from_an_array_built_by_the_expression_may_give_several_values() {
    use jlens_schema::JsonType::{Array, Integer, String};
    // A step over a variable bound to an array constructor, or over `$sort`, runs over each of
    // its items, as over the constructor itself.
    let none = LanguageService::new(None);
    for (text, types) in [
        ("['a', 'b'].($length($))", vec![Integer, Array]),
        ("($p := ['a', 'b']; $p.($length($)))", vec![Integer, Array]),
        ("($p := ['a', 'b']; $p.($))", vec![String, Array]),
        ("$sort(['b', 'a']).($length($))", vec![Integer, Array]),
    ] {
        assert_eq!(none.result_type(text).types, Some(types), "{text}");
    }
}

#[test]
fn an_expression_is_typed_as_the_body_of_a_step() {
    use jlens_schema::JsonType::Boolean;
    use jlens_schema::ResultCheck::Always;
    // Each item of the order, as inside `items.( … )`: `%` is the order.
    let svc = service().with_context_path("items[]");
    let cases: &[(&str, &[&str])] = &[
        ("|", ITEM_FIELDS),
        ("t|", &["type", "tax"]),
        ("%.|", &["customer", "items"]),
        ("%.customer.|", &["login", "name"]),
        ("%.items[%.c|]", &["customer"]),
        ("$$.cus|", &["customer"]),
        ("`t|", &["type", "tax"]),
    ];
    for (marked, expected) in cases {
        let got = labels(&svc, marked, Some(CompletionKind::Field));
        assert_eq!(got, *expected, "{marked}");
    }
    // `items` and `items[]` are the same context: a step reads the items of an array.
    assert_eq!(
        labels(
            &service().with_context_path("items"),
            "|",
            Some(CompletionKind::Field)
        ),
        ITEM_FIELDS
    );

    // The diagnostics are those of the body inside `items.( … )`, at the text's offsets.
    let wrapped = service();
    for body in [
        "type = 'toy' and %.customer.login = 'a'",
        "customer",
        "%.custmer",
        "type = 'toys'",
        "$sum(%.items.unitPrice) > quantity",
        "unitPrice > 'a'",
        "%.items.unitPrice > 1",
        "$$.customer.nick",
        "%.items.(%.customer)",
    ] {
        let text = format!("items.({body})");
        let expected: Vec<(String, usize, usize)> = wrapped
            .diagnostics(&text)
            .into_iter()
            .map(|d| (d.code, d.span.start - 7, d.span.end - 7))
            .collect();
        let found: Vec<(String, usize, usize)> = svc
            .diagnostics(body)
            .into_iter()
            .map(|d| (d.code, d.span.start, d.span.end))
            .collect();
        assert_eq!(found, expected, "{body}");
    }
    let codes = |svc: &LanguageService, text: &str| -> Vec<String> {
        svc.diagnostics(text).into_iter().map(|d| d.code).collect()
    };
    assert_eq!(codes(&svc, "customer"), ["W0201"]);
    assert_eq!(codes(&svc, "%.custmer"), ["W0201"]);
    // Past the document, as without a context.
    assert_eq!(codes(&svc, "%.%.x"), ["S0217"]);
    assert_eq!(codes(&service(), "%.customer"), ["S0217"]);

    // Two steps: `%` is the order, `%.%` the document.
    let schema = Schema::infer(&[json!({
        "region": "south",
        "orders": [{"total": 10, "items": [{"price": 1}]}]
    })]);
    let nested = LanguageService::new(Some(schema)).with_context_path("orders[].items[]");
    assert_eq!(
        labels(&nested, "|", None).first().map(String::as_str),
        Some("price")
    );
    assert_eq!(
        labels(&nested, "%.|", Some(CompletionKind::Field)),
        ["total", "items"]
    );
    assert_eq!(
        labels(&nested, "%.%.|", Some(CompletionKind::Field)),
        ["region", "orders"]
    );
    assert!(
        nested
            .diagnostics("price < %.total and %.%.region = 'south'")
            .is_empty()
    );
    assert_eq!(codes(&nested, "%.region"), ["W0201"]);
    assert_eq!(codes(&nested, "%.%.%"), ["S0217"]);

    // The item is always there: a condition on its required fields is always a boolean.
    let boolean = order_service()
        .with_context_path("lines[]")
        .with_result_type([Boolean]);
    assert_eq!(located(&boolean, "price > 10 and %.total > 100"), []);
    assert_eq!(
        boolean.result_type("price > %.total").check(&[Boolean]),
        Always
    );
    assert_eq!(
        located(&boolean, "$contains(%.notes, 'x')"),
        [("W0214".to_owned(), "notes".to_owned())]
    );

    // A path the schema does not have: an unknown context, nothing warned; its parent, the
    // document, is known.
    let unknown = service().with_context_path("nothing[]");
    assert!(unknown.diagnostics("anything.at.all").is_empty());
    assert!(unknown.diagnostics("%.customer.name").is_empty());
    assert_eq!(codes(&unknown, "%.anything"), ["W0201"]);
}

#[test]
fn hover_and_unknown_fields_span_the_name_as_written() {
    let schema = Schema::infer(&[json!({"café": {"cafè": 1}, "a": 1})]);
    let svc = LanguageService::new(Some(schema));
    let written = |text: &str, span: (usize, usize)| text[span.0..span.1].to_owned();
    // Backquotes and quotes included, never inside a character.
    for (text, name) in [("`café`", "`café`"), ("`café`.\"cafè\"", "\"cafè\"")] {
        let offset = text.find(name).unwrap() + 1;
        let hover = svc.hover(text, offset).unwrap();
        assert_eq!(written(text, (hover.range.start, hover.range.end)), name);
    }
    for (text, name) in [("`cafó`", "`cafó`"), ("`café`.\"cafó\"", "\"cafó\"")] {
        let d = &svc.diagnostics(text)[0];
        assert_eq!(d.code, "W0201");
        assert_eq!(written(text, (d.span.start, d.span.end)), name);
    }
}

fn diagnostic_codes(svc: &LanguageService, text: &str) -> Vec<String> {
    svc.diagnostics(text).into_iter().map(|d| d.code).collect()
}

#[test]
fn completion_in_a_template_stops_at_its_guillemets() {
    let svc = service();
    // VS Code closes `«` but not the `{` before `»`: the name ends at the guillemet.
    let (text, offset) = cursor("«{customer.na|»");
    let completions = svc.complete(&text, offset);
    assert_eq!(&text[completions.range.start..completions.range.end], "na");
    assert!(completions.items.iter().any(|i| i.label == "name"));
    let (text, offset) = cursor("«{customer.|na»");
    let completions = svc.complete(&text, offset);
    assert_eq!(&text[completions.range.start..completions.range.end], "na");
}

#[test]
fn completion_inside_closed_backquotes_replaces_the_whole_name() {
    let svc = LanguageService::new(Some(Schema::infer(&[json!({"foobar": 1})])));
    let completions = svc.complete("`foobar`", 4);
    assert_eq!((completions.range.start, completions.range.end), (0, 8));
    assert!(
        completions
            .items
            .iter()
            .any(|i| i.insert_text == "`foobar`")
    );
    let completions = svc.complete("`foobar` + 1", 4);
    assert_eq!((completions.range.start, completions.range.end), (0, 8));
}

#[test]
fn regular_expression_literals_are_not_code() {
    let svc = service();
    assert!(labels(&svc, "$match(customer.name, /cust|/)", None).is_empty());
    let active = |marked: &str| {
        let (text, offset) = cursor(marked);
        svc.signature_help(&text, offset)
            .map(|h| (h.name, h.active_param))
    };
    assert_eq!(
        active("$replace(customer.name, /a,b/, |"),
        Some(("$replace".to_owned(), 2))
    );
    assert_eq!(
        active("$split(customer.name, /(,)/, |"),
        Some(("$split".to_owned(), 2))
    );
    // After an operand, `/` divides.
    assert_eq!(
        active("$substring(customer.name, 4 / 2, |"),
        Some(("$substring".to_owned(), 2))
    );
}

#[test]
fn signature_help_reads_escapes_in_templates_and_the_chained_argument() {
    let svc = service();
    let active = |marked: &str| {
        let (text, offset) = cursor(marked);
        svc.signature_help(&text, offset)
            .map(|h| (h.name, h.active_param))
    };
    assert_eq!(
        active(r"$substring(«a \{ {customer.name}», |"),
        Some(("$substring".to_owned(), 1))
    );
    assert_eq!(
        active(r"$substring(«a \} \{», |"),
        Some(("$substring".to_owned(), 1))
    );
    assert_eq!(
        active(r"«\{ {$substring(customer.name, |)}»"),
        Some(("$substring".to_owned(), 1))
    );
    // `~>` passes the first argument.
    assert_eq!(
        active("customer.name ~> $replace('a', |"),
        Some(("$replace".to_owned(), 2))
    );
    assert_eq!(
        active("customer.name ~> $substring(|"),
        Some(("$substring".to_owned(), 1))
    );
    assert_eq!(
        active("customer.name ~> $substring($length(|"),
        Some(("$length".to_owned(), 0))
    );
}

#[test]
fn signature_help_scans_in_linear_time() {
    let svc = service();
    let mut text = String::from("$substring(");
    for _ in 0..50_000 {
        text.push_str("'a', ");
    }
    let started = std::time::Instant::now();
    let help = svc.signature_help(&text, text.len()).unwrap();
    assert_eq!(help.active_param, 50_000);
    // Quadratic, the scan took minutes.
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn a_variable_schema_is_checked_without_an_input_schema() {
    let order = Schema::infer(&[json!({"name": "x"})]);
    let svc = LanguageService::new(None).with_variable_schema("order", order);
    assert_eq!(diagnostic_codes(&svc, "$order.nane"), ["W0201"]);
    assert!(diagnostic_codes(&svc, "$order.name").is_empty());
    assert!(diagnostic_codes(&svc, "anything.at.all").is_empty());
}

#[test]
fn hover_on_a_variable_that_shadows_a_built_in() {
    let svc = service();
    let text = "($count := customer; $count.name)";
    let offset = text.rfind("$count").unwrap() + 2;
    let hover = svc.hover(text, offset).unwrap();
    assert!(
        hover.contents.starts_with("`$count`: object"),
        "{}",
        hover.contents
    );
    let svc = service().with_variable("sum", None);
    let hover = svc.hover("$sum", 2).unwrap();
    assert_eq!(hover.contents, "`$sum`");
    // A built-in is documented where nothing hides it.
    let hover = service().hover("$count(items)", 2).unwrap();
    assert!(hover.contents.contains("$count"), "{}", hover.contents);
}

#[test]
fn positions_and_focus_are_bound_before_the_filters_of_their_step() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "customer": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {"price": {"type": "number"}},
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            },
            "rows": {
                "type": "array",
                "items": [
                    {"type": "object", "properties": {"di": {"type": "number"}}, "additionalProperties": false},
                    {"type": "string"}
                ]
            }
        },
        "additionalProperties": false
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    for text in [
        "customer.items#$i[$i < 5].price",
        "customer.items[price > 10]#$i[$i < 5].price",
        // A filter after `@$v` reads the context of its step, as jsonata-js evaluates it.
        "customer.items@$v[name = 'Ann' and $v.price > 10].$v.price",
        "(rows)[0][di = 1]",
    ] {
        assert!(
            diagnostic_codes(&svc, text).is_empty(),
            "{text}: {:?}",
            svc.diagnostics(text)
        );
    }
    assert_eq!(
        diagnostic_codes(&svc, "customer.items@$v[price > 10]"),
        ["W0201"]
    );
    assert_eq!(diagnostic_codes(&svc, "(rows)[0][dj = 1]"), ["W0201"]);
}

#[test]
fn value_requests_write_field_paths_as_names() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "a.b": {
                "type": "object",
                "properties": {"in": {"type": "string", "x-jlens-domain": "codes"}}
            }
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let text = "`a.b`.`in` = '";
    let request = svc.complete(text, text.len()).value_request.unwrap();
    assert_eq!(request.path.as_deref(), Some("`a.b`.`in`"));
}

/// The cases of the review of `62d38dc` in completion and signature help (roadmap 0.38 #26).
#[test]
fn word_operators_as_names_quoted_names_and_brackets_left_over() {
    let svc = service();
    let fields = |marked: &str| labels(&svc, marked, Some(CompletionKind::Field));
    // `and`, `or` and `in` are names where no operand ends before them.
    assert!(fields("obj.in / 2 + cust|").contains(&"customer".to_owned()));
    assert!(fields("obj.and << 2 + cust|").contains(&"customer".to_owned()));
    assert!(fields("(in / 2) + cust|").contains(&"customer".to_owned()));
    assert_eq!(
        labels(&svc, "obj.in |", Some(CompletionKind::Operator)),
        ["and", "or", "in"]
    );
    assert!(labels(&svc, "obj and |", Some(CompletionKind::Operator)).is_empty());
    // The name in backquotes and the literal stand apart from what is around them.
    assert!(fields("«{customer.`na|»").contains(&"name".to_owned()));
    assert!(fields("customer.`na|`and true").contains(&"name".to_owned()));
    assert_eq!(
        labels(&svc, "items.type in\"app|\"", Some(CompletionKind::Value)),
        ["\"apparel\""]
    );

    let active = |marked: &str| {
        let (text, offset) = cursor(marked);
        svc.signature_help(&text, offset)
            .map(|h| (h.name, h.active_param))
    };
    // A bracket that matches none closes nothing; one closes those left open inside it.
    assert_eq!(
        active("$substring(items[0]], |"),
        Some(("$substring".to_owned(), 1))
    );
    assert_eq!(active("$substring([1, 2), |"), None);
    assert_eq!(
        active("$substring({'a': [1}, |"),
        Some(("$substring".to_owned(), 1))
    );
    // Comments before the name and before its parenthesis.
    assert_eq!(
        active("customer.name ~> /* c */ $replace('a', |"),
        Some(("$replace".to_owned(), 2))
    );
    assert_eq!(
        active("$replace /* (c) */ ('a', |"),
        Some(("$replace".to_owned(), 1))
    );
    assert_eq!(
        active("'/*' & $length /* c */ (|"),
        Some(("$length".to_owned(), 0))
    );
    // Closing brackets that match none, past a deep nesting, in linear time.
    let text = format!("$substring({}{}, ", "[".repeat(50_000), "}".repeat(50_000));
    let started = std::time::Instant::now();
    assert!(svc.signature_help(&text, text.len()).is_none());
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

/// Arrays as the review of b683818 typed them (roadmap 0.39 #22): `prices` and `tags` arrays of
/// numbers and strings, `grid` an array of arrays, `arr` an array of items not told, `rows` an
/// array of objects with `tags`.
fn arrays_service() -> LanguageService {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["prices", "tags", "grid", "arr", "rows"],
        "properties": {
            "prices": {"type": "array", "items": {"type": "number"}},
            "tags": {"type": "array", "items": {"type": "string"}},
            "grid": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}},
            "arr": {"type": "array"},
            "rows": {"type": "array", "items": {
                "type": "object",
                "required": ["tags"],
                "properties": {"tags": {"type": "array", "items": {"type": "string"}}}
            }}
        }
    }))
    .unwrap();
    LanguageService::new(Some(schema))
}

#[test]
fn arrays_are_typed_as_the_functions_give_them() {
    use jlens_schema::JsonType::{Array, Number, String};
    let svc = arrays_service();
    // `$sort`, `$reverse` and `$shuffle` give an array of the items; `$append` adds the items of
    // each argument, one level; `$filter` keeps items, which may be arrays.
    for (text, types) in [
        ("$sort(prices)[0]", vec![Number]),
        ("$reverse(tags)[0]", vec![String]),
        ("$shuffle(grid)[0]", vec![Array]),
        ("$sort(prices)", vec![Array]),
        ("$append(grid, grid)[0]", vec![Array]),
        ("$append(prices, tags)[0]", vec![Number, String]),
        // One row alone is the value, whose items the index reads: 7 of `[[7]]`.
        ("$filter(grid, function($r) {true})[0]", vec![Number, Array]),
        ("$filter(prices, function($v) {$v > 1})[0]", vec![Number]),
        ("$single(grid, function($r) {true})[0]", vec![Number]),
    ] {
        assert_eq!(svc.result_type(text).types, Some(types), "{text}");
    }
    for text in [
        "$sort(prices)[0] + 1",
        "$reverse(tags)[0] = 'a'",
        "$filter(grid, function($r) {true})[0][0] + 1",
        // A sequence of one value is that value: one of the tags.
        "$uppercase(rows.tags)",
        "$uppercase(tags[0])",
    ] {
        assert_eq!(
            diagnostic_codes(&svc, text),
            Vec::<std::string::String>::new(),
            "{text}"
        );
    }
    // An array where a scalar is expected fails when it runs (`T0410`, `T2001`), of one item
    // too; an array whose items are not told is still an array.
    for (text, codes) in [
        ("$uppercase(tags)", &["W0205"][..]),
        ("$length(tags)", &["W0205"]),
        ("$abs(prices)", &["W0205"]),
        ("$uppercase(arr)", &["W0205"]),
        ("$uppercase($sort(tags))", &["W0205"]),
        ("arr + 1", &["W0215"]),
        ("arr = 'a'", &["W0215"]),
        ("$append(grid, grid)[0] + 1", &["W0215"]),
    ] {
        assert_eq!(diagnostic_codes(&svc, text), codes, "{text}");
    }
}

/// A matrix of points that is never empty, whose rows may be; a name, an optional note, an
/// array of strings and an optional string; an optional customer whose address is optional;
/// regions whose fields are kept definitions.
fn indexes_service() -> LanguageService {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["matrix", "name", "arr", "items"],
        "properties": {
            "matrix": {"type": "array", "minItems": 1, "items": {"type": "array", "items": {
                "type": "object", "required": ["x"], "properties": {"x": {"type": "number"}}
            }}},
            "name": {"type": "string"},
            "note": {"type": "string"},
            "arr": {"type": "array", "items": {"type": "string"}},
            "opt": {"type": "string"},
            "items": {"type": "array", "items": {
                "type": "object", "required": ["price"], "properties": {"price": {"type": "number"}}
            }},
            "customer": {"type": "object", "properties": {"address": {
                "type": "object", "required": ["city"], "properties": {"city": {"type": "string"}}
            }}},
            "regions": {"type": "object", "additionalProperties": {"$ref": "#/$defs/region"}}
        },
        "$defs": {"region": {
            "type": "object",
            "description": "A region",
            "properties": {"sub": {"$ref": "#/$defs/region"}}
        }}
    }))
    .unwrap();
    LanguageService::new(Some(schema))
}

/// 0.39 #49: each case typed as it evaluates, checked in jsonata-js.
#[test]
fn indexes_and_built_arrays_are_typed_as_they_evaluate() {
    use jlens_schema::JsonType::Array;
    let svc = indexes_service();
    let array = indexes_service().with_result_type([Array]);
    let pairs = |found: &[(String, String)]| -> Vec<(String, String)> { found.to_vec() };
    let own = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter()
            .map(|(c, s)| (c.to_string(), s.to_string()))
            .collect()
    };
    // A literal index picks a row, which is an array: its points are several values, and
    // nothing where the row is empty (`[[]]`).
    for (svc, text, expected) in [
        (
            &array,
            "matrix[0].x",
            &[("W0213", "matrix[0].x"), ("W0214", "matrix[0]")][..],
        ),
        (&svc, "matrix[0].x + 1", &[("W0215", "matrix[0].x")]),
        (
            &array,
            "matrix[0][x > 0]",
            &[("W0213", "matrix[0][x > 0]"), ("W0214", "[0]")],
        ),
        (
            &array,
            "($m := matrix; $m[0][x > 0])",
            &[("W0213", "($m := matrix; $m[0][x > 0])"), ("W0214", "[0]")],
        ),
        // The context is the first argument: `note` is the third.
        (&svc, "name.$replace('a', note) = 'b'", &[]),
        // One array where the other may be undefined: still an array.
        (&array, "$append(arr, opt)", &[]),
        (&array, "$append(opt, arr)", &[]),
    ] {
        assert_eq!(pairs(&located(svc, text)), own(expected), "{text}");
    }
    let string = indexes_service().with_result_type([jlens_schema::JsonType::String]);
    assert_eq!(located(&string, "name.$replace('a', note)"), []);
    assert_eq!(located(&string, "name.$substringBefore(note)"), []);
    assert_eq!(
        located(&string, "$substringBefore(note, name)"),
        [("W0214".to_owned(), "note".to_owned())]
    );
    // One value of a string or array may be either.
    assert_eq!(
        located(&array, "$append(opt, opt)"),
        [
            ("W0213".to_owned(), "$append(opt, opt)".to_owned()),
            ("W0214".to_owned(), "opt".to_owned())
        ]
    );
    // An array built of values that may be undefined, or from an array that may be empty, may
    // be empty, and a path over it gives nothing; so does one over rows that may be empty.
    for (text, cause) in [
        ("$sort(items).price", "$sort(items)"),
        ("($a := [customer.address]; $a.city)", "$a"),
        ("matrix.x", "matrix"),
    ] {
        let at = svc.result_type(text).undefined.expect(text);
        assert_eq!(&text[at.start..at.end], cause, "{text}");
    }
    for text in [
        "($a := [name]; $a.$length($))",
        "$sort(matrix).$count($)",
        "[1, 2].($)",
    ] {
        assert_eq!(svc.result_type(text).undefined, None, "{text}");
    }
    // A block or a function that starts a path over an array is evaluated once, against it.
    let schema = Schema::from_json_schema(&json!({
        "type": "array",
        "items": {"type": "object", "properties": {"b": {"type": "number"}}}
    }))
    .unwrap();
    let rows = LanguageService::new(Some(schema));
    assert_eq!(located(&rows, "(1 + 1).$string() = '2'"), []);
    assert_eq!(located(&rows, "$string(1).$length($) = 1"), []);
    assert_eq!(
        located(&rows, "b.$string() = '1'"),
        [("W0215".to_owned(), "b.$string()".to_owned())]
    );
    // `%`'s items are bound under labels no variable can have.
    let (text, at) = cursor("items[%.price = 1 and $|]");
    let labels: Vec<String> = svc
        .complete(&text, at)
        .items
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert!(labels.iter().all(|l| !l.starts_with("$!")), "{labels:?}");
    // A field an open object gives the shape of a kept definition.
    let text = "regions.north";
    assert_eq!(
        svc.hover(text, 10).unwrap().contents,
        "`north`: object\n\nA region"
    );
}

#[test]
fn the_parent_of_a_first_step_is_the_document_whole() {
    let schema = Schema::from_json_schema(&json!({
        "type": "array",
        "items": {
            "type": "object",
            "required": ["id", "items"],
            "properties": {
                "id": {"type": "integer"},
                "items": {"type": "array", "items": {
                    "type": "object",
                    "required": ["price"],
                    "properties": {"price": {"type": "number"}}
                }}
            }
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let ids = |svc: &LanguageService, text: &str| {
        let found = svc.diagnostics(text);
        let at = |d: &jlens_core::Diagnostic| {
            (d.code.clone(), text[d.span.start..d.span.end].to_owned())
        };
        found.iter().map(at).collect::<Vec<_>>()
    };
    // `%` is the document, every order of it: with two, `price > [1, 2]` fails (`T2010`).
    let several = [("W0215".to_owned(), "%.id".to_owned())];
    assert_eq!(ids(&svc, "items.(price > %.id)"), several);
    assert_eq!(
        ids(&svc, "items.price.($ > %.%.id)"),
        [("W0215".to_owned(), "%.%.id".to_owned())]
    );
    assert_eq!(ids(&svc, "$.items.(price > %.id)"), []);
    let inside = svc.with_context_path("items[]");
    assert_eq!(ids(&inside, "price > %.id"), several);
}

#[test]
fn hover_and_completion_show_a_variable_that_holds_an_array() {
    let svc = LanguageService::new(None);
    for (text, at, shown) in [
        ("($x := [1, 2]; $x)", 16, "`$x`: array<integer>"),
        ("($x := [1, 2.5]; $x)", 18, "`$x`: array<number>"),
        ("($x := $split('a,b', ','); $x)", 28, "`$x`: array<string>"),
        ("($x := 1; $x)", 11, "`$x`: integer"),
        ("($x := 1 / 2; $x)", 15, "`$x`: number"),
    ] {
        assert_eq!(svc.hover(text, at).unwrap().contents, shown, "{text}");
    }
    let (text, at) = cursor("($xs := [1, 2]; $x|)");
    let item = svc
        .complete(&text, at)
        .items
        .into_iter()
        .find(|i| i.label == "$xs")
        .unwrap();
    assert_eq!(item.detail.as_deref(), Some("array<integer>"));
}

#[test]
fn diagnostics_report_invalid_regular_expressions_as_evaluation_does() {
    let svc = LanguageService::new(None);
    // Each invalid literal is reported at its span with the message the evaluation raises when
    // it reaches the literal; the literal need not be reached.
    let cases: &[(&str, &[&str])] = &[
        ("$match('aa', /a{1,2}/i)", &[]),
        ("$match('a', /\\p{L}/u) and $match('a', /[a--b]/v)", &[]),
        ("$match('aa', /a{2,1}/)", &["/a{2,1}/"]),
        ("$match('a', /(?i)a/)", &["/(?i)a/"]),
        ("$match('a', /\\p{Foo}/u)", &["/\\p{Foo}/u"]),
        ("$match('a', /a/ii)", &["/a/ii"]),
        ("$match('a', /a/uv)", &["/a/uv"]),
        // Where no evaluation of these texts reaches them.
        ("false ? $match('a', /a{2,1}/)", &["/a{2,1}/"]),
        ("function($s) { $replace($s, /[b-a]/, '') }", &["/[b-a]/"]),
        ("«{$split('a', /a**/)}»", &["/a**/"]),
        // Each occurrence, the same literal twice included.
        (
            "$match('a', /a**/) & $match('a', /a/) & $match('a', /a**/)",
            &["/a**/", "/a**/"],
        ),
    ];
    for (text, literals) in cases {
        let got = svc.diagnostics(text);
        let spans: Vec<&str> = got
            .iter()
            .map(|d| &text[d.span.start..d.span.end])
            .collect();
        assert_eq!(spans, *literals, "{text}");
        for d in &got {
            assert_eq!(d.severity, jlens_core::Severity::Error, "{text}");
            assert_eq!(d.code, "S0302", "{text}");
            let literal = &text[d.span.start..d.span.end];
            let err = jlens_core::Expression::compile(&format!("$match('a', {literal})"))
                .unwrap()
                .evaluate(None, &jlens_core::Bindings::new())
                .unwrap_err();
            assert_eq!((err.code(), err.message()), ("S0302", d.message.clone()));
        }
        // From the cache, and from a clone, which starts without one.
        assert_eq!(svc.diagnostics(text), got, "{text}");
        assert_eq!(svc.clone().diagnostics(text), got, "{text}");
    }
    // A syntax error elsewhere does not hide them.
    let codes = diagnostic_codes(&svc, "$match('a', /a**/) +");
    assert!(codes.contains(&"S0302".to_owned()), "{codes:?}");
}

#[test]
fn a_declared_functions_call_has_the_type_its_signature_declares() {
    use jlens_schema::FunctionDecl;
    use jlens_schema::JsonType::{Boolean, Null, Number, String};
    use jlens_schema::ResultCheck::{Always, Never, Unknown};
    let service = || {
        order_service()
            .with_function(FunctionDecl::new("f", "").signature("<jj:b>"))
            .with_function(FunctionDecl::new("g", "").signature("<s:(sl)>"))
            .with_function(FunctionDecl::new("h", "").signature("<s:a<s>>"))
            .with_function(FunctionDecl::new("k", ""))
            .with_function(FunctionDecl::new("length", "").signature("<s:o>"))
    };
    let svc = service();
    // As declared, never undefined: the signature is the application's promise. Applied with
    // `~>` too.
    for text in [
        "$f(status, ['1'])",
        "$not($f(status, ['1']))",
        "status ~> $f(['1'])",
        "$f(status, ['1']) = true",
    ] {
        let result = svc.result_type(text);
        assert_eq!(result.check(&[Boolean]), Always, "{text}");
        assert_eq!(result.undefined, None, "{text}");
    }
    assert_eq!(svc.result_type("$f(1, 2)").types, Some(vec![Boolean]));
    assert_eq!(svc.result_type("$g('a')").types, Some(vec![Null, String]));
    // A declared function replaces a built-in of its name.
    assert_eq!(svc.result_type("$length('a')").check(&[Number]), Unknown);
    // Unknown where the result is not a scalar of a type the signature names, or without one;
    // and where a variable of the expression hides the function.
    for text in ["$h('a')", "$k(1)", "($f := function() {1}; $f())", "$f"] {
        assert_eq!(svc.result_type(text).check(&[Boolean]), Unknown, "{text}");
    }
    // The result check follows.
    let boolean = service().with_result_type([Boolean]);
    assert!(boolean.diagnostics("$f(status, ['1'])").is_empty());
    assert!(boolean.diagnostics("$not($f(status, ['1']))").is_empty());
    assert_eq!(svc.result_type("$g('a')").check(&[Boolean]), Never);
    let codes: Vec<_> = (boolean.diagnostics("$g('a')").into_iter())
        .map(|d| d.code)
        .collect();
    assert_eq!(codes, ["W0212"]);
}

/// The code of the error evaluating `text` against `doc` gives, or `None` where it gives a value.
fn fails(text: &str, doc: &Value) -> Option<String> {
    let expr = jlens_core::Expression::compile(text).unwrap();
    let result = expr.evaluate(Some(doc), &jlens_core::Bindings::new());
    result.err().map(|e| e.code().to_owned())
}

/// The review of `ab70df7` (0.40 #34): a path reads the items of what each step gives one level
/// down, as the evaluation's sequence does, so the items of an array of arrays are arrays, and
/// those of an array of tuples tuples whose positions are known.
#[test]
fn steps_read_nested_arrays_one_level_down() {
    use jlens_schema::JsonType::{Array, Number};
    let svc = LanguageService::new(Some(
        Schema::from_json_schema(&json!({
            "type": "object",
            "required": ["m", "p", "rows"],
            "properties": {
                "m": {"type": "array", "items": {"type": "array", "items": {
                    "type": "object", "required": ["x"], "properties": {"x": {"type": "number"}}
                }}},
                "rows": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}},
                "p": {"type": "array", "items": {
                    "type": "array", "minItems": 2, "maxItems": 2,
                    "prefixItems": [{"type": "string"}, {"type": "number"}]
                }}
            }
        }))
        .unwrap(),
    ));
    let doc = json!({
        "m": [[{"x": 1}, {"x": 2}], [{"x": 3}]],
        "p": [["a", 1], ["b", 2]],
        "rows": [[1, 2], [3]]
    });
    for (text, expected, error) in [
        // `$` is a row: an array that `=` compares whole, and `+` refuses.
        ("rows.($ = [1, 2])", vec![], None),
        ("rows[$ = [1, 2]]", vec![], None),
        ("rows.($ + 1)", vec![("W0215", "$")], Some("T2001")),
        ("rows[$ + 1]", vec![("W0215", "$")], Some("T2001")),
        // `$` is an inner array, whose `x` are several values.
        ("m[x > 1]", vec![("W0215", "x")], Some("T2010")),
        ("m.($.x + 1)", vec![("W0215", "$.x")], Some("T2001")),
        ("m.($count($) + 1)", vec![], None),
        // A test in a path keeps the inner arrays, which the step after reads as they are.
        (
            "m[$count($) > 1].($.x + 1)",
            vec![("W0215", "$.x")],
            Some("T2001"),
        ),
        // `$` is a tuple, whose positions keep their types.
        ("p.($[0] + 1)", vec![("W0209", "$[0]")], Some("T2001")),
        ("p.($[1] + 1)", vec![], None),
        ("p[$[1] > 1].($[1] + 1)", vec![], None),
    ] {
        let found = located(&svc, text);
        let found: Vec<(&str, &str)> = found
            .iter()
            .map(|(c, s)| (c.as_str(), s.as_str()))
            .collect();
        assert_eq!(found, expected, "{text}");
        assert_eq!(fails(text, &doc).as_deref(), error, "{text}");
    }
    assert_eq!(svc.result_type("p.$[1]").types, Some(vec![Number, Array]));

    // A field looked up over an array of arrays finds nothing in an empty inner array.
    let svc = LanguageService::new(Some(
        Schema::from_json_schema(&json!({
            "type": "array", "minItems": 1, "items": {"type": "array", "items": {
                "type": "object", "required": ["x"], "properties": {"x": {"type": "number"}}
            }}
        }))
        .unwrap(),
    ));
    let undefined = svc.result_type("x").undefined.unwrap();
    assert_eq!(&"x"[undefined.start..undefined.end], "x");
    let expr = jlens_core::Expression::compile("x").unwrap();
    let empty = json!([[]]);
    assert_eq!(
        expr.evaluate(Some(&empty), &jlens_core::Bindings::new())
            .unwrap(),
        None
    );
}

/// `x ~> $f` is the call `$f(x)`, typed and checked as one (0.40 #34).
#[test]
fn apply_to_a_function_name_is_a_call() {
    use jlens_schema::FunctionDecl;
    use jlens_schema::JsonType::String;
    let svc =
        order_service().with_function(FunctionDecl::new("label", "A label").signature("<n:s>"));
    assert_eq!(svc.result_type("total ~> $label").types, Some(vec![String]));
    assert_eq!(
        svc.result_type("total ~> $uppercase").types,
        Some(vec![String])
    );
    assert_eq!(
        located(&svc, "total ~> $uppercase"),
        located(&svc, "$uppercase(total)")
    );
    assert!(!located(&svc, "total ~> $uppercase").is_empty());
    // A function that is not one, and one given too few arguments.
    assert_eq!(
        located(&svc, "total ~> $upprcase"),
        [("W0202".to_owned(), "$upprcase".to_owned())]
    );
    assert_eq!(
        located(&svc, "[1] ~> $append"),
        [("W0203".to_owned(), "$append".to_owned())]
    );
}

/// A declared variable hides the declared function of its name, in hover and in what the
/// expression uses as in the typing and the checks of calls (0.40 #34).
#[test]
fn a_declared_variable_hides_the_function_of_its_name() {
    use jlens_schema::FunctionDecl;
    let number = Schema::from_json_schema(&json!({"type": "number"})).unwrap();
    let svc = order_service()
        .with_function(FunctionDecl::new("f", "A function").signature("<n:n>"))
        .with_variable("f", Some(number.root));
    assert_eq!(svc.hover("$f", 1).unwrap().contents, "`$f`: number");
    let expr = jlens_core::Expression::compile("$f").unwrap();
    assert_eq!(
        svc.uses_of(&expr).bindings.keys().collect::<Vec<_>>(),
        ["f"]
    );
}

/// With `everyBinding`, `$eval` may read any variable whole, one read in part too (0.40 #34).
#[test]
fn every_binding_reads_each_variable_whole() {
    let pair = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {"a": {"type": "number"}, "b": {"type": "number"}}
    }))
    .unwrap();
    let svc = order_service().with_variable_schema("v", pair);
    // `Reads` given as JSON, as the packages take it.
    let reads: jlens_core::reads::Reads = serde_json::from_value(json!({
        "bindings": {"v": {"a": true}},
        "everyBinding": true
    }))
    .unwrap();
    let uses = svc.uses(&reads);
    assert!(uses.every_binding);
    assert!(uses.bindings["v"].contains_key("b"), "{:?}", uses.bindings);
    // The union of the reads of two expressions, one of which calls `$eval`.
    let reads = (jlens_core::Expression::compile("$v.a").unwrap().reads()).union(
        &jlens_core::Expression::compile("$eval('1')")
            .unwrap()
            .reads(),
    );
    assert_eq!(svc.uses(&reads).bindings["v"], uses.bindings["v"]);
}

/// A field's type is unknown in hover beside a reference not resolved, or over a context that
/// may be anything (0.40 #34).
#[test]
fn hover_tells_a_type_only_where_it_is_known() {
    let svc = LanguageService::new(Some(
        Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "r": {"anyOf": [{"type": "string"}, {"$ref": "gone.json"}]},
                "o": {"anyOf": [
                    {"type": "object", "properties": {"x": {"type": "string"}}},
                    {"$ref": "gone.json"}
                ]},
                "s": {"type": "string"}
            }
        }))
        .unwrap(),
    ));
    assert_eq!(svc.hover("r", 0).unwrap().contents, "`r`: unknown");
    assert_eq!(svc.hover("o.x", 2).unwrap().contents, "`x`: unknown");
    let either = svc.clone().with_variable("unbound", None);
    let text = "(true ? o : $unbound).x";
    assert_eq!(either.hover(text, 22).unwrap().contents, "`x`: unknown");
    assert_eq!(svc.hover("s", 0).unwrap().contents, "`s`: string");
}

/// Completion and hover in a transform read what it is applied to (0.41 #17). `¦` marks the cursor,
/// as `|` is the transform's.
#[test]
fn completion_and_hover_in_a_transform() {
    let svc = service();
    for (marked, expected) in [
        ("$ ~> |it¦", &["items"][..]),
        ("customer ~> |$|{'n': lo¦", &["login"]),
        ("$ ~> |items|{'t': unitPrice * q¦}|", &["quantity"]),
        ("$ ~> |items|{}, [ta¦", &["tax"]),
        ("$map(items, |$|{'t': un¦}|)", &["unitPrice"]),
        ("($t := |$|{'t': un¦}|; $map(items, $t))", &[]),
    ] {
        let at = marked.find('¦').expect("cursor marker");
        let text = marked.replacen('¦', "", 1);
        let fields: Vec<String> = (svc.complete(&text, at).items.into_iter())
            .filter(|i| i.kind == CompletionKind::Field)
            .map(|i| i.label)
            .collect();
        assert_eq!(fields, expected, "{marked}");
    }
    let text = "$ ~> |items|{'t': quantity}|";
    let hover = svc.hover(text, text.find("quantity").unwrap()).unwrap();
    assert!(hover.contents.starts_with("`quantity`: integer\n"));
}

/// What `~>` applies to a call reads its filters and its group-by too, though neither is ever
/// evaluated: they bind to the call, which is made without them (0.40 #59).
#[test]
fn filters_after_an_applied_call_are_checked() {
    let svc = order_service();
    let own = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter()
            .map(|(c, s)| (c.to_string(), s.to_string()))
            .collect()
    };
    for (text, expected) in [
        (
            "items ~> $sort()[bogus]",
            &[("W0216", "[bogus]"), ("W0201", "bogus")][..],
        ),
        ("items ~> $sort()[price > 1]", &[("W0216", "[price > 1]")]),
        (
            "items ~> $sort(){'k': bogus}",
            &[("W0216", "{'k': bogus}"), ("W0201", "bogus")],
        ),
        (
            "items ~> $sort()[0]{type: price}",
            &[("W0216", "[0]{type: price}")],
        ),
        (
            "total ~> $string()[$upprcase($)]",
            &[("W0216", "[$upprcase($)]"), ("W0202", "$upprcase")],
        ),
        // `[]` changes nothing after a call, applied or not; a filter of the application, or of
        // the function's name, is evaluated.
        ("items ~> $sort()[]", &[]),
        ("(items ~> $sort())[0]", &[]),
        ("items ~> $sort[0]", &[]),
        (
            "total ~> $string{'k': $upprcase($)}",
            &[("W0202", "$upprcase")],
        ),
    ] {
        assert_eq!(located(&svc, text), own(expected), "{text}");
    }
    let expr = jlens_core::Expression::compile("[3, 1] ~> $sort()[0]").unwrap();
    let value = expr.evaluate(None, &jlens_core::Bindings::new()).unwrap();
    assert_eq!(value, Some(json!([1, 3])));
}

/// What `W0216` says to write instead is what was meant (0.40 #60).
#[test]
fn a_filter_never_evaluated_is_rewritten() {
    let svc = order_service();
    for (text, written) in [
        ("items ~> $count()[0]", "`(items ~> $count())[0]`"),
        (
            "items.price ~> $sort() ~> $sum()[0]",
            "`(items.price ~> $sort() ~> $sum())[0]`",
        ),
        (
            "items\n~> $count()[0]",
            "put the application between parentheses",
        ),
    ] {
        let found = svc.diagnostics(text);
        assert_eq!(found[0].code, "W0216", "{text}");
        assert!(found[0].message.contains(written), "{}", found[0].message);
    }
}

/// A name is known where its scope reaches, and there alone: a block and a function end the
/// scope of what they bind, and a function sees what the blocks around it assign after it
/// (0.40 #60).
#[test]
fn a_name_is_known_where_its_scope_reaches() {
    let svc = order_service()
        .with_variable("limit", None)
        .with_function(jlens_schema::FunctionDecl::new("tax", "").signature("<n:n>"));
    let none: &[(&str, &str)] = &[];
    for (text, expected) in [
        // Out of a block, a function or a path, the name is the built-in's, or no one's.
        ("(($sum := 1); $sum('bad', 2, 3))", &[("W0203", "$sum")][..]),
        (
            "((function($sum){$sum})(1); $sum('bad'))",
            &[("W0205", "'bad'")],
        ),
        ("(($tax := 1); $tax('bad'))", &[("W0205", "'bad'")]),
        ("(($tmp := 1); $tmp)", &[("W0204", "$tmp")]),
        ("(($fn := function(){1}); $fn())", &[("W0202", "$fn")]),
        ("(items@$i.($i.price); $i)", &[("W0204", "$i")]),
        ("(items#$i[$i = 0]; $i)", &[("W0204", "$i")]),
        ("($map(items, function($i){$i}); $i)", &[("W0204", "$i")]),
        // A callback runs at once, where a function that a built-in keeps runs later (0.41 #17).
        ("($map(items, function(){$x}); $x := 1)", &[("W0204", "$x")]),
        (
            "($f := $append([], function(){$x}); $x := 1; $f[0]())",
            none,
        ),
        // Before it is assigned, but for a function's body.
        ("($x; $x := 1)", &[("W0204", "$x")]),
        ("($f(); $f := function(){1})", &[("W0202", "$f")]),
        ("($sum('bad'); $sum := 1)", &[("W0205", "'bad'")]),
        (
            "($f := function(){$g()}; $g := function(){$h()}; $h := function(){1}; $f())",
            none,
        ),
        (
            "($f := function($n){$n > 1 ? $f($n - 1) : $n}; $f(3))",
            none,
        ),
        (
            "($f := function(){$sum('any', 2)}; $sum := function($a, $b){1}; $f())",
            none,
        ),
        (
            "($f := function(){(function(){$x})()}; $x := 1; $f())",
            none,
        ),
        (
            "(($f := function(){$x}; $x := 1; $f()); $x)",
            &[("W0204", "$x")],
        ),
        ("($t := |$|{'a': $x}|; $x := 1; items ~> $t)", none),
        (
            "items ~> |$|{'j': $p := 1, 'k': ($t := |$|{'z': $y}|; $y := 1; {} ~> $t)}|",
            none,
        ),
        // Inside its own.
        ("($x := 1; items[price > $x].($y := price; $y + $x))", none),
        ("($sum := function($a, $b){1}; $sum('any', 2))", none),
        ("(function($sum){$sum('any', 2)})(1)", none),
        ("items@$i.{'a': $i.price}", none),
        ("(items#$i.price).{'type': %.type, 'next': $i + 1}", none),
        // An assignment with no block of its own is in the block around it: from a filter, an
        // array, a branch, or a step, which may have run for an item before.
        ("(items[$x := true]; $x)", none),
        ("(items.[$x := price]; $x)", none),
        ("([$x := 1, $x]; $x)", none),
        ("(total > 1 ? $x := 1 : $y := 2; [$x, $y])", none),
        ("items.[$last, $last := price]", none),
        ("(items ~> |$|{'a': $x := 1}|; $x)", none),
        // The keys of an order-by that makes the tuples are evaluated before there are any, in
        // the frame around the path, one for each item; those of another, in each tuple's.
        ("(items^([$x, $x := price])#$i.[$x]; $x)", none),
        (
            "items^((function(){$x})())#$i.[$x := 1]",
            &[("W0204", "$x")],
        ),
        (
            "(items#$i^([$x, $x := price]).[$i]; $x)",
            &[("W0204", "$x"), ("W0204", "$x")],
        ),
        // An array constructor that starts a path is evaluated once, in the frame around it.
        ("([$x := 1]#$i.[$x]; $x)", none),
        ("([$x, $x := 1].($)#$i.[$x]; $x)", &[("W0204", "$x")]),
        // So is a block with such a path in it: what its tuples carry does not leave it.
        (
            "([1].[0]; items#$i.price).{'type': %.type, 'next': $i}",
            &[("W0204", "$i")],
        ),
        ("(1; items#$i.price).{'type': %.type, 'next': $i}", none),
        // The function is read before its arguments.
        ("($g := 1; $sum($sum := [1]); $sum('any', 2))", none),
        ("$tax($tax := 'bad')", &[("W0205", "$tax := 'bad'")]),
    ] {
        let expected: Vec<(String, String)> = (expected.iter())
            .map(|(c, s)| ((*c).to_owned(), (*s).to_owned()))
            .collect();
        assert_eq!(located(&svc, text), expected, "{text}");
    }
    // The message tells a name bound elsewhere from one that is not known at all.
    let message = |text: &str| svc.diagnostics(text)[0].message.clone();
    assert!(message("(($tmp := 1); $tmp)").ends_with("out of scope here"));
    assert!(message("(($fn := function(){1}); $fn())").ends_with("out of scope here"));
    assert!(message("($total := 1; $totl)").ends_with("did you mean `$total`?"));
}

/// A name assigned again after a function is defined, or in a part that may not be evaluated,
/// has a type no more: its body may run with either value (0.40 #60).
#[test]
fn a_name_that_may_be_assigned_again_has_no_type() {
    let svc = order_service();
    for (text, codes) in [
        (
            "($x := 'a'; $f := function(){$x + 1}; $x := 1; $f())",
            &[][..],
        ),
        ("($x := 'a'; $f := function(){$x + 1}; $f())", &["W0209"]),
        ("($x := 1; total > 1 ? $x := 'a' : 0; $x + 1)", &[]),
        ("($x := 1; total > 1 and ($x := 'a'); $x + 'b')", &["W0209"]),
        ("($x := 1; (total > 1 ? $x := 'a'); $x + 'b')", &["W0209"]),
        // Bound again inside a part that runs for each item, by an assignment or a position,
        // then assigned in a part of it that does too.
        ("items.[$x := 'a', $$.lines[[$x + 1, $x := 1]]]", &[]),
        ("items.[$x := 'a', $$.lines[[$x + 1]]]", &["W0209"]),
        ("items#$x[$$.lines[[$uppercase($x), $x := 'a']]]", &[]),
        ("items#$x[$$.lines[[$uppercase($x)]]]", &["W0205"]),
    ] {
        let found = diagnostic_codes(&svc, text);
        assert_eq!(found, codes, "{text}");
    }
}

/// `$f` is completed inside itself, and a function sees those of the block after it.
#[test]
fn completion_offers_what_a_function_sees_when_it_runs() {
    let svc = LanguageService::new(None);
    let variables = |marked: &str| {
        let mut found = labels(&svc, marked, Some(CompletionKind::Variable));
        found.retain(|l| !["$", "$$"].contains(&l.as_str()));
        found
    };
    assert_eq!(
        variables("($fact := function($n){$|}; $later := 1)"),
        ["$n", "$fact", "$later"]
    );
    assert_eq!(variables("($a := 1; $|; $later := 1)"), ["$a"]);
    assert_eq!(variables("(($a := 1); $b := 2; $|)"), ["$b"]);
}

/// `[]` is an array with no items, `[1..5]` one of numbers, and `#$i` numbers the items; so does
/// the second parameter of the callback of `$map` (0.40 #60).
#[test]
fn empty_arrays_ranges_and_positions_have_types() {
    use jlens_schema::JsonType::{Array, Integer};
    let svc = order_service();
    let found = |text: &str| located(&svc, text);
    let own = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter()
            .map(|(c, s)| (c.to_string(), s.to_string()))
            .collect()
    };
    for (text, expected) in [
        ("[] + 1", &[("W0209", "[]"), ("W0215", "[]")][..]),
        ("[] < 1", &[("W0207", "[]"), ("W0215", "[]")]),
        ("$uppercase([])", &[("W0205", "[]")]),
        ("$sum([])", &[]),
        ("$join([], ',')", &[]),
        ("items = []", &[]),
        ("items.price in []", &[("W0215", "items.price")]),
        ("$uppercase([1..5])", &[("W0205", "[1..5]")]),
        ("$sum([1..5])", &[]),
        ("$join([1..5])", &[("W0205", "[1..5]")]),
        ("[1..5].$uppercase($)", &[("W0205", "$")]),
        ("items#$i.($i = 'abc')", &[("W0210", "'abc'")]),
        ("items#$i.$uppercase($i)", &[("W0205", "$i")]),
        ("items[price > 1]#$i[$i = 'a']", &[("W0210", "'a'")]),
        ("items#$i[$i > 0].($i + 1)", &[]),
        (
            "$map(items, function($v, $i){$i & $uppercase($i)})",
            &[("W0205", "$i")],
        ),
        ("$filter(items, function($v, $i){$i > 0})", &[]),
    ] {
        assert_eq!(found(text), own(expected), "{text}");
    }
    assert!(
        svc.diagnostics("[] + 1")[0]
            .message
            .contains("an empty array")
    );
    for (text, types, undefined) in [
        ("[]", Some(vec![Array]), None),
        ("[1..5]", Some(vec![Array]), None),
        ("[1..$unknown]", Some(vec![Array]), None),
        ("[[]]", Some(vec![Array]), None),
        ("[1..5][0]", Some(vec![Integer]), Some("[0]")),
        ("$max([1..5])", Some(vec![Integer]), None),
        ("$max([5..1])", Some(vec![Integer]), Some("$max([5..1])")),
        (
            "$max([1..total])",
            Some(vec![Integer]),
            Some("$max([1..total])"),
        ),
        ("$sum([1..total])", Some(vec![Integer]), None),
    ] {
        let typed = svc.result_type(text);
        assert_eq!(typed.types, types, "{text}");
        let cause = typed.undefined.map(|s| &text[s.start..s.end]);
        assert_eq!(cause, undefined, "{text}");
    }
}

/// The values of a group-by are evaluated against the items of their group: one, or an array of
/// them, and so are the variables that the path binds for each (0.40 #60).
#[test]
fn the_values_of_a_group_may_be_of_several_items() {
    let svc = order_service();
    for (text, codes) in [
        // True for a group of two items at these prices.
        ("items{'k': price = [2, 3]}", &[][..]),
        ("items{type: $count($)}", &[]),
        ("items{type: $sum(price)}", &[]),
        ("items{type: $.(price * 2)}", &[]),
        ("items{type: $[0].price * 2}", &[]),
        ("items{type: price * 2}", &["W0215"]),
        ("items{type: {'p': price * 2}}", &["W0215"]),
        ("items{type: $uppercase(price)}", &["W0205"]),
        ("items{type: prce}", &["W0201"]),
        // A key is evaluated against each item.
        ("items{$string(price * 2): 1}", &[]),
        ("items@$i{$i.type: $i.price * 2}", &["W0215"]),
        ("items@$i{$i.type: $sum($i.price)}", &[]),
        ("items#$i{type: $i + 1}", &["W0215"]),
        ("items#$i{type: $min($i) + 1}", &[]),
        // One item makes one group, of itself.
        ("items[0]{type: price * 2}", &[]),
        ("$${status: total * 2}", &[]),
        ("{'t': total * 2}", &[]),
        ("items.{'t': price * 2}", &[]),
        // The context of a focus is that of the step.
        ("items@$i{type: 1}", &["W0201"]),
    ] {
        assert_eq!(diagnostic_codes(&svc, text), codes, "{text}");
    }
    // The items of a group are those of the rows, one level down.
    let svc = arrays_service();
    for (text, codes) in [
        ("grid{$string($count($)): $sum($)}", &[][..]),
        ("grid{$string($[0]): $uppercase($)}", &["W0205"]),
        ("grid.{'a': $ + 1}", &["W0215"]),
        ("grid^($[0]).($ + 1)", &["W0215"]),
    ] {
        assert_eq!(diagnostic_codes(&svc, text), codes, "{text}");
    }
}

/// The schema of orders whose items are grouped by `type`: `fee` may be missing, `tags` is an array
/// of each item.
fn group_service() -> LanguageService {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["items", "rate"],
        "properties": {
            "rate": {"type": "number"},
            "items": {"type": "array", "items": {
                "type": "object",
                "required": ["type", "price", "qty", "tags"],
                "properties": {
                    "type": {"type": "string"},
                    "price": {"type": "number"},
                    "qty": {"type": "number"},
                    "fee": {"type": "number"},
                    "tags": {"type": "array", "minItems": 1, "items": {"type": "number"}}
                }
            }}
        }
    }))
    .unwrap();
    LanguageService::new(Some(schema))
}

/// Orders of the schema of [`group_service`] whose items make one group: of one item, and of
/// several.
fn group_documents() -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let one = json!({"type": "x", "price": 2, "qty": 3, "fee": 1, "tags": [4, 1]});
    let other = json!({"type": "x", "price": 5, "qty": 1, "fee": 3, "tags": [2, 3]});
    let free = json!({"type": "x", "price": 4, "qty": 2, "tags": [5]});
    let order = |items: &[&serde_json::Value]| json!({"rate": 2, "items": items});
    (
        vec![order(&[&one]), order(&[&other]), order(&[&free])],
        vec![order(&[&one, &other]), order(&[&other, &free, &one])],
    )
}

/// What `text` gives over `document`, or the code of its error.
fn given(text: &str, document: &serde_json::Value) -> Result<Option<serde_json::Value>, String> {
    let expr = jlens_core::Expression::compile(text).unwrap();
    let options = jlens_core::Options::default();
    let bindings = jlens_core::Bindings::new();
    expr.evaluate_with(Some(document), &bindings, &options)
        .map_err(|e| e.code().to_string())
}

/// `W0215` in the values of a group-by tells the group as the cause, once for an operation, and a
/// hint that keeps its answer: an aggregate of each operand would change it (0.40 #60).
#[test]
fn the_operations_of_a_group_are_told_to_run_for_each_item() {
    let svc = group_service();
    let group = "may be several values, because the group may have several items";
    let total =
        |op: &str| format!("write `$.({op})` for each item, or `$sum($.({op}))` for their total");
    let one_of = |op: &str, value: &str| {
        format!("write `$.({op})` for each item, or compare one of them, such as `$max({value})`")
    };
    let step = |name: &str| format!("compute it for each item in a step, `${name}.(…)`");
    let whole = format!(
        "{}, with what reads the whole group in a variable before it",
        step("")
    );
    for (value, expected) in [
        (
            "price * 2",
            vec![("left side", "*", "price", total("price * 2"))],
        ),
        (
            "2 - price",
            vec![("right side", "-", "price", total("2 - price"))],
        ),
        ("-price", vec![("operand", "-", "price", total("-price"))]),
        (
            "price * qty",
            vec![("operands", "*", "price * qty", total("price * qty"))],
        ),
        // One warning for the operations around one another, but for one whose hint is not enough.
        (
            "price * qty + fee - 1",
            vec![("right side", "+", "fee", total("price * qty + fee"))],
        ),
        (
            "price * (1 - fee)",
            vec![("left side", "*", "price", total("price * (1 - fee)"))],
        ),
        (
            "{'a': price * 2, 'b': qty * 2}",
            vec![
                ("left side", "*", "price", total("price * 2")),
                ("left side", "*", "qty", total("qty * 2")),
            ],
        ),
        (
            "price > 2",
            vec![("left side", ">", "price", one_of("price > 2", "price"))],
        ),
        (
            "price > qty",
            vec![(
                "operands",
                ">",
                "price > qty",
                "write `$.(price > qty)` for each item".to_owned(),
            )],
        ),
        (
            "price in [1, 2]",
            vec![(
                "left side",
                "in",
                "price",
                "write `$.(price in [1, 2])` for each item".to_owned(),
            )],
        ),
        // The value is looked for among those of the group, as among those of a path.
        (
            "price = 2",
            vec![(
                "left side",
                "=",
                "price",
                "to look for the value among them, write `2 in price`".to_owned(),
            )],
        ),
        // In the step, `$sum` would read one item.
        (
            "price / $sum(price)",
            vec![("left side", "/", "price", whole.clone())],
        ),
        (
            "price * $[0].qty",
            vec![("left side", "*", "price", whole.clone())],
        ),
        (
            "($p := price; qty * ($p + 1))",
            vec![
                ("left side", "*", "qty", whole.clone()),
                ("left side", "+", "$p", step("p")),
            ],
        ),
        // A name keeps the values of the group in the step.
        (
            "($p := price; $p * 2)",
            vec![("left side", "*", "$p", step("p"))],
        ),
    ] {
        let text = format!("items{{type: {value}}}");
        let found: Vec<(String, String)> = (svc.diagnostics(&text).into_iter())
            .map(|d| {
                assert_eq!(d.code, "W0215", "{text}");
                (text[d.span.start..d.span.end].to_owned(), d.message)
            })
            .collect();
        let expected: Vec<(String, String)> = (expected.into_iter())
            .map(|(side, op, at, hint)| {
                (at.to_owned(), format!("The {side} of {op} {group}; {hint}"))
            })
            .collect();
        assert_eq!(found, expected, "{text}");
    }
    for (text, name) in [
        ("items@$i{$i.type: $i.price * $i.qty}", "i"),
        ("items#$n{type: $n + 1}", "n"),
    ] {
        let found = svc.diagnostics(text);
        assert_eq!(found.len(), 1, "{text}");
        assert!(
            found[0].message.ends_with(&step(name)),
            "{}",
            found[0].message
        );
    }
}

/// Where the result must be an integer, what surely has no fraction passes, and a number that may
/// have one may be an integer all the same (0.41 #17).
#[test]
fn a_result_is_compared_with_an_integer() {
    use jlens_schema::JsonType::{Integer, Number, String};
    use jlens_schema::ResultCheck::{Always, Maybe, Never};
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["qty", "price", "code", "size"],
        "properties": {
            "qty": {"type": "integer"},
            "price": {"type": "number"},
            "code": {"type": "string"},
            "size": {"type": ["string", "number", "null"]},
            "items": {"type": "array", "items": {"type": "object"}}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema)).with_result_type([Integer]);
    for (text, check, expected) in [
        ("$count(items)", Always, ""),
        ("3", Always, ""),
        ("qty * 2 - 1", Always, ""),
        ("$round(price) + $floor(qty / 2)", Always, ""),
        ("$length(code)", Always, ""),
        ("$sum([qty, 1])", Always, ""),
        ("price", Maybe, "W0213 a number with a fraction"),
        ("qty / 2", Maybe, "W0213 a number with a fraction"),
        ("2.5", Maybe, "W0213 a number with a fraction"),
        ("$round(price, 2)", Maybe, "W0213 a number with a fraction"),
        (
            "size",
            Maybe,
            "W0213 null or a number with a fraction or a string",
        ),
        ("code", Never, "W0212 a string"),
        ("qty > 1", Never, "W0212 a boolean"),
    ] {
        assert_eq!(svc.result_type(text).check(&[Integer]), check, "{text}");
        let found: Vec<_> = (svc.diagnostics(text).into_iter())
            .map(|d| format!("{} {}", d.code, d.message))
            .collect();
        let expected: Vec<_> = match expected.split_once(' ') {
            Some(("W0213", given)) => {
                vec![format!("W0213 The result may be {given}, not an integer")]
            }
            Some((_, given)) => {
                vec![format!("W0212 The result is {given}, never an integer")]
            }
            None => Vec::new(),
        };
        assert_eq!(found, expected, "{text}");
    }
    // Of a field that the schema does not have, nothing is told but that.
    assert_eq!(svc.result_type("nope + 1").types, Some(vec![Number]));
    assert_eq!(svc.result_type("$sum(nope)").types, Some(vec![Number]));
    // With a number, both pass.
    let svc = svc.with_result_type([Number]);
    for text in ["$count(items)", "qty / 2", "price"] {
        assert_eq!(svc.result_type(text).check(&[Number]), Always, "{text}");
        assert!(svc.diagnostics(text).is_empty(), "{text}");
    }
    assert_eq!(svc.result_type("size").check(&[Integer, String]), Maybe);
}

/// What a function applied in part is given is checked against the parameter in its place: the
/// call of what it gives fails (`T0410`), as that of the function does (0.41 #17).
#[test]
fn the_arguments_of_a_partial_application_are_checked() {
    let svc = order_service()
        .with_variable("free", None)
        .with_function(jlens_schema::FunctionDecl::new("net", "").signature("<n-n:n>"));
    let own = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter().map(|(c, t)| ((*c).into(), (*t).into())).collect()
    };
    for (text, expected) in [
        ("$round('a', ?)", &[("W0205", "'a'")][..]),
        ("$round(status, ?)", &[("W0205", "status")]),
        ("$round(?, 'a')", &[("W0205", "'a'")]),
        ("$substring(total, ?)", &[("W0205", "total")]),
        ("$join(?, total)", &[("W0205", "total")]),
        ("$net('a', ?)", &[("W0205", "'a'")]),
        ("$net(?, 'a')", &[("W0205", "'a'")]),
        ("$map([1], $round(status, ?))", &[("W0205", "status")]),
        ("total ~> $round('a', ?)", &[("W0205", "'a'")]),
        ("($f := $round('a', ?); $f(2))", &[("W0205", "'a'")]),
        // What fits, or is not known.
        ("$round(total, ?)", &[]),
        ("$round($free, ?)", &[]),
        ("$substring(?, 0, total)", &[]),
        ("$net(?, ?)", &[]),
        // The first argument is not the context of the call, where it is left out.
        ("status.$round(?, 2)", &[]),
        // After a parameter that takes several, the place of an argument is not known.
        ("$zip([1], ?, 'a')", &[]),
        ("$nope('a', ?)", &[("W0202", "$nope")]),
        ("$sum('a', ?)", &[("W0203", "$sum")]),
    ] {
        assert_eq!(located(&svc, text), own(expected), "{text}");
    }
}

/// The hint of a `W0215` names a function that takes the values: `$max` and `$sum` fail on those
/// that are not numbers (0.41 #17).
#[test]
fn a_hint_names_a_function_that_takes_the_values() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["days", "prices", "mixed", "flags"],
        "properties": {
            "days": {"type": "array", "items": {"type": "string", "format": "date"}},
            "prices": {"type": "array", "items": {"type": "number"}},
            "mixed": {"type": "array", "items": {"type": ["string", "number"]}},
            "flags": {"type": "array", "items": {"type": "boolean"}},
            "lines": {"type": "array", "items": {"type": "object", "properties": {
                "day": {"type": "string"}, "price": {"type": "number"}
            }}}
        }
    }))
    .unwrap();
    let svc = LanguageService::new(Some(schema));
    let filter = "test each one in a filter";
    let step = "compute each one inside a step";
    for (text, hint) in [
        (
            "days > '2026-01-01'",
            format!("compare one of them, such as `$sort(days)[-1]`, or {filter}"),
        ),
        (
            "lines.day > '2026-01-01'",
            format!("compare one of them, such as `$sort(lines.day)[-1]`, or {filter}"),
        ),
        (
            "prices > 1",
            format!("compare one of them, such as `$max(prices)`, or {filter}"),
        ),
        ("mixed > 1", filter.to_owned()),
        ("flags > 1", filter.to_owned()),
        (
            "prices + 1",
            "compute one of them, such as `$sum(prices)`, or each one inside a step".to_owned(),
        ),
        ("days + 1", step.to_owned()),
        ("mixed + 1", step.to_owned()),
        ("-mixed", step.to_owned()),
        (
            "lines{'k': day > '2026-01-01'}",
            "write `$.(day > '2026-01-01')` for each item, or compare one of them, such as \
             `$sort(day)[-1]`"
                .to_owned(),
        ),
        (
            "lines{'k': price > 1}",
            "write `$.(price > 1)` for each item, or compare one of them, such as `$max(price)`"
                .to_owned(),
        ),
    ] {
        let found = svc.diagnostics(text);
        let d = found.iter().find(|d| d.code == "W0215").expect(text);
        assert!(
            d.message.ends_with(&format!("; {hint}")),
            "{text}: {}",
            d.message
        );
    }
}

/// What makes an operand several values in a group of one item too is told as the cause.
#[test]
fn a_cause_beside_the_group_is_the_one_told() {
    let svc = group_service();
    let sum = |value: &str| {
        format!("compute one of them, such as `$sum({value})`, or each one inside a step")
    };
    for (value, side, reason) in [
        (
            "$.tags",
            "left side",
            "may be several values, because of tags",
        ),
        (
            "(rate > 1 ? price : $$.items.price)",
            "left side",
            "may be several values, because of items",
        ),
        ("[price]", "left side", "is an array, not a number"),
    ] {
        let text = format!("items{{type: {value} * 2}}");
        let found: Vec<String> = (svc.diagnostics(&text).into_iter())
            .filter(|d| d.code == "W0215")
            .map(|d| d.message)
            .collect();
        let expected = format!("The {side} of * {reason}; {}", sum(value));
        assert_eq!(found, [expected], "{text}");
    }
    // The items of the group are arrays.
    let found = arrays_service().diagnostics("grid{$string($[0]): $ + 1}");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(!found[0].message.contains("group"), "{}", found[0].message);
}

/// The step that the hint writes gives what the operation gives for a group of one item, and what
/// it gives for each item of a group of several; nothing is said of it then.
#[test]
fn the_rewrites_of_a_group_keep_the_answer_for_each_item() {
    let svc = group_service();
    let (one, several) = group_documents();
    let operands = [
        "price",
        "fee",
        "(qty)",
        "tags[0]",
        "$.price",
        "(fee ?? 1)",
        "-qty",
        "(qty + 1)",
        "(qty > 1 ? price : fee)",
        "$$.rate",
        "2",
    ];
    let mut checked = 0;
    for left in operands {
        for right in operands {
            for op in ["+", "-", "*", "/", "<", ">=", "in"] {
                let operation = match op {
                    "in" => format!("{left} in [{right}]"),
                    _ => format!("{left} {op} {right}"),
                };
                let text = format!("items{{type: {operation}}}");
                let found = svc.diagnostics(&text);
                let written = |start: &str| {
                    (found.iter().flat_map(|d| d.message.split('`')))
                        .find(|part| part.starts_with(start))
                        .map(str::to_owned)
                };
                let Some(step) = written("$.(") else {
                    // An operation of what no item gives, or of values that an operation inside
                    // it computes, which has its own warning.
                    assert!(found.is_empty(), "{text}: {found:?}");
                    continue;
                };
                // One warning, of the whole operation, but for what is not one operation: the
                // left side of `in` alone reads the group.
                if step != format!("$.({operation})") {
                    assert!(
                        found.iter().all(|d| d.message.contains("$.(")),
                        "{text}: {found:?}"
                    );
                    continue;
                }
                assert_eq!(found.len(), 1, "{text}: {found:?}");
                let rewritten = format!("items{{type: {step}}}");
                assert!(svc.diagnostics(&rewritten).is_empty(), "{rewritten}");
                for doc in &one {
                    let of = |e: &str| given(&format!("({e}).x"), doc);
                    assert_eq!(of(&text), of(&rewritten), "{text}, {doc}");
                }
                for doc in one.iter().chain(&several) {
                    let each = given(&format!("items.({operation})"), doc);
                    assert!(each.is_ok(), "{operation}, {doc}: {each:?}");
                    assert_eq!(
                        given(&format!("({rewritten}).x"), doc),
                        each,
                        "{text}, {doc}"
                    );
                    if let Some(sum) = written("$sum($.(") {
                        let total = given(&format!("$sum(items.({operation}))"), doc);
                        let sum = given(&format!("(items{{type: {sum}}}).x"), doc);
                        assert_eq!(sum, total, "{text}, {doc}");
                    }
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 1500, "{checked}");
}

/// The group is told as the cause exactly where the operand is one value for a group of one item,
/// and an array for one of several.
#[test]
fn a_group_is_the_cause_where_one_item_gives_one_value() {
    let svc = group_service();
    let (mut one, several) = group_documents();
    // A group of one item beside another group: the document has several items all the same.
    let mut two_groups = several[0].clone();
    two_groups["items"][1]["type"] = json!("y");
    one.push(two_groups);
    let mut of_group = 0;
    let mut of_items = 0;
    for operand in [
        "price",
        "fee",
        "tags",
        "tags[0]",
        "tags[$ > 1]",
        "$",
        "$.price",
        "$.tags",
        "$[0].price",
        "$[0].tags",
        "(price)",
        "(price; tags)",
        "(fee > 1 ? price : tags)",
        "(fee < 2 ? tags : price)",
        "(fee ?? price)",
        "(fee ?? tags)",
        "[price]",
        "price[]",
        "$append(price, 1)",
        "$distinct(price)",
        "$distinct(tags)",
        "$sort(tags)",
        "$$.items.price",
        "$.*",
        "**",
        "($p := price; $p)",
        "($p := tags; $p)",
        "$i.price",
        "$i.tags",
        "$i",
        "$n",
        "(price ~> $distinct())",
        "$sum(price)",
        "$count($)",
    ] {
        let grouped = |value: &str| format!("items@$i#$n.$i{{type: {value}}}");
        let arrays = |docs: &[serde_json::Value]| {
            docs.iter().any(|d| {
                let text = grouped(&format!("$type({operand}) = 'array'"));
                given(&format!("({text}).x"), d) == Ok(Some(json!(true)))
            })
        };
        let text = grouped(&format!("{operand} = 7"));
        let found = svc.diagnostics(&text);
        let of_equals = "The left side of = ";
        let found: Vec<_> = (found.iter())
            .filter(|d| d.message.starts_with(of_equals))
            .collect();
        let (alone, together) = (arrays(&one), arrays(&several));
        assert_eq!(!found.is_empty(), alone || together, "{text}: {found:?}");
        for d in found {
            assert_eq!(
                d.message.contains("because the group"),
                !alone,
                "{text}: {}",
                d.message
            );
            of_group += usize::from(!alone);
            of_items += usize::from(alone);
        }
    }
    assert!(of_group > 8 && of_items > 8, "{of_group}, {of_items}");
}

/// A context path gives the items of an array one level down, as a step does, and one that is not
/// written as a path is told, and gives a context of which nothing is known (0.40 #60).
#[test]
fn a_context_path_reads_the_items_a_step_reads() {
    use jlens_schema::JsonType::{Array, Number};
    let service = arrays_service();
    for (path, body) in [
        ("grid[]", "$ + 1"),
        ("grid", "$ + 1"),
        ("grid[]", "$[0] + 'a'"),
        ("grid[]", "$count($) = 'a'"),
        ("rows[]", "tags = 'a'"),
        ("rows[].tags[]", "$ + 1"),
        ("rows[].tags[]", "%.tags + 1"),
        ("rows[].tags[]", "%.%.bogus"),
    ] {
        let steps = path.replace("[]", "");
        let inside = format!("{steps}.({body})");
        let expected = diagnostic_codes(&service, &inside);
        assert!(!expected.is_empty(), "{inside}");
        let svc = service.clone().with_context_path(path);
        assert_eq!(diagnostic_codes(&svc, body), expected, "{body} in {path}");
    }
    let typed = |path: &str| {
        let svc = service.clone().with_context_path(path);
        svc.result_type("$").types
    };
    assert_eq!(typed("grid[]"), Some(vec![Array]));
    assert_eq!(typed("grid[][]"), Some(vec![Number]));

    for path in ["", "$", "[]", "grid", "$.grid[]", "`a.b`[].c"] {
        assert_eq!(LanguageService::check_context_path(path), Ok(()), "{path}");
    }
    for path in ["grid..x", "grid.", "`grid", "a`b"] {
        let error = LanguageService::check_context_path(path).unwrap_err();
        assert!(
            error.starts_with(&format!("`{path}` is not a path")),
            "{error}"
        );
        // Not the document: no field of the context is known, nor of a parent.
        let svc = service.clone().with_context_path(path);
        assert_eq!(
            diagnostic_codes(&svc, "bogus + %.%.bogus"),
            [""; 0],
            "{path}"
        );
        assert_eq!(diagnostic_codes(&svc, "$$.bogus"), ["W0201"], "{path}");
        assert_eq!(svc.result_type("grid").types, None, "{path}");
    }
}

/// The variables are offered from the nearest to the cursor outwards, each once: those that a
/// function sees though they are assigned after it are outside of it, and the ones that a
/// transform around it sees are outside of that one.
#[test]
fn variables_are_offered_from_the_nearest_outwards() {
    let svc = LanguageService::new(None);
    // The cursor is marked with `^`, as `|` writes a transform.
    let names = |marked: &str| {
        let items = svc.complete(&marked.replace('^', ""), marked.find('^').unwrap());
        let variables = items.items.iter();
        let variables = variables.filter(|i| i.kind == CompletionKind::Variable);
        let names: Vec<&str> = variables.map(|i| i.label.as_str()).collect();
        names.join(" ").replace(" $ $$", "")
    };
    for (marked, expected) in [
        ("($a := 1; $b := 2; $^)", "$b $a"),
        // Each name once, where it was bound last.
        ("($a := 1; $b := 2; $a := 3; $^)", "$a $b"),
        (
            "($a := 1; $f := function($v) { $^ }; $b := 2)",
            "$v $f $b $a",
        ),
        (
            "($a := 1; $f := function($v) { $map(a, function($w) { $^ }) }; $b := 2)",
            "$w $v $f $b $a",
        ),
        // One that `$map` calls at once does not see what is assigned after it.
        ("($map(a, function($v) { $^ }); $b := 2)", "$v"),
        // What the transform sees, a function in it does not see again.
        (
            "($t := |$|{'z': ($m := 1; $f := function($v) { $^ }; $n := 2)}|; $b := 1)",
            "$v $f $n $m $t $b",
        ),
        // But for a name bound again since.
        (
            "($t := |$|{'z': ($b := 1; $f := function($v) { $^ })}|; $b := 1)",
            "$v $f $b $t",
        ),
    ] {
        assert_eq!(names(marked), expected, "{marked}");
    }
}

/// A callback over an array of arrays is given arrays, which its items were taken for; and what
/// may be a function has no type to show (0.40 #59).
#[test]
fn callbacks_over_arrays_of_arrays_and_functions_among_values() {
    let svc = arrays_service();
    for (text, codes) in [
        ("$map(grid, function($r) { $r = [1] })", &[][..]),
        ("$filter(grid, function($r) { $r[0] > 1 })", &[]),
        ("$map(grid, function($r) { $r + 1 })", &["W0215"]),
        ("$map(prices, function($p) { $p + 1 })", &[]),
        ("$map(tags, function($t) { $t + 1 })", &["W0209"]),
        ("$sort(grid, function($a, $b) { $a[0] > $b[0] })", &[]),
    ] {
        assert_eq!(diagnostic_codes(&svc, text), codes, "{text}");
    }
    let shown = |text: &str| {
        svc.hover(text, text.rfind("$v").unwrap() + 1)
            .unwrap()
            .contents
    };
    assert_eq!(shown("($v := tags[0]; $v)"), "`$v`: string");
    assert_eq!(shown("($v := tags[0] ?? /s/; $v)"), "`$v`");
    assert_eq!(shown("($v := $uppercase ~> $count; $v)"), "`$v`");
}

#[test]
fn a_variable_declared_again_replaces_the_first() {
    // `x` and `$x` in a `jlens.json` are one name, and an evaluation keeps the last bound: the
    // service kept the first declared (0.40 #63).
    let schema = |field: &str| {
        let properties = json!({ field: {"type": "string"} });
        Schema::from_json_schema(&json!({"type": "object", "properties": properties,
            "additionalProperties": false}))
        .unwrap()
    };
    let service = LanguageService::new(None)
        .with_variable_schema("x", schema("a"))
        .with_variable_schema("x", schema("b"));
    let codes = |text: &str| -> Vec<String> {
        let found = service.diagnostics(text);
        found.iter().map(|d| d.code.to_string()).collect()
    };
    assert_eq!(codes("$x.b"), [""; 0]);
    assert_eq!(codes("$x.a"), ["W0201"]);
    let uses = |text: &str| {
        let uses = service.uses_of(&jlens_core::Expression::compile(text).unwrap());
        serde_json::to_value(uses).unwrap()["bindings"]["x"].clone()
    };
    assert_eq!(uses("$x.b")["b"]["types"], json!(["string"]));
    assert_eq!(uses("$x.a")["a"]["unknown"], json!(true));
    // A variable with no schema replaces one that has one.
    let service = service.with_variable("x", None);
    assert_eq!(service.diagnostics("$x.a").len(), 0);
}

/// Each of a few definitions may be an array of any of them, so that each level told all of them
/// again (five took seconds, and ten the memory): each is told once at each level, and an array
/// that would make the type long is `array` alone.
#[test]
fn arrays_of_any_definition_are_told_in_a_short_text() {
    let over =
        |schema: &Value| LanguageService::new(Some(Schema::from_json_schema(schema).unwrap()));
    let scalars = ["string", "number", "boolean", "null", "object"];
    for count in [2, 4, 40] {
        let any: Vec<Value> = (0..count)
            .map(|i| json!({"$ref": format!("#/$defs/d{i}")}))
            .collect();
        let array = |i: usize| {
            let own: Vec<&str> = (0..5)
                .filter(|bit| (i % 31 + 1) >> bit & 1 == 1)
                .map(|bit| scalars[bit])
                .collect();
            let of: Vec<Value> = any.iter().cloned().chain([json!({"type": own})]).collect();
            json!({"type": "array", "items": {"anyOf": of}})
        };
        let defs: serde_json::Map<String, Value> =
            (0..count).map(|i| (format!("d{i}"), array(i))).collect();
        let service = over(&json!({
            "type": "object", "properties": {"v": {"$ref": "#/$defs/d0"}}, "$defs": defs
        }));
        let listed = service.fields();
        let field = listed.iter().find(|f| f.path == "v").unwrap();
        let hover = service.hover("v", 1).unwrap().contents;
        let offered = service.complete("", 0).items;
        let offered = offered.iter().find(|item| item.label == "v").unwrap();
        for told in [
            &field.type_summary,
            &hover,
            offered.detail.as_ref().unwrap(),
        ] {
            assert!(
                told.contains("array<") && told.len() < 1_200,
                "{count}: {} bytes",
                told.len()
            );
        }
    }
    // One that holds itself is told as before, eight levels deep.
    let tree = over(&json!({
        "type": "object", "properties": {"v": {"$ref": "#/$defs/tree"}},
        "$defs": {"tree": {"type": ["array", "string"], "items": {"$ref": "#/$defs/tree"}}}
    }));
    let levels = (0..8).fold("string | array".to_owned(), |inner, _| {
        format!("string | array<{inner}>")
    });
    assert_eq!(tree.fields()[1].type_summary, levels);
    // An array that is told already is told once, though another of its length has no room.
    let array = |items: Value| json!({"types": ["array"], "items": items});
    let of = |names: &[&str]| json!({"types": [], "references": names});
    let field = |shape: Value| json!({"shape": shape, "required": false, "presence": 0.0});
    let schema = json!({
        "samples": 0,
        "root": {"types": ["object"], "fields": {
            "one": field(of(&["tree"])), "either": field(of(&["tree", "twin"]))
        }},
        "definitions": {
            "flags": array(json!({"types": ["boolean"]})),
            "names": array(json!({"types": ["string"]})),
            "tree": {
                "types": ["boolean", "number", "string", "array", "object"],
                "items": of(&["tree"]), "references": ["flags", "names"]
            },
            "twin": array(of(&["tree"]))
        }
    });
    let schema: Schema = serde_json::from_value(schema).unwrap();
    let told: Vec<String> = (schema.fields().into_iter())
        .filter(|field| ["one", "either"].contains(&field.path.as_str()))
        .map(|field| field.type_summary)
        .collect();
    assert!(told.len() == 2 && told[0].len() > 600);
    assert_eq!(told[0], told[1]);
}

/// What some of the values of a definition are is told of a field that may be `null` besides, where
/// the object that has it is itself one of some of the values.
#[test]
fn a_field_of_some_objects_tells_what_some_of_its_values_are() {
    let node = json!({ "$ref": "#/$defs/node" });
    let schema = json!({
        "type": "object",
        "properties": { "node": node },
        "$defs": { "node": { "anyOf": [
            { "type": "object", "properties": {
                "next": { "anyOf": [{ "type": "null" }, node] },
                "same": node,
            } },
            { "if": { "minLength": 1 }, "then": { "enum": ["A", "B"] } },
        ] } },
    });
    let service = LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()));
    for text in [
        "node = |",
        "node.same = |",
        "node.next = |",
        "node.next.next = |",
    ] {
        let values = labels(&service, text, Some(CompletionKind::Value));
        assert_eq!(values, [r#""A""#, r#""B""#], "{text}");
    }
}

/// `**` leads to what some of the values are of a value that only some of the objects are known to
/// have, as the path that names it does.
#[test]
fn every_value_below_has_what_some_of_the_values_are_at_any_depth() {
    let some = |then: Value| json!({ "if": { "minProperties": 1 }, "then": then });
    let object =
        |name: &str, value: Value| json!({ "type": "object", "properties": { name: value } });
    let inside = some(object("inside", json!({ "enum": ["A", "B"] })));
    let schema = object("outside", some(object("between", inside)));
    let service = LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()));
    for path in ["outside.between", "outside.*", "outside.**", "**"] {
        let fields = labels(&service, &format!("{path}.|"), Some(CompletionKind::Field));
        assert!(fields.contains(&"inside".to_owned()), "{path}: {fields:?}");
        let values = format!("{path}.inside = |");
        let values = labels(&service, &values, Some(CompletionKind::Value));
        assert_eq!(values, [r#""A""#, r#""B""#], "{path}");
    }
}
