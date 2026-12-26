//! Auditing: audit trees, explanations and event logs.

use jlens_core::audit::{
    AuditLevel, AuditNode, AuditOptions, AuditTree, CaptureLimits, JsonlTracer, OutcomeKind,
    explain,
};
use jlens_core::{Bindings, Expression, Options};
use serde_json::{Value, json};

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn order() -> Value {
    serde_json::from_str(&fixture("online-store-order.json")).unwrap()
}

fn audit(src: &str, input: &Value, options: AuditOptions) -> AuditTree {
    let expr = Expression::compile(src).unwrap();
    expr.evaluate_audited(Some(input), &Bindings::new(), &Options::default(), &options)
        .1
}

fn rule_audit(input: &Value) -> AuditTree {
    audit(
        &fixture("shipping-rule.jsonata"),
        input,
        AuditOptions::decisions(),
    )
}

/// The store order example from the guides: an order that qualifies.
#[test]
fn approved_order_explanation() {
    let tree = rule_audit(&order());
    insta::assert_snapshot!(explain(&tree).to_string());
}

/// An order below the minimum total: the explanation points at the failed check and shows
/// its business message.
#[test]
fn rejected_order_explanation() {
    let mut doc = order();
    doc["items"][1]["unitPrice"] = json!(5000);
    let tree = rule_audit(&doc);
    assert_eq!(
        tree.header.result.as_ref().unwrap()["action"],
        "REGULAR_FEE"
    );
    let explanation = explain(&tree);
    let failed: Vec<&str> = explanation
        .lines
        .iter()
        .filter(|l| l.passed == Some(false))
        .map(|l| l.text.as_str())
        .collect();
    assert!(
        failed
            .iter()
            .any(|t| t.starts_with("Minimum order grand total"))
    );
    insta::assert_snapshot!(explanation.to_string());
}

#[test]
fn audit_tree_json() {
    let tree = rule_audit(&order());
    insta::assert_json_snapshot!(tree, {
        ".header.timestamp" => "[timestamp]",
        ".header.durationMs" => "[duration]",
    });
}

#[test]
fn levels_control_what_is_recorded() {
    let src = "$sum(items[quantity > 1].(unitPrice * quantity))";
    let doc = order();
    let off = audit(
        src,
        &doc,
        AuditOptions {
            level: AuditLevel::Off,
            ..Default::default()
        },
    );
    let decisions = audit(src, &doc, AuditOptions::decisions());
    let full = audit(src, &doc, AuditOptions::full());
    assert!(off.root.is_none());
    assert_eq!(off.header.result, Some(json!(20000)));
    // Decisions: the root and the path that carries the filter statistics, no per-item nodes.
    assert_eq!(decisions.node_count, 2);
    let filter = &decisions.root.as_ref().unwrap().children[0].filters[0];
    assert_eq!((filter.tested, filter.passed), (3, 1));
    assert!(full.node_count > 10, "full: {}", full.node_count);
    assert!(full.root.unwrap().input.is_some());
}

/// 0.40 #24: a filter's statistics carry its predicate's `@id` beside its `label`, so the
/// default level answers an audit by id; its `source` drops the comments.
#[test]
fn a_filter_carries_its_annotation_id() {
    let src = r#"$exists(items[/** @label "dear" @id "prdd:1" */ (unitPrice > 30)])"#;
    let tree = audit(src, &order(), AuditOptions::decisions());
    let mut filters = Vec::new();
    let mut pending: Vec<&AuditNode> = tree.root.iter().collect();
    while let Some(node) = pending.pop() {
        filters.extend(&node.filters);
        pending.extend(&node.children);
    }
    let [filter] = filters[..] else {
        panic!("one filter: {filters:?}")
    };
    assert_eq!(filter.label.as_deref(), Some("dear"));
    assert_eq!(filter.check_id.as_deref(), Some("prdd:1"));
    assert_eq!(filter.source, "(unitPrice > 30)");
    let json = serde_json::to_value(filter).unwrap();
    assert_eq!(json["checkId"], "prdd:1");
}

