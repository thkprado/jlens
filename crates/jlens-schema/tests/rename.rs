//! `LanguageService::rename`: the steps that read a renamed field, and only those, rewritten.

use std::collections::{BTreeMap, HashMap};

use jlens_core::Expression;
use jlens_schema::{FunctionDecl, LanguageService, ListedField, Schema, UnsureReason};

fn rename(text: &str, table: &[(&str, &str)]) -> (String, Vec<(String, String, UnsureReason)>) {
    rename_with(&LanguageService::new(None), text, table)
}

fn rename_with(
    service: &LanguageService,
    text: &str,
    table: &[(&str, &str)],
) -> (String, Vec<(String, String, UnsureReason)>) {
    let expression = Expression::compile(text).unwrap();
    let renamed = service.rename(&expression, table.iter().copied()).unwrap();
    // Each edit replaces a name as written.
    let mut rebuilt = text.to_owned();
    for edit in renamed.edits.iter().rev() {
        rebuilt.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    assert_eq!(rebuilt, renamed.text);
    Expression::compile(&renamed.text).expect("the rewritten text parses");
    let unsure = renamed
        .unsure
        .iter()
        .map(|u| {
            (
                text[u.span.start..u.span.end].to_owned(),
                u.path.clone(),
                u.reason,
            )
        })
        .collect();
    (renamed.text, unsure)
}

fn renamed(text: &str, table: &[(&str, &str)]) -> String {
    let (text, unsure) = rename(text, table);
    assert_eq!(unsure, [], "{text}");
    text
}

#[test]
fn steps_that_read_the_field_are_renamed() {
    let table = [("orders[].status", "orders[].state")];
    // A relative path in a predicate, and in a nested path.
    assert_eq!(
        renamed("orders[status = 'open'].total", &table),
        "orders[state = 'open'].total"
    );
    assert_eq!(renamed("orders.status", &table), "orders.state");
    assert_eq!(
        renamed("orders[$contains(status, 'x')]", &table),
        "orders[$contains(state, 'x')]"
    );
    // Another parent's field of the same name is left alone.
    assert_eq!(
        renamed("orders.status & invoice.status & status", &table),
        "orders.state & invoice.status & status"
    );
}

#[test]
fn a_parent_kept_in_a_variable() {
    let table = [("order.total", "order.amount")];
    assert_eq!(
        renamed("($o := order; $o.total * 2)", &table),
        "($o := order; $o.amount * 2)"
    );
    assert_eq!(
        renamed("order@$o.items.($o.total)", &table),
        "order@$o.items.($o.amount)"
    );
    assert_eq!(
        renamed(
            "$map(orders, function($o) { $o.total })",
            &[("orders[].total", "orders[].sum")]
        ),
        "$map(orders, function($o) { $o.sum })"
    );
    assert_eq!(
        renamed("lines.qty.%.sku", &[("lines[].sku", "lines[].code")]),
        "lines.qty.%.code"
    );
}

#[test]
fn a_renamed_parent_renames_its_steps_only() {
    let table = [("customer", "client"), ("customer.name", "client.name")];
    assert_eq!(
        renamed("customer.name & customer.address.city", &table),
        "client.name & client.address.city"
    );
    // The table may leave out the fields under a renamed parent.
    assert_eq!(
        renamed("customer.name", &[("customer", "client")]),
        "client.name"
    );
    assert_eq!(
        renamed(
            "customer.name",
            &[("customer", "client"), ("customer.name", "client.fullName")]
        ),
        "client.fullName"
    );
}

#[test]
fn names_are_written_as_jsonata_needs_them() {
    assert_eq!(
        renamed(
            "customer.`first name`",
            &[("customer.`first name`", "customer.givenName")]
        ),
        "customer.givenName"
    );
    assert_eq!(
        renamed(
            "customer.first",
            &[("customer.first", "customer.`first name`")]
        ),
        "customer.`first name`"
    );
    assert_eq!(renamed("a.b", &[("a.b", "a.and")]), "a.`and`");
    // Byte offsets past characters outside ASCII.
    assert_eq!(
        renamed(
            "'é' & `prénom` & nom",
            &[("prénom", "given"), ("nom", "família")]
        ),
        "'é' & given & família"
    );
    // A name that starts with `«` would open a template (found by the `rename` fuzz target);
    // one that holds a guillemet further on is read as a name, but quoted too, as completion
    // ends a name at a guillemet.
    assert_eq!(renamed("a", &[("a", "«a»")]), "`«a»`");
    assert_eq!(renamed("`«a»`", &[("«a»", "a«b»")]), "`a«b»`");
}

#[test]
fn templates_objects_and_blocks() {
    let table = [("customer.name", "customer.fullName")];
    assert_eq!(
        renamed("«Dear {customer.name},»", &table),
        "«Dear {customer.fullName},»"
    );
    assert_eq!(
        renamed("customer.{name: name}", &table),
        "customer.{fullName: fullName}"
    );
    assert_eq!(
        renamed("customer.{'name': name}", &table),
        "customer.{'name': fullName}"
    );
    assert_eq!(
        renamed("{'n': customer.name}.n", &table),
        "{'n': customer.fullName}.n"
    );
}

#[test]
fn sorts_groups_and_roots() {
    let table = [("orders[].status", "orders[].state")];
    assert_eq!(
        renamed("orders^(>status).total", &table),
        "orders^(>state).total"
    );
    assert_eq!(
        renamed("orders{status: $sum(total)}", &table),
        "orders{state: $sum(total)}"
    );
    assert_eq!(
        renamed("$.orders[0].status & $$.orders#$i[$i > 0].status", &table),
        "$.orders[0].state & $$.orders#$i[$i > 0].state"
    );
    assert_eq!(
        renamed("orders.(status = 'open' ? total : 0)", &table),
        "orders.(state = 'open' ? total : 0)"
    );
    // A transform takes its input whole.
    let (text, unsure) = rename("$ ~> | orders | {'status': 'x'} |", &table);
    assert_eq!(text, "$ ~> | orders | {'status': 'x'} |");
    assert_eq!(
        unsure,
        [("$".to_owned(), "$".to_owned(), UnsureReason::Whole)]
    );
}

#[test]
fn fields_named_as_data_are_listed() {
    use UnsureReason::*;
    let table = [("customer.vip", "customer.gold")];
    let unsure = |text: &str| rename(text, &table).1;
    assert_eq!(
        unsure("$lookup(customer, 'vip')"),
        [("'vip'".to_owned(), "customer.vip".to_owned(), String)]
    );
    assert_eq!(
        unsure("$keys(customer)"),
        [("customer".to_owned(), "customer".to_owned(), Whole)]
    );
    assert_eq!(
        unsure("customer.*"),
        [("*".to_owned(), "customer".to_owned(), Whole)]
    );
    assert_eq!(unsure("**.vip"), [("**".to_owned(), "$".to_owned(), Whole)]);
    assert_eq!(
        unsure("$sift(customer, function($v, $k) { $k = 'vip' })"),
        [("customer".to_owned(), "customer".to_owned(), Whole)]
    );
    // A function of the expression's own takes its argument whole.
    assert_eq!(
        unsure("($f := function($c) { $c.vip }; $f(customer))"),
        [("customer".to_owned(), "customer".to_owned(), Whole)]
    );
    // The value itself, or a field beside it, is not.
    assert_eq!(unsure("$string(customer.vip) & $string(customer.name)"), []);
    // The result of the expression is not listed.
    assert_eq!(rename("customer", &table), ("customer".to_owned(), vec![]));
    // `$eval` may read anything.
    assert_eq!(
        unsure("$eval('customer.vip')"),
        [("$eval('customer.vip')".to_owned(), "$".to_owned(), Lost)]
    );
}

#[test]
fn a_step_over_two_parents_is_listed() {
    let (text, unsure) = rename("(x ? a : b).name", &[("a.name", "a.title")]);
    assert_eq!(text, "(x ? a : b).name");
    assert_eq!(
        unsure,
        [("name".to_owned(), "a.name".to_owned(), UnsureReason::Mixed)]
    );
    // An object the expression builds keeps its names.
    let (_, unsure) = rename("(x ? a : {'name': 1}).name", &[("a.name", "a.title")]);
    assert_eq!(
        unsure,
        [("name".to_owned(), "a.name".to_owned(), UnsureReason::Mixed)]
    );
    let (_, unsure) = rename("$merge([a, {'name': 1}]).name", &[("a.name", "a.title")]);
    assert_eq!(
        unsure,
        [
            (
                "[a, {'name': 1}]".to_owned(),
                "a".to_owned(),
                UnsureReason::Whole
            ),
            ("name".to_owned(), "a.name".to_owned(), UnsureReason::Mixed)
        ]
    );
    // Renamed alike under both, the step is renamed.
    assert_eq!(
        renamed(
            "(x ? a : b).name",
            &[("a.name", "a.title"), ("b.name", "b.title")]
        ),
        "(x ? a : b).title"
    );
}

#[test]
fn declared_functions_read_their_arguments() {
    let service = LanguageService::new(None)
        .with_function(FunctionDecl::new("describe", "Describes a value"));
    let table = [("customer.vip", "customer.gold")];
    let (text, unsure) = rename_with(&service, "$describe(customer.vip) & customer.vip", &table);
    assert_eq!(text, "$describe(customer.gold) & customer.gold");
    assert_eq!(unsure, []);
    // A function not declared reads its context: the whole input.
    let (_, unsure) = rename("$other(customer.vip)", &table);
    assert_eq!(
        unsure,
        [("$other".to_owned(), "$".to_owned(), UnsureReason::Whole)]
    );
}

#[test]
fn variables_are_not_renamed() {
    assert_eq!(
        renamed("$customer.vip & vip", &[("vip", "gold")]),
        "$customer.vip & gold"
    );
}

#[test]
fn an_empty_table_gives_the_text_back() {
    let expression = Expression::compile("customer.name").unwrap();
    let service = LanguageService::new(None);
    let none: [(&str, &str); 0] = [];
    let renamed = service.rename(&expression, none).unwrap();
    assert_eq!(renamed.text, "customer.name");
    assert!(renamed.edits.is_empty() && renamed.unsure.is_empty());
    // Entries that keep every name change nothing either.
    let renamed = service
        .rename(
            &expression,
            [
                ("$", "$"),
                ("customer", "customer"),
                ("customer.name", "customer.name"),
            ],
        )
        .unwrap();
    assert_eq!(renamed.text, "customer.name");
}

#[test]
fn tables_that_are_not_renames_fail() {
    let service = LanguageService::new(None);
    let expression = Expression::compile("a.b").unwrap();
    for table in [
        vec![("a.b", "c.b")],
        vec![("a.b", "a.b.c")],
        vec![("a", "$")],
        vec![("a.b", "a.c"), ("a.b", "a.d")],
        vec![("a.b", "a.c"), ("a.d", "a.c")],
        vec![("a.b", "a.`c`d`")],
        vec![("a", "x"), ("a.b", "a.c")],
    ] {
        assert!(
            service.rename(&expression, table.clone()).is_err(),
            "{table:?}"
        );
    }
}

#[test]
fn json_form() {
    let service = LanguageService::new(None);
    let expression = Expression::compile("$keys(a) & a.b").unwrap();
    let renamed = service.rename(&expression, [("a.b", "a.c")]).unwrap();
    assert_eq!(
        serde_json::to_value(&renamed).unwrap(),
        serde_json::json!({
            "text": "$keys(a) & a.c",
            "edits": [{"span": {"start": 13, "end": 14}, "text": "c"}],
            "unsure": [{"span": {"start": 6, "end": 7}, "path": "a", "reason": "whole"}]
        })
    );
}

/// The table of the guides' recipe: each old path to the new one with the same key.
fn by_key(before: &LanguageService, after: &LanguageService) -> BTreeMap<String, String> {
    let key = |field: &ListedField| field.extensions.get("x-attribute-id").cloned();
    let new_paths: HashMap<_, _> = after
        .fields()
        .into_iter()
        .filter_map(|field| Some((key(&field)?.to_string(), field.path)))
        .collect();
    before
        .fields()
        .into_iter()
        .filter_map(|field| {
            Some((
                field.path.clone(),
                new_paths.get(&key(&field)?.to_string())?.clone(),
            ))
        })
        .collect()
}

/// The recipe's fourth step: what the expression uses that the version does not have.
fn unknown(service: &LanguageService, text: &str) -> Vec<String> {
    let uses = service.uses_of(&Expression::compile(text).unwrap());
    let input = uses.input.into_iter().flatten();
    input
        .filter(|(_, used)| used.unknown)
        .map(|(path, _)| path)
        .collect()
}

/// The example of the schema guide: a rule migrated to a new version of its schema.
#[test]
fn the_example_of_the_guides() -> Result<(), String> {
    let version = |lines: &str, qty: &str| {
        Schema::from_json_schema(&serde_json::json!({
            "type": "object",
            "properties": {
                lines: {"type": "array", "x-attribute-id": "L", "items": {
                    "type": "object", "properties": {
                        qty: {"type": "integer", "x-attribute-id": "Q"},
                        "price": {"type": "number", "x-attribute-id": "P"}}}},
                "status": {"type": "string", "x-attribute-id": "S"}
            }
        }))
    };
    let (old, new) = (version("lines", "qty")?, version("items", "quantity")?);
    let before = LanguageService::new(Some(old));
    let after = LanguageService::new(Some(new));
    let rule = Expression::compile("status = 'open' and $sum(lines.(qty * price)) > 100")
        .map_err(|e| e.to_string())?;
    // Was anything the rule uses changed? `lines` and `qty` are gone.
    let changes = before.uses_of(&rule).changes(&after.uses_of(&rule));
    assert!(changes.input.removed.contains_key("lines[].qty"));
    let renamed = before.rename(&rule, &by_key(&before, &after))?;
    assert_eq!(
        renamed.text,
        "status = 'open' and $sum(items.(quantity * price)) > 100"
    );
    assert!(renamed.unsure.is_empty());
    // The rewritten rule uses nothing the new version does not have.
    assert_eq!(unknown(&after, &renamed.text), [""; 0]);
    Ok(())
}

/// What the schema guide says under "Places that the table misses": `fields` does not list every
/// place of a field, `rename` says nothing of those left out, and which step of the recipe does.
#[test]
fn the_places_that_the_table_of_the_guides_misses() -> Result<(), String> {
    let services = |schema: fn(&str) -> serde_json::Value, old: &str, new: &str| {
        let service =
            |name| Schema::from_json_schema(&schema(name)).map(|s| LanguageService::new(Some(s)));
        Ok::<_, String>((service(old)?, service(new)?))
    };
    let tree = |name: &str| {
        serde_json::json!({"$ref": "#/$defs/Node", "$defs": {"Node": {
            "type": "object",
            "properties": {
                name: {"type": "string", "x-attribute-id": "N"},
                "sub": {"type": "array", "x-attribute-id": "S", "items": {"$ref": "#/$defs/Node"}}
            }
        }}})
    };
    let people = |login: &str| {
        serde_json::json!({
            "type": "object",
            "properties": {
                "owner": {"$ref": "#/$defs/User"},
                "byId": {"type": "object", "additionalProperties": {"$ref": "#/$defs/User"}}
            },
            "$defs": {"User": {"type": "object", "properties": {
                login: {"type": "string", "x-attribute-id": "L"}
            }}}
        })
    };
    let removed = |(before, after): &(LanguageService, LanguageService), text: &str| {
        let rule = Expression::compile(text).unwrap();
        let changes = before.uses_of(&rule).changes(&after.uses_of(&rule));
        changes.input.removed.into_keys().collect::<Vec<_>>()
    };

    for (schema, [old, new], place, [text, missed, right], whole) in [
        (
            tree as fn(&str) -> serde_json::Value,
            ["name", "title"],
            "sub[]",
            [
                "name & sub[0].name",
                "title & sub[0].name",
                "title & sub[0].title",
            ],
            &[("sub[]", "$keys(sub[0])", "sub")][..],
        ),
        (
            people,
            ["login", "email"],
            "byId.k1",
            [
                "owner.login & byId.k1.login",
                "owner.email & byId.k1.login",
                "owner.email & byId.k1.email",
            ],
            &[
                ("byId.*", "byId.*.login", "byId"),
                ("byId.*", "$each(byId, function($v) { $v.login })", "byId"),
            ],
        ),
    ] {
        let services = services(schema, old, new)?;
        let (before, after) = &services;
        let table = by_key(before, after);
        let with = |place: &str| {
            let mut table = table.clone();
            table.insert(format!("{place}.{old}"), format!("{place}.{new}"));
            table
        };
        let rename = |text: &str, table: &BTreeMap<String, String>| {
            let renamed = before.rename(&Expression::compile(text).unwrap(), table)?;
            let unsure = renamed.unsure.into_iter().map(|u| (u.reason, u.path));
            Ok::<_, String>((renamed.text, unsure.collect::<Vec<_>>()))
        };
        // The fourth step tells it, and an entry for the place is what was missing.
        assert_eq!(rename(text, &table)?, (missed.to_owned(), vec![]));
        assert_eq!(unknown(after, missed), [format!("{place}.{old}")]);
        assert_eq!(rename(text, &with(place))?, (right.to_owned(), vec![]));
        assert_eq!(unknown(after, right), [""; 0]);
        // Of a value read whole, the first step does, and then `unsure`.
        for &(place, text, value) in whole {
            assert_eq!(rename(text, &table)?, (text.to_owned(), vec![]));
            assert_eq!(unknown(after, text), [""; 0], "{text}");
            assert_eq!(removed(&services, text), [format!("{place}.{old}")]);
            let told = vec![(UnsureReason::Whole, value.to_owned())];
            assert_eq!(rename(text, &with(place))?, (text.to_owned(), told));
        }
    }

    // Of a definition that two places refer to, the keys are listed twice.
    let addresses = |street: &str| {
        serde_json::json!({
            "type": "object",
            "properties": {
                "billing": {"$ref": "#/$defs/Address"},
                "shipping": {"$ref": "#/$defs/Address"}
            },
            "$defs": {"Address": {"type": "object", "properties": {
                street: {"type": "string", "x-attribute-id": "A"}
            }}}
        })
    };
    let (before, after) = services(addresses, "street", "road")?;
    let rule = Expression::compile("billing.street = shipping.street").unwrap();
    let table = by_key(&before, &after);
    assert_eq!(table["billing.street"], "shipping.road");
    before.rename(&rule, &table).unwrap_err();
    let parents_matched = [
        ("billing.street", "billing.road"),
        ("shipping.street", "shipping.road"),
    ];
    let renamed = before.rename(&rule, parents_matched)?;
    assert_eq!(renamed.text, "billing.road = shipping.road");
    Ok(())
}

#[test]
fn backquotes_are_kept_where_the_name_would_run_on() {
    let table = [("a", "x")];
    // Without its backquotes, the name would run into the operator after it.
    assert_eq!(renamed("`a`and b", &table), "`x`and b");
    assert_eq!(renamed("`a`or(b)", &table), "`x`or(b)");
    assert_eq!(renamed("`a`in[1, 2]", &table), "`x`in[1, 2]");
    // Where an operator character or a space follows, they are not needed.
    assert_eq!(renamed("`a` and b", &table), "x and b");
    assert_eq!(renamed("`a`.b", &table), "x.b");
}

#[test]
fn a_step_written_as_a_string_is_renamed() {
    let table = [("customer.name", "customer.fullName")];
    assert_eq!(renamed("customer.\"name\"", &table), "customer.fullName");
    assert_eq!(
        renamed("customer.'name' & 'name'", &table),
        "customer.fullName & 'name'"
    );
}

/// The group of a path that ends before the step that binds `@$i` runs once, where `$i` is what
/// it was before: a variable of the expression, or one of the application's, which counts if
/// the service declares it (0.40 #74).
#[test]
fn a_label_is_a_variable_of_the_application_if_declared() {
    let table = [("orders[].items[].name", "orders[].items[].title")];
    let grouped = "orders.items@$i{'k': $i.name}";
    let by_index = "orders.items@$i#$n[$n < 9]{'k': $i.name}";
    for text in [grouped, by_index] {
        assert_eq!(renamed(text, &table), text.replace("$i.name", "$i.title"));
    }
    let mixed = [(
        "name".to_owned(),
        "orders[].items[].name".to_owned(),
        UnsureReason::Mixed,
    )];
    let declared = LanguageService::new(None).with_variable("i", None);
    let kept = |text: &str| (text.to_owned(), mixed.to_vec());
    assert_eq!(rename_with(&declared, grouped, &table), kept(grouped));
    let assigned = "($i := cfg; orders.items@$i{'k': $i.name})";
    assert_eq!(rename(assigned, &table), kept(assigned));
    // So is a variable that a branch assigns, or that a function reads before it is (0.40 #76).
    for text in [
        "(vip ? $i := orders.items; $i.name)",
        "($f := function() { $i.name }; $i := orders.items; $f())",
    ] {
        assert_eq!(renamed(text, &table), text.replace("$i.name", "$i.title"));
        assert_eq!(rename_with(&declared, text, &table), kept(text));
    }
    // Nothing runs outside where a key is read from the item, or for a tuple alone.
    for text in ["orders.items@$i{sku: $i.name}", "orders.items@$i.[$i.name]"] {
        let expected = (text.replace("$i.name", "$i.title"), vec![]);
        assert_eq!(rename_with(&declared, text, &table), expected);
    }
}

/// A name read before the expression binds it, a built-in's or a variable's of the application,
/// does not make the rename lose track of the fields (0.40 #78).
#[test]
fn a_name_read_before_it_is_bound_is_followed() {
    let table = [("items[].qty", "items[].quantity")];
    for (text, expected) in [
        (
            "($count := $count(items); $count > 3 ? items.qty : 0)",
            "($count := $count(items); $count > 3 ? items.quantity : 0)",
        ),
        (
            "($sum := $sum(items.qty); $sum / $count(items))",
            "($sum := $sum(items.quantity); $sum / $count(items))",
        ),
        (
            "($f := function($rate) { $rate * 2 }; items.($f(qty) * $rate.eu))",
            "($f := function($rate) { $rate * 2 }; items.($f(quantity) * $rate.eu))",
        ),
        (
            "($limit := $limit * 2; items[qty > $limit].name)",
            "($limit := $limit * 2; items[quantity > $limit].name)",
        ),
    ] {
        assert_eq!(renamed(text, &table), expected);
    }
}

#[test]
fn a_step_over_an_object_the_expression_builds_is_listed() {
    let table = [("a.name", "a.title")];
    let mixed = |text: &str| {
        let (out, unsure) = rename(text, &table);
        assert_eq!(out, text);
        assert!(
            unsure.iter().any(|(span, path, reason)| span == "name"
                && path == "a.name"
                && *reason == UnsureReason::Mixed),
            "{text}: {unsure:?}"
        );
    };
    mixed("(x ? a : items{kind: $count($)}).name");
    mixed("(x ? a : items.{kind: $count($)}).name");
    mixed("(x ? a : $clone(b)).name");
    mixed("(x ? a : $sift(b, function($v) { $v })).name");
    mixed("(x ? a : $spread(b)).name");
    mixed("(x ? a : $match('x', /x/)).name");
    mixed("(x ? a : ($ ~> |b|{'c': 1}|)).name");
    // The object that a transform updates, a copy.
    mixed("b ~> |$|{'c': (x ? $$.a : $).name}|");
    mixed("b ~> |$|{'c': 1}, (x ? $$.a : $).name|");
    mixed("b ~> |$[(x ? $$.a : $).name = 1]|{'c': 1}|");
    mixed("($f := function() { {'name': 1} }; (x ? a : $f())).name");
    mixed("(x ? a : b ~> $f).name");
    mixed("(x ? a : $lookup(b, k)).name");
    // A function that gives a string or a number builds no object.
    assert_eq!(
        renamed("(x ? a : $string(b)).name", &table),
        "(x ? a : $string(b)).title"
    );
}

#[test]
fn paths_with_stray_backquotes_or_dots_fail() {
    let service = LanguageService::new(None);
    let expression = Expression::compile("a.b").unwrap();
    for table in [
        vec![("a", "b`")],
        vec![("a", "```")],
        vec![("`a", "b")],
        vec![("a`b`", "c")],
        vec![("...a", "b")],
        vec![("a..b", "a.c")],
        vec![("a.", "b")],
    ] {
        assert!(
            service.rename(&expression, table.clone()).is_err(),
            "{table:?}"
        );
    }
    // `$.a`, `.a` and `$[].a` are paths.
    assert_eq!(renamed("a", &[("$.a", "b")]), "b");
    assert_eq!(renamed("a", &[(".a", "b")]), "b");
    assert_eq!(renamed("a", &[("$[].a", "$[].b")]), "b");
}

#[test]
fn reduce_starts_from_an_item_without_an_initial_value() {
    let table = [("items[].k", "items[].k_v2")];
    // The accumulator is the first item, then the object the body builds: `$a.k` and the
    // result's `k` read both.
    let (text, unsure) = rename(
        "$reduce(items, function($a, $v) { {'k': $a.k + $v.k} }).k",
        &table,
    );
    assert_eq!(
        text,
        "$reduce(items, function($a, $v) { {'k': $a.k + $v.k_v2} }).k"
    );
    let reasons: Vec<_> = unsure.iter().map(|u| (u.0.as_str(), u.2)).collect();
    assert_eq!(
        reasons,
        [("k", UnsureReason::Mixed), ("k", UnsureReason::Mixed)]
    );
    // So does an initial value that may be undefined.
    let (text, unsure) = rename(
        "$reduce(items, function($acc, $v) { $acc.k }, missing)",
        &table,
    );
    assert_eq!(
        text,
        "$reduce(items, function($acc, $v) { $acc.k }, missing)"
    );
    assert_eq!(unsure.len(), 1, "{unsure:?}");
    // An object written as the initial value keeps its names; the items are renamed.
    assert_eq!(
        renamed(
            "$reduce(items, function($acc, $v) { {'k': $acc.k + $v.k} }, {'k': 0}).k",
            &table
        ),
        "$reduce(items, function($acc, $v) { {'k': $acc.k + $v.k_v2} }, {'k': 0}).k"
    );
}

#[test]
fn a_called_field_renamed_function_is_no_lambda() {
    // `function(1)` and `` `function`(1) `` would define a lambda (`S0208` here).
    assert_eq!(renamed("foo(1)", &[("foo", "function")]), "(function)(1)");
    // The function may read its context, `a`, which is unsure.
    let (text, _) = rename(r#"a.foo /* c */ ($x){"k": 1}"#, &[("a.foo", "a.λ")]);
    assert_eq!(text, r#"a.(λ) /* c */ ($x){"k": 1}"#);
    // Not called, it is a name.
    assert_eq!(renamed("foo + 1", &[("foo", "function")]), "function + 1");
}

#[test]
fn a_step_written_as_a_string_is_renamed_whole() {
    for (text, table, expected) in [
        (r#"a."""#, ("a.``", "a.x"), "a.x"),
        ("a.''", ("a.``", "a.x"), "a.x"),
        (r#"a."\"""#, (r#"a.`"`"#, "a.x"), "a.x"),
        (r#"a."\"\"""#, (r#"a.`""`"#, "a.x"), "a.x"),
        (r#"a."b""#, ("a.b", "a.x"), "a.x"),
    ] {
        assert_eq!(renamed(text, &[table]), expected, "{text}");
    }
}

#[test]
fn a_context_path_leaves_the_table_of_the_compiled_expression() {
    // As `uses`, `rename` reads the expression as it is evaluated: a body evaluated inside
    // `items.( … )` is renamed with that prefix, and its edits are those inside the body.
    let service = LanguageService::new(None).with_context_path("items[]");
    let table = [("items[].price", "items[].unitPrice")];
    assert_eq!(renamed_with(&service, "price * qty", &table), "price * qty");
    let prefix = "items.(";
    let text = format!("{prefix}price * qty + $$.items[0].price)");
    let expression = Expression::compile(&text).unwrap();
    let renamed = service.rename(&expression, table).unwrap();
    let mut body = text[prefix.len()..text.len() - 1].to_owned();
    for edit in renamed.edits.iter().rev() {
        let span = edit.span.start - prefix.len()..edit.span.end - prefix.len();
        body.replace_range(span, &edit.text);
    }
    assert_eq!(body, "unitPrice * qty + $$.items[0].unitPrice");
}

fn renamed_with(service: &LanguageService, text: &str, table: &[(&str, &str)]) -> String {
    let (text, unsure) = rename_with(service, text, table);
    assert_eq!(unsure, [], "{text}");
    text
}