#[test]
fn capture_limits_bound_the_audit() {
    let items: Vec<Value> = (0..100)
        .map(|i| json!({"n": i, "text": "x".repeat(50)}))
        .collect();
    let input = json!({"items": items});
    let options = AuditOptions {
        level: AuditLevel::Full,
        limits: CaptureLimits {
            max_items: 3,
            max_string: 10,
            max_nodes: 50,
            ..CaptureLimits::default()
        },
    };
    let tree = audit("items[n % 2 = 0].text", &input, options);
    assert!(tree.truncated);
    assert!(tree.node_count <= 50);
    let output = tree.root.unwrap().output.unwrap();
    let array = output.as_array().unwrap();
    assert_eq!(array.len(), 4);
    assert_eq!(array[0], json!("xxxxxxxxxx…"));
    assert_eq!(array[3], json!("… 47 more"));
    // Keys are cut as strings are (0.39 #43): of two cut alike, the first stays.
    let input = json!({"o": {"short": 1, "abcdefghijklmnop": 2, "abcdefghijkl": 3}});
    let tree = audit("o", &input, options);
    let output = tree.root.unwrap().output.unwrap();
    assert_eq!(output, json!({"short": 1, "abcdefghij…": 2}));
    // The count of fields left out never takes the place of a field kept with the key `…`,
    // which a `max_string` of 0 makes of every key.
    let input = json!({"o": {"…": 1, "b": 2, "c": 3, "d": 4}});
    let output = audit("o", &input, options).root.unwrap().output.unwrap();
    assert_eq!(output, json!({"…": 1, "b": 2, "c": 3}));
    let input = json!({"o": {"a": 1, "b": 2, "c": 3, "d": 4}});
    let zero = AuditOptions {
        limits: CaptureLimits {
            max_string: 0,
            ..options.limits
        },
        ..options
    };
    let output = audit("o", &input, zero).root.unwrap().output.unwrap();
    assert_eq!(output, json!({"…": 1}));
}

/// The nodes reached from the root, and the items their filters tested.
fn reached(tree: &AuditTree) -> (usize, usize) {
    let mut stack: Vec<_> = tree.root.iter().collect();
    let (mut nodes, mut tested) = (0, 0);
    while let Some(node) = stack.pop() {
        nodes += 1;
        tested += node.filters.iter().map(|f| f.tested).sum::<usize>();
        stack.extend(&node.children);
    }
    (nodes, tested)
}

#[test]
fn a_tree_cut_by_max_nodes_holds_the_nodes_it_counts() {
    let rule = fixture("shipping-rule.jsonata");
    let cases = [
        (rule.as_str(), order()),
        (
            "items[n > 1].(n * 2)",
            json!({"items": [{"n": 1}, {"n": 2}, {"n": 3}]}),
        ),
    ];
    for (src, input) in &cases {
        for level in [AuditLevel::Decisions, AuditLevel::Full] {
            let options = AuditOptions {
                level,
                ..AuditOptions::default()
            };
            let whole = audit(src, input, options);
            assert!(!whole.truncated);
            let (count, tested) = reached(&whole);
            assert_eq!(count, whole.node_count);
            for max_nodes in 0..whole.node_count + 3 {
                let options = AuditOptions {
                    level,
                    limits: CaptureLimits {
                        max_nodes,
                        ..CaptureLimits::default()
                    },
                };
                let cut = audit(src, input, options);
                let at = format!("{level:?}, max_nodes {max_nodes}, {src}");
                assert_eq!(reached(&cut), (cut.node_count, tested), "{at}");
                assert_eq!(cut.node_count, max_nodes.clamp(1, whole.node_count), "{at}");
                assert_eq!(cut.truncated, max_nodes.max(1) < whole.node_count, "{at}");
            }
        }
    }
}

#[test]
fn errors_are_audited() {
    let tree = audit("($x := 'a'; $x + 1)", &json!({}), AuditOptions::decisions());
    let error = tree.header.error.as_ref().unwrap();
    assert_eq!(error.code, "T2001");
    assert_eq!(tree.root.as_ref().unwrap().outcome, OutcomeKind::Error);
    assert!(explain(&tree).result.starts_with("error T2001"));
}

#[test]
fn short_circuits_and_branches_are_recorded() {
    let tree = audit(
        "a > 1 or b > 1 ? 'yes' : 'no'",
        &json!({"a": 5}),
        AuditOptions::decisions(),
    );
    let root = tree.root.unwrap();
    assert_eq!(root.branch, Some(jlens_core::audit::Branch::Then));
    let or = &root.children[0];
    assert_eq!(or.op.as_deref(), Some("or"));
    assert!(or.short_circuited);
}

#[test]
fn jsonl_events_are_balanced() {
    let expr = Expression::compile("items[type = 'electronic'].code").unwrap();
    let mut log = JsonlTracer::new(Vec::new(), CaptureLimits::default());
    let result = expr
        .evaluate_traced(
            Some(&order()),
            &Bindings::new(),
            &Options::default(),
            &mut log,
        )
        .unwrap();
    assert_eq!(result, Some(json!(["2", "3"])));
    let text = String::from_utf8(log.into_inner()).unwrap();
    let events: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let count = |e: &str| events.iter().filter(|v| v["event"] == e).count();
    assert_eq!(count("begin"), 1);
    assert_eq!(count("end"), 1);
    assert_eq!(count("enter"), count("exit"));
    assert_eq!(count("filter"), 3);
    assert_eq!(count("operands"), 3);
}

#[test]
fn audited_results_match_plain_evaluation() {
    let rule = Expression::compile(&fixture("shipping-rule.jsonata")).unwrap();
    let doc = order();
    let plain = rule.evaluate(Some(&doc), &Bindings::new()).unwrap();
    let (audited, _) = rule.evaluate_audited(
        Some(&doc),
        &Bindings::new(),
        &Options::default(),
        &AuditOptions::full(),
    );
    assert_eq!(audited.unwrap(), plain);
}

/// A function called by a host function (ADR 0011): its steps nest under the host call's node.
#[test]
fn host_callback_nests_under_the_call() {
    use jlens_core::HostFunction;
    let apply = HostFunction::new(2, |args, call| call.function(0).unwrap().call(&args[1..]));
    let bindings = Bindings::new().function("apply", apply);
    let expr = Expression::compile("$apply(function($x) { $x * 2 }, 21)").unwrap();
    let (result, tree) =
        expr.evaluate_audited(None, &bindings, &Options::default(), &AuditOptions::full());
    assert_eq!(result.unwrap(), Some(json!(42)));
    insta::assert_json_snapshot!(tree, {
        ".header.timestamp" => "[timestamp]",
        ".header.durationMs" => "[duration]",
    });
}

/// The header's timestamp is written as `Date.prototype.toISOString` writes it, for any year
/// of a JavaScript date: the default picture of `$now()` kept the year modulo 10,000, so the
/// year 10000 read as 0000 (0.38 #27).
#[test]
fn the_timestamp_is_an_instant_for_any_year() {
    let expr = Expression::compile("1").unwrap();
    for (now, timestamp) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
        (253_402_300_799_999, "9999-12-31T23:59:59.999Z"),
        (253_402_300_800_000, "+010000-01-01T00:00:00.000Z"),
        (8_640_000_000_000_000, "+275760-09-13T00:00:00.000Z"),
        (-62_167_219_200_000, "0000-01-01T00:00:00.000Z"),
        (-62_198_755_200_000, "-000001-01-01T00:00:00.000Z"),
        (-8_640_000_000_000_000, "-271821-04-20T00:00:00.000Z"),
    ] {
        let tree = expr
            .evaluate_audited(
                None,
                &Bindings::new(),
                &Options::default().now(now),
                &AuditOptions::decisions(),
            )
            .1;
        assert_eq!(tree.header.timestamp, timestamp, "{now}");
    }
}

/// Every recorded node, depth first.
fn nodes(tree: &AuditTree) -> Vec<&jlens_core::audit::AuditNode> {
    fn walk<'t>(
        n: &'t jlens_core::audit::AuditNode,
        out: &mut Vec<&'t jlens_core::audit::AuditNode>,
    ) {
        out.push(n);
        n.children.iter().for_each(|c| walk(c, out));
    }
    let mut out = Vec::new();
    if let Some(root) = &tree.root {
        walk(root, &mut out);
    }
    out
}

/// Each recorded node's source is the text its span marks in the expression.
fn assert_spans_are_the_expression(src: &str, tree: &AuditTree) {
    for n in nodes(tree) {
        let mut text = src[n.span.start..n.span.end].to_owned();
        while let Some(start) = text.find("/*") {
            let end = text[start..].find("*/").unwrap() + start + 2;
            text.replace_range(start..end, "");
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(n.source, text, "node {} of {src}", n.node);
    }
}

/// The nodes of a text given to `$eval`, and of the composition `~>` builds, are not the
/// expression's: their spans and ids, read in its source, named other nodes (`$eval('10 > 5')`
/// gave node 0 twice, one of them `"$eval("`), and the filters of both shared one key. They are
/// left out; the functions they call from the expression are recorded (0.39 #19).
#[test]
fn nodes_of_other_texts_are_left_out() {
    for src in [
        "$eval('10 > 5')",
        "$eval('[1, 2, 3][$ > 1]')[$ > 2]",
        "$eval('$f(2)', {}) ~> $string()",
        r#"($f := function($x){ /** @label "double" */ $x * 2 }; ($f ~> $f)(3))"#,
        r#"($ok := function($x){ /** @label "big" */ $x > 1 }; $eval('$ok(2) and $ok(3)'))"#,
    ] {
        for options in [AuditOptions::decisions(), AuditOptions::full()] {
            let tree = audit(src, &json!({}), options);
            assert_spans_are_the_expression(src, &tree);
            for n in nodes(&tree) {
                for f in &n.filters {
                    assert_eq!(f.source, "$ > 2", "{src}");
                }
            }
        }
    }
    let tree = audit("$eval('10 > 5')", &json!({}), AuditOptions::full());
    assert!(nodes(&tree).iter().all(|n| n.op.as_deref() != Some(">")));
    let src = r#"($f := function($x){ /** @label "double" */ $x * 2 }; ($f ~> $f)(3))"#;
    let tree = audit(src, &json!({}), AuditOptions::decisions());
    assert_eq!(tree.header.result, Some(json!(12)));
    let doubled: Vec<_> = nodes(&tree)
        .into_iter()
        .filter(|n| n.label.as_deref() == Some("double"))
        .map(|n| n.output.clone())
        .collect();
    assert_eq!(doubled, [Some(json!(6)), Some(json!(12))]);
    let src = r#"($ok := function($x){ /** @label "big" */ $x > 1 }; $eval('$ok(2) and $ok(3)'))"#;
    let tree = audit(src, &json!({}), AuditOptions::decisions());
    let big = nodes(&tree)
        .into_iter()
        .filter(|n| n.label.as_deref() == Some("big"))
        .count();
    assert_eq!(big, 2);
}

/// A call in tail position, which the trampoline makes, is recorded where it stands, with its
/// annotation and the value it has, the last call's: it was never entered, so its `@label`
/// was lost (0.39 #19).
#[test]
fn a_tail_call_keeps_its_label() {
    let src = r#"(
        $count := function($n) {
            $n <= 0 ? "done" : /** @label "again" */ $count($n - 1)
        };
        $count(3)
    )"#;
    let tree = audit(src, &json!({}), AuditOptions::decisions());
    assert_spans_are_the_expression(src, &tree);
    let again: Vec<_> = nodes(&tree)
        .into_iter()
        .filter(|n| n.label.as_deref() == Some("again"))
        .map(|n| n.output.clone())
        .collect();
    assert_eq!(again, vec![Some(json!("done")); 3]);
    assert_eq!(
        explain(&tree)
            .lines
            .iter()
            .filter(|l| l.text.starts_with("again — "))
            .count(),
        3
    );
    // Each tail call nests in the one before, so a deep recursion is cut at the tree's depth.
    let deep = src.replace("$count(3)", "$count(20000)");
    let expr = Expression::compile(&deep).unwrap();
    let (result, tree) = expr.evaluate_audited(
        None,
        &Bindings::new(),
        &Options::default(),
        &AuditOptions::decisions(),
    );
    assert_eq!(result.unwrap(), Some(json!("done")));
    assert!(tree.truncated);
    assert_eq!(tree.header.result, Some(json!("done")));
    serde_json::to_string(&tree).unwrap();
}

/// `explain` shows the operand that decided an `and` or an `or` as `$boolean` takes it, a
/// boolean or not: `items and …` with `items: []` explained nothing (0.39 #19).
#[test]
fn explain_shows_a_decisive_operand_that_is_not_a_boolean() {
    for (src, input, line) in [
        (
            "items and total > 1",
            json!({"items": [], "total": 2}),
            "✘ items → []",
        ),
        (
            "total > 1 and items",
            json!({"items": [], "total": 2}),
            "✘ items → []",
        ),
        (
            "items or total > 1",
            json!({"items": [1], "total": 0}),
            "✔ items → [1]",
        ),
        (
            "total > 1 or name",
            json!({"name": "x", "total": 0}),
            "✔ name → \"x\"",
        ),
        (
            "total > 1 and (name or items)",
            json!({"name": "", "items": 0, "total": 2}),
            "✘ items → 0",
        ),
    ] {
        let text = explain(&audit(src, &input, AuditOptions::decisions())).to_string();
        assert!(
            text.lines().any(|l| l.trim_start() == line),
            "{src}:\n{text}"
        );
    }
    // The operand that did not decide is not shown.
    let text = explain(&audit(
        "total > 1 and items",
        &json!({"items": [], "total": 2}),
        AuditOptions::decisions(),
    ))
    .to_string();
    assert!(!text.contains("total > 1"), "{text}");
}

/// An annotated operand that is no boolean takes the mark of the result it decided and, when it
/// failed, its `@message`, on one line: it was shown with `•` and no message, and a bare field,
/// whose annotation is on its step, on a second line below its own (0.40 #58).
#[test]
fn explain_marks_an_annotated_operand_that_is_not_a_boolean() {
    let note = r#"/** @label "Has customer" @message "Customer is required" */"#;
    let input = json!({"customer": null, "name": "x", "items": [], "o": {"c": ""}, "total": 250});
    // `~` stands for the annotation; the lines expected below `result: …`.
    for (src, lines) in [
        (
            "~ customer and total > 100",
            "✘ Has customer — customer → null\n    Customer is required",
        ),
        (
            "~ (customer) and total > 100",
            "✘ Has customer — (customer) → null\n    Customer is required",
        ),
        (
            "~ o.c and total > 100",
            "✘ Has customer — o.c → \"\"\n    Customer is required",
        ),
        (
            "~ $count(items) and total > 100",
            "✘ Has customer — $count(items) → 0\n    Customer is required",
        ),
        (
            "~ missing or items",
            "✘ Has customer — missing → undefined\n    Customer is required\n✘ items → []",
        ),
        (
            "~ customer[] and total > 100",
            "✘ Has customer — customer[] → [null]\n    Customer is required",
        ),
        ("~ name or total > 1000", "✔ Has customer — name → \"x\""),
        (
            "total > 100 and ~ name",
            "✔ total > 100 → true (250 > 100)\n✔ Has customer — name → \"x\"",
        ),
        // The annotated part gave a parenthesised operand its value.
        (
            "(~ customer) and total > 100",
            "✘ ( customer) → null\n  ✘ Has customer — customer → null\n      Customer is required",
        ),
        (
            "(total > 1 ? ~ customer : 1) and total > 100",
            "✘ (total > 1 ? customer : 1) → null\n\
             \x20 ✘ total > 1 ? customer : 1 → null [then]\n\
             \x20   ✔ total > 1 → true (250 > 1)\n\
             \x20   ✘ Has customer — customer → null\n\
             \x20       Customer is required",
        ),
        // It did not: another part did, or the value is no operand's.
        (
            "(~ name; customer) and total > 100",
            "✘ ( name; customer) → null\n  • Has customer — name → \"x\"",
        ),
        ("~ customer", "• Has customer — customer → null"),
        (
            "~ customer ? 1 : 2",
            "• customer ? 1 : 2 → 2 [else]\n  • Has customer — customer → null",
        ),
    ] {
        let src = src.replace('~', note);
        for options in [AuditOptions::decisions(), AuditOptions::full()] {
            let explanation = explain(&audit(&src, &input, options));
            let text = explanation.to_string();
            let (_, text) = text.split_once('\n').unwrap();
            assert_eq!(text.trim_end(), lines, "{src}");
        }
    }
    // The line of a field is about the node that carries its annotation, as the tree has it.
    let tree = audit(
        &format!("{note} customer and total > 100"),
        &input,
        AuditOptions::decisions(),
    );
    let labelled = nodes(&tree).into_iter().find(|n| n.label.is_some());
    assert_eq!(explain(&tree).lines[0].node, labelled.unwrap().node);
}

/// The text of a node is cut from the expression's, read once: made from the node's own source,
/// it read a text of 1 MB again at each of the 250 parentheses around it (28 ms, 301 ms audited
/// at `FULL`; 0.40 #58). A `/*` in a string is no comment: it cut the text.
#[test]
fn the_text_of_nested_nodes_is_read_once() {
    let long = "a".repeat(1 << 20);
    let src = format!("{}\"{long}\"{}", "(".repeat(240), ")".repeat(240));
    let tree = audit(&src, &json!({}), AuditOptions::full());
    assert_eq!(tree.node_count, 241);
    for (depth, n) in nodes(&tree).into_iter().enumerate() {
        let shown = format!("{}\"{long}", "(".repeat(240 - depth));
        assert_eq!(n.source, format!("{}…", &shown[..200]));
    }
    let src = r#"/* images */ type = "image/*" and /* large */ size > 1"#;
    let tree = audit(
        src,
        &json!({"type": "image/*", "size": 2}),
        AuditOptions::decisions(),
    );
    let root = tree.root.unwrap();
    assert_eq!(root.source, r#"type = "image/*" and size > 1"#);
    assert_eq!(root.children[0].source, r#"type = "image/*""#);
}

/// The tree of an audit that takes time proportional to the evaluation's own, and gives what it
/// gives: 30 times it and 2 s more leave room for a debug build, where the audit alone takes 15
/// times, and what is quadratic took 300 or more. Both are timed in each of three tries, as a
/// machine busy with other tests may slow one alone: an audit that takes 1 s took 6 (0.40 #81).
fn audited_in_linear_time(
    expr: &Expression,
    options: &Options,
    audit: &AuditOptions,
) -> (serde_json::Value, AuditTree) {
    let bindings = Bindings::new();
    let mut tries = 1;
    loop {
        let started = std::time::Instant::now();
        let plain = expr.evaluate_with(None, &bindings, options).unwrap();
        let plain_time = started.elapsed();
        let started = std::time::Instant::now();
        let (result, tree) = expr.evaluate_audited(None, &bindings, options, audit);
        let audited_time = started.elapsed();
        let level = audit.level;
        eprintln!("plain {plain_time:?}, {level:?} {audited_time:?}, try {tries}");
        assert_eq!(result.unwrap(), plain);
        if audited_time < plain_time * 30 + std::time::Duration::from_secs(2) {
            return (plain.unwrap(), tree);
        }
        assert!(
            tries < 3,
            "{audited_time:?}, where alone it takes {plain_time:?}"
        );
        tries += 1;
    }
}

/// A recursion that builds a string is audited in time proportional to its own: each node it
/// left captured the string, reading a rope down to its first characters, when only the
/// recorded nodes need it, and each level past the tree's depth moved the nodes recorded below
/// it to its parent (20,000 levels: 68 ms, 20.5 s audited; 95 ms now) (0.39 #19).
#[test]
fn a_deep_recursion_is_audited_in_linear_time() {
    let src = r#"(
        $build := function($n) { $n = 0 ? "" : $build($n - 1) & "x" };
        $build(20000) ~> $length()
    )"#;
    let expr = Expression::compile(src).unwrap();
    let options = Options::default().max_depth(1_000_000);
    for audit in [AuditOptions::decisions(), AuditOptions::full()] {
        let (result, tree) = audited_in_linear_time(&expr, &options, &audit);
        assert_eq!(result, json!(20000));
        assert_eq!(tree.header.result, Some(result));
        assert!(tree.truncated);
    }
}

/// A loop that appends blocks to a string is audited in time proportional to its own: each
/// string it captured walked down every block before it to read its first characters, the
/// next string holding the previous one on its left (32,000 blocks: 14 ms, 16.9 s audited in
/// full; 130 ms now) (0.39 #43).
#[test]
fn a_loop_that_appends_to_a_string_is_audited_in_linear_time() {
    let src = r#"(
        $block := $join([1..32].("abcdefgh"));
        $reduce([1..32000], function($s, $i) { $s & $block }, "") ~> $length()
    )"#;
    let expr = Expression::compile(src).unwrap();
    // Every node recorded: past the limit, nodes are no longer captured.
    let limits = CaptureLimits {
        max_nodes: 1_000_000,
        ..CaptureLimits::default()
    };
    for level in [AuditLevel::Decisions, AuditLevel::Full] {
        let audit = AuditOptions { level, limits };
        let (result, tree) = audited_in_linear_time(&expr, &Options::default(), &audit);
        assert_eq!(result, json!(32000 * 256));
        assert_eq!(tree.header.result, Some(result));
    }
}

/// Every filter's statistics in the tree, depth first.
fn filters(tree: &AuditTree) -> Vec<&jlens_core::audit::FilterAudit> {
    nodes(tree).into_iter().flat_map(|n| &n.filters).collect()
}

/// 0.40 #30: a predicate of one field keeps its annotation where the filter's statistics read
/// it: a bare name's annotation is on its step, so `items[/** … */ active]` had neither `label`
/// nor `checkId`, which `(active)` had.
#[test]
fn a_filter_of_one_field_carries_its_annotation() {
    let input = json!({"items": [{"active": true}, {"active": false}]});
    for src in [
        r#"items[/** @label "on" @id "act:1" */ active]"#,
        r#"items[/** @label "on" @id "act:1" */ (active)]"#,
    ] {
        for level in [AuditLevel::Decisions, AuditLevel::Full] {
            let tree = audit(
                src,
                &input,
                AuditOptions {
                    level,
                    ..Default::default()
                },
            );
            let [filter] = filters(&tree)[..] else {
                panic!("{src}: one filter: {:?}", filters(&tree))
            };
            assert_eq!(filter.label.as_deref(), Some("on"), "{src}");
            assert_eq!(filter.check_id.as_deref(), Some("act:1"), "{src}");
            assert_eq!((filter.tested, filter.passed), (2, 1), "{src}");
        }
    }
}

/// 0.40 #30: a filter over a tuple stream samples the items it rejects, not the tuples that
/// carry them (`{"@": …, "i": 0}`).
#[test]
fn a_filter_over_tuples_samples_its_items() {
    let input = json!({"items": [{"n": 1}, {"n": 2}, {"n": 3}]});
    for src in ["items#$i[$i > 0]", "items#$i[n > 1]", "items@$o[$o.n > 2]"] {
        let tree = audit(src, &input, AuditOptions::decisions());
        let [filter] = filters(&tree)[..] else {
            panic!("{src}: one filter: {:?}", filters(&tree))
        };
        assert_eq!(filter.tested, 3, "{src}");
        let expected = if src.starts_with("items@") {
            vec![json!({"n": 1}), json!({"n": 2})]
        } else {
            vec![json!({"n": 1})]
        };
        assert_eq!(filter.rejected, expected, "{src}");
    }
}

/// 0.40 #30: the right side of `~>` is entered and left as any node is, so its annotation is
/// recorded: a call there was made without it.
#[test]
fn the_right_side_of_a_chain_keeps_its_annotation() {
    let input = json!({"items": [1, 2, 3]});
    let src = r#"items ~> /** @label "how many" @id "cnt" */ $count() > 2"#;
    for level in [AuditLevel::Decisions, AuditLevel::Full] {
        let tree = audit(
            src,
            &input,
            AuditOptions {
                level,
                ..Default::default()
            },
        );
        assert_spans_are_the_expression(src, &tree);
        let labelled: Vec<_> = nodes(&tree)
            .into_iter()
            .filter(|n| n.label.as_deref() == Some("how many"))
            .collect();
        let [count] = labelled[..] else {
            panic!("{level:?}: one labelled node: {labelled:?}")
        };
        assert_eq!(count.check_id.as_deref(), Some("cnt"));
        assert_eq!(count.output, Some(json!(3)));
    }
}

/// 0.40 #30: at `FULL`, a filter inside another's predicate records its statistics on the node
/// that applies it, as one outside a predicate does; `DECISIONS` records nothing inside a
/// predicate.
#[test]
fn a_nested_filter_is_audited_in_full() {
    let input = json!({"orders": [
        {"lines": [{"q": 1}, {"q": 5}]},
        {"lines": [{"q": 2}]},
    ]});
    let src = "orders[$count(lines[q > 2]) > 0]";
    let tree = audit(src, &input, AuditOptions::full());
    let inner: Vec<_> = filters(&tree)
        .into_iter()
        .filter(|f| f.source == "q > 2")
        .collect();
    let tested: usize = inner.iter().map(|f| f.tested).sum();
    let passed: usize = inner.iter().map(|f| f.passed).sum();
    assert_eq!((tested, passed), (3, 1), "{inner:?}");
    let outer: Vec<_> = filters(&tree)
        .into_iter()
        .filter(|f| f.source != "q > 2")
        .collect();
    let [outer] = outer[..] else {
        panic!("one outer filter: {outer:?}")
    };
    assert_eq!((outer.tested, outer.passed), (2, 1));
    let tree = audit(src, &input, AuditOptions::decisions());
    assert_eq!(filters(&tree).len(), 1);
}
