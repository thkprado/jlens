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

/// 0.41 #18: an operand that is undefined is written `null`, as one that is `null` is, and
/// `undefinedOperands` tells them apart; read back, every `null` was undefined, so that the
/// explanation of a decision kept as JSON said of a field that was `null` that it was not there.
#[test]
fn null_and_undefined_stay_apart() {
    let input = json!({"a": null});
    for (src, operands, undefined, shown) in [
        (
            "a = null",
            json!([null, null]),
            Some([false, false]),
            "null = null",
        ),
        (
            "b = null",
            json!([null, null]),
            Some([true, false]),
            "undefined = null",
        ),
        (
            "a = b",
            json!([null, null]),
            Some([false, true]),
            "null = undefined",
        ),
        (
            "b = c",
            json!([null, null]),
            Some([true, true]),
            "undefined = undefined",
        ),
        ("1 = a", json!([1, null]), Some([false, false]), "1 = null"),
        (
            "b > 1",
            json!([null, 1]),
            Some([true, false]),
            "undefined > 1",
        ),
        ("1 = 2", json!([1, 2]), None, "1 = 2"),
    ] {
        for options in [AuditOptions::decisions(), AuditOptions::full()] {
            let tree = audit(src, &input, options);
            let text = serde_json::to_string(&tree).unwrap();
            let json: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(json["root"]["operands"], operands, "{src}");
            let expected = undefined.map_or(Value::Null, |undefined| json!(undefined));
            assert_eq!(json["root"]["undefinedOperands"], expected, "{src}");
            let explanation = explain(&tree).to_string();
            assert!(explanation.contains(&format!("({shown})")), "{explanation}");
            // Read back both ways, it is what was written.
            let read = serde_json::from_str::<AuditTree>(&text).unwrap();
            for read in [read, AuditTree::from_json(&text).unwrap()] {
                assert_eq!(serde_json::to_string(&read).unwrap(), text, "{src}");
                assert_eq!(explain(&read).to_string(), explanation, "{src}");
            }
        }
    }
    // A value that is `null` is itself, where one that is undefined is not written.
    for (src, null) in [("a", true), ("b", false)] {
        let text = serde_json::to_string(&audit(src, &Value::Null, AuditOptions::full())).unwrap();
        let undefined = AuditTree::from_json(&text).unwrap();
        assert_eq!(undefined.header.result, None, "{src} of null");
        assert_eq!(
            undefined.root.unwrap().input,
            Some(Value::Null),
            "{src} of null"
        );
        let text = serde_json::to_string(&audit(src, &input, AuditOptions::full())).unwrap();
        let read = AuditTree::from_json(&text).unwrap();
        assert_eq!(read.header.result, null.then_some(Value::Null), "{src}");
        assert_eq!(
            read.root.unwrap().output,
            null.then_some(Value::Null),
            "{src}"
        );
    }
}

/// An audit written before `undefinedOperands` reads as it did: its `null` operands undefined.
#[test]
fn an_audit_of_an_earlier_version_is_read() {
    // `b = null` over `{"a": null}` with an `@id`, as jlens 0.38 wrote it, before the header's steps.
    let text = r#"{"header":{"engine":"jlens-core 0.38.0","expressionHash":"1b69ee9a2d9a8d4f",
        "inputHash":"8e9b7fd6e6ea5b0c","timestamp":"2026-12-26T12:00:00.000Z","durationMs":0.02,
        "level":"decisions","result":false},"root":{"node":2,"kind":"binary","op":"=",
        "span":{"start":18,"end":26},"source":"b = null","checkId":"r:1","output":false,
        "outcome":"false","operands":[null,null],"filters":[{"node":5,"source":"x > 1","tested":2,
        "passed":1,"rejected":[{"x":0}]}],"children":[{"node":0,"kind":"path",
        "span":{"start":18,"end":19},"source":"b","outcome":"undefined"}]},"nodeCount":2,
        "truncated":false}"#;
    for tree in [AuditTree::from_json(text), serde_json::from_str(text)] {
        let tree = tree.unwrap();
        assert_eq!((tree.header.steps, tree.node_count), (0, 2));
        let root = tree.root.unwrap();
        assert_eq!(root.operands, Some([None, None]));
        assert_eq!(root.check_id.as_deref(), Some("r:1"));
        assert_eq!(root.filters[0].rejected, [json!({"x": 0})]);
        assert_eq!(root.children[0].outcome, OutcomeKind::Undefined);
    }
}

/// 0.41 #18: `serde_json::from_str` stops at 127 levels, which the audit of 64 conditions joined
/// by `and` passes; `AuditTree::from_json` reads whatever an audit holds.
#[test]
fn an_audit_of_many_conditions_is_read_back() {
    let joined = |term: &str, by: &str, n: usize| vec![term; n].join(by);
    let chain = |n: usize| format!("{} 0", "a = 0 ? 1 : ".repeat(n));
    let sources = [
        joined("a = 1", " and ", 200),
        joined("a = 0", " or ", 200),
        chain(100),
        "($f := function($n) { $n = 0 ? [] : [$f($n - 1)] }; $f(400))".to_owned(),
    ];
    for src in &sources {
        for level in [AuditLevel::Decisions, AuditLevel::Full] {
            let limits = CaptureLimits {
                max_depth: 1_000,
                ..CaptureLimits::default()
            };
            let tree = audit(src, &json!({"a": 1}), AuditOptions { level, limits });
            let text = serde_json::to_string(&tree).unwrap();
            assert!(serde_json::from_str::<AuditTree>(&text).is_err(), "{src}");
            let read = AuditTree::from_json(&text).unwrap();
            assert_eq!(serde_json::to_string(&read).unwrap(), text, "{src}");
            assert_eq!(explain(&read).to_string(), explain(&tree).to_string());
        }
    }
    // What is no audit is refused, and so is a tree deeper than jlens writes one.
    let text = serde_json::to_string(&audit("a = 1", &json!({}), AuditOptions::full())).unwrap();
    let whole: Value = serde_json::from_str(&text).unwrap();
    let refused = |path: &str, value: Value| {
        let mut json = whole.clone();
        *json.pointer_mut(path).unwrap() = value;
        let text = json.to_string();
        for read in [AuditTree::from_json(&text), serde_json::from_str(&text)] {
            assert!(read.is_err(), "{path} in {text}");
        }
    };
    refused("/header", json!([]));
    refused("/header/level", json!("some"));
    refused("/root", json!([1, "binary"]));
    refused("/root/kind", json!(null));
    refused("/root/operands", json!([1, 2, 3]));
    refused("/root/children", json!({}));
    refused("/root/children/0", json!({"node": 1}));
    refused("", json!([]));
    assert!(AuditTree::from_json(&format!("{text} 1")).is_err());
    let mut nested = whole.clone();
    for _ in 0..250 {
        let root = nested["root"].take();
        nested["root"] = json!({"node": 1, "kind": "block", "span": {"start": 0, "end": 1},
            "source": "", "outcome": "value", "children": [root]});
    }
    let error = AuditTree::from_json(&nested.to_string()).unwrap_err();
    assert!(error.to_string().contains("250 levels"), "{error}");
}

/// 0.41 #18: the text of a node says what the expression says: the white space in its literals is
/// kept, and a comment that alone separates two words leaves a space.
#[test]
fn the_text_of_a_node_says_what_the_expression_says() {
    let input = json!({"a  b": 2, "x": 1});
    for (src, line) in [
        (
            r#""a  b"  = "a b""#,
            r#"✘ "a  b" = "a b" → false ("a  b" = "a b")"#,
        ),
        ("`a  b`  = 2", "✔ `a  b` = 2 → true (2 = 2)"),
        ("x/* the total */in [1]", "✔ x in [1] → true (1 in [1])"),
        (
            "'a\n\tb' /* two\nlines */ = 1",
            r#"✘ 'a\n\tb' = 1 → false ("a\n\tb" = 1)"#,
        ),
    ] {
        let text = explain(&audit(src, &input, AuditOptions::decisions())).to_string();
        assert_eq!(text.lines().nth(1), Some(line), "{src}");
    }
}

/// 0.41 #18: a filter over a field that is not there tests no item, as one over an empty array:
/// `0 of 1 items passed` read as an item that failed.
#[test]
fn a_filter_of_a_missing_field_tests_nothing() {
    let input =
        json!({"orders": [{"b": 1}, {"lines": [{"total": 5}]}], "none": [], "one": {"total": 11}});
    for (src, tested, passed) in [
        ("order[total > 10]", 0, 0),
        ("none[total > 10]", 0, 0),
        ("orders.lines[total > 10]", 1, 0),
        ("one[total > 10]", 1, 1),
        ("order[$not(total > 10)]", 0, 0),
    ] {
        for options in [AuditOptions::decisions(), AuditOptions::full()] {
            let tree = audit(src, &input, options);
            let [filter] = filters(&tree)[..] else {
                panic!("{src}: one filter: {:?}", filters(&tree))
            };
            assert_eq!((filter.tested, filter.passed), (tested, passed), "{src}");
            assert_eq!(filter.rejected.len(), tested - passed, "{src}");
            let text = explain(&tree).to_string();
            let line = format!("{passed} of {tested} items passed");
            assert!(text.contains(&line), "{text}");
        }
    }
}

/// The events of an evaluation, as the log writes them.
fn events(src: &str, input: &Value) -> Vec<Value> {
    let expr = Expression::compile(src).unwrap();
    let mut log = JsonlTracer::new(Vec::new(), CaptureLimits::default());
    let _ = expr.evaluate_traced(Some(input), &Bindings::new(), &Options::default(), &mut log);
    let text = String::from_utf8(log.into_inner()).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// 0.41 #18: the log writes an undefined value `null`, and tells it from one that is `null`, as
/// the item that a filter over a field that is not there tests.
#[test]
fn the_log_tells_undefined_from_null() {
    let events_of = |src: &str, event: &str| -> Vec<Value> {
        let mut events = events(src, &json!({"a": null}));
        events.retain(|e| e["event"] == event);
        events
    };
    for (src, undefined) in [
        ("a = null", json!([false, false])),
        ("b = 1", json!([true, false])),
        ("1 = 2", Value::Null),
    ] {
        let [event] = &events_of(src, "operands")[..] else {
            panic!("{src}: one comparison")
        };
        assert_eq!(event["undefinedOperands"], undefined, "{src}: {event}");
        assert_eq!(event.get("lhs").is_some(), event.get("rhs").is_some());
    }
    for (src, undefined) in [("a", None), ("b", Some(true))] {
        let [end] = &events_of(src, "end")[..] else {
            panic!("{src}: one end")
        };
        let mark = end["outcome"].get("undefined").and_then(Value::as_bool);
        assert_eq!(
            (&end["outcome"]["value"], mark),
            (&Value::Null, undefined),
            "{src}"
        );
        let [bind] = &events_of(&format!("$x := {src}"), "bind")[..] else {
            panic!("{src}: one binding")
        };
        let mark = bind.get("undefined").and_then(Value::as_bool);
        assert_eq!((&bind["value"], mark), (&Value::Null, undefined), "{src}");
    }
    let filtered = events_of("b[c = 1]", "filter");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["undefined"], true);
    assert_eq!(events_of("a[$ = 1]", "filter")[0].get("undefined"), None);
}

/// An object of ten orders of ten lines of ten fields, one of them `long` characters long: a value
/// that the limits of each value cut by little or by nothing.
fn large(long: usize) -> Value {
    let field = "x".repeat(long);
    let line = |n: usize| {
        let mut line = json!({"product": field, "total": n});
        let fields = line.as_object_mut().unwrap();
        fields.extend((0..8).map(|f| (format!("field{f}"), json!(f))));
        line
    };
    let order = |n: usize| json!({"id": n, "lines": (0..10).map(line).collect::<Vec<_>>()});
    json!({"rate": 3, "orders": (0..10).map(order).collect::<Vec<_>>()})
}

/// The bytes of what a tree captured, as compact JSON text, and how many values and texts it is.
fn captured(tree: &AuditTree) -> (usize, usize) {
    let (mut bytes, mut count) = (0, 0);
    let mut add = |text: String| {
        bytes += text.len();
        count += 1;
    };
    for n in nodes(tree) {
        let operands = n.operands.iter().flatten().flatten();
        let rejected = n.filters.iter().flat_map(|f| &f.rejected);
        let values = n
            .input
            .iter()
            .chain(&n.output)
            .chain(operands)
            .chain(rejected);
        values.for_each(|value| add(jlens_core::format_json(value, false)));
        let error = n.error.as_ref().map(|e| &e.message);
        let texts = [&n.op, &n.label, &n.message, &n.check_id, &n.binding];
        let texts = texts.into_iter().flatten().chain(error);
        texts.cloned().for_each(&mut add);
        let filters = n.filters.iter().flat_map(|f| [&f.label, &f.check_id]);
        filters.flatten().cloned().for_each(&mut add);
    }
    (bytes, count)
}

/// 0.41 #18: what an audit captures is bounded as a whole. Each value was bounded alone, so that
/// an input of 284 KB compared 1,000 times took 2 GB and one of 60 KB, at `full`, 489 MB; and a
/// name, a label, a message or an error is copied for each node too.
#[test]
fn what_an_audit_captures_is_bounded_as_a_whole() {
    let input = large(200);
    let message = "m".repeat(100_000);
    let labelled = format!(r#"[1..500].(/** @message "{message}" @id "{message}" */ $ > 0)"#);
    let named = format!("[1..500].`{message}`");
    let failing = format!(
        "{}$error($pad('', 100000, 'e')){}",
        "(".repeat(200),
        ")".repeat(200)
    );
    for (src, level, max_captured) in [
        (
            "$count($map([1..400], function($i) { $$.orders = $i }))",
            AuditLevel::Decisions,
            None,
        ),
        (
            "$count($map([1..400], function($i) { $$.orders = $i }))",
            AuditLevel::Full,
            Some(100_000),
        ),
        (
            "orders.lines[total > $$.rate].product",
            AuditLevel::Full,
            Some(100_000),
        ),
        ("orders.lines.[total, product]", AuditLevel::Full, Some(0)),
        // A number of 24 characters counts them: 8 for each let 31 MB of JSON go past 8 MiB.
        (
            "($n := [1..10].[[1..10].[[1..10].(-1.2345678901234567e-300)]]; [1..200].($n = $))",
            AuditLevel::Decisions,
            Some(1_000_000),
        ),
        (labelled.as_str(), AuditLevel::Decisions, None),
        (named.as_str(), AuditLevel::Full, Some(1_000_000)),
        (failing.as_str(), AuditLevel::Decisions, Some(1_000_000)),
    ] {
        let mut limits = CaptureLimits::default();
        limits.max_captured = max_captured.unwrap_or(limits.max_captured);
        let tree = audit(src, &input, AuditOptions { level, limits });
        let (bytes, count) = captured(&tree);
        let start: String = src.chars().take(60).collect();
        assert!(tree.truncated, "{start}");
        // Past the limit, 256 bytes for each value and text, with the last one that began in them
        // and the counts of what is left out.
        let most = limits.max_captured + count * (2 * 256 + 100);
        assert!(
            bytes <= most,
            "{start}: {bytes} of {most} bytes, {count} values"
        );
        assert!(bytes > limits.max_captured / 2, "{start}: {bytes}");
        // The root, left last, still says what it gave.
        let root = tree.root.as_ref().unwrap();
        let gave = root.output.is_some() || root.error.is_some();
        assert!(gave || root.outcome == OutcomeKind::Undefined, "{start}");
        if let Some(error) = &tree.header.error {
            assert_eq!(error.message.len(), 100_000);
        }
        // Read back, it is the same, and its explanation is bounded with it.
        let text = serde_json::to_string(&tree).unwrap();
        let read = AuditTree::from_json(&text).unwrap();
        assert_eq!(serde_json::to_string(&read).unwrap(), text, "{start}");
    }
}

/// What is left of a value past the limit of the audit: its first items and fields, those that
/// begin in its first 256 bytes, and the count of the others, as `max_items` leaves them.
#[test]
fn a_value_past_the_limit_keeps_its_first_bytes() {
    let limits = |max_captured| CaptureLimits {
        max_captured,
        ..CaptureLimits::default()
    };
    let options = |max_captured| AuditOptions {
        level: AuditLevel::Decisions,
        limits: limits(max_captured),
    };
    let input = large(200);
    let output = audit("orders", &input, options(0)).root.unwrap().output;
    let product = "x".repeat(200);
    let line = json!({"product": product, "…": "9 more"});
    let order = json!({"id": 0, "lines": [line, "… 9 more"]});
    assert_eq!(output, Some(json!([order, "… 9 more"])));
    // Numbers, short texts and small records are whole, however little is left.
    for value in [
        json!(1.5),
        json!("x".repeat(200)),
        json!({"a": [1, null, true], "b": {}}),
    ] {
        let tree = audit("$", &value, options(0));
        assert_eq!(tree.root.unwrap().output, Some(value));
        assert!(!tree.truncated);
    }
    // A text is cut between two characters.
    let long = CaptureLimits {
        max_string: usize::MAX,
        ..limits(0)
    };
    let long = AuditOptions {
        limits: long,
        ..options(0)
    };
    let output = audit("$", &json!("é".repeat(1_000)), long)
        .root
        .unwrap()
        .output;
    assert_eq!(output, Some(json!(format!("{}…", "é".repeat(128)))));
    // The limit is the audit's: the first of these is whole.
    let tree = audit(
        "[orders = 1, orders = 1, orders = 1]",
        &input,
        options(40_000),
    );
    let sizes: Vec<usize> = nodes(&tree)
        .into_iter()
        .filter_map(|n| n.operands.as_ref()?[0].as_ref())
        .map(|value| jlens_core::format_json(value, false).len())
        .collect();
    assert_eq!(
        sizes[0],
        jlens_core::format_json(&input["orders"], false).len()
    );
    assert!(sizes[1] < 5_000 && sizes[2] < 1_000, "{sizes:?}");
    assert!(tree.truncated);
}

/// A limit that is not there has its default, as in options kept before `max_captured` was.
#[test]
fn capture_limits_are_read_with_their_defaults() {
    let read = |json: Value| serde_json::from_value::<CaptureLimits>(json).unwrap();
    let kept = json!({"maxItems": 1, "maxString": 2, "maxDepth": 3, "maxRejected": 4, "maxNodes": 5, "maxSource": 6});
    let limits = read(kept);
    assert_eq!((limits.max_items, limits.max_source), (1, 6));
    assert_eq!(limits.max_captured, 8 << 20);
    assert_eq!(read(json!({"maxCaptured": 5})).max_captured, 5);
    assert_eq!(read(json!({})).max_nodes, 10_000);
}

/// 0.41 #18: an explanation shows the first 8 MiB of a result, which the header of the audit has
/// whole: written whole in the explanation and again in its text, a result of 128 MB took a
/// WebAssembly module all the memory it can have.
#[test]
fn an_explanation_shows_the_start_of_a_long_result() {
    const SHOWN: usize = 8 << 20;
    let of = |length: usize| {
        audit(
            &format!("$pad('', {length}, 'é')"),
            &json!({}),
            AuditOptions::decisions(),
        )
    };
    let tree = of(SHOWN / 2 + 10);
    let explanation = explain(&tree);
    assert!(
        explanation.result.len() < SHOWN + 5,
        "{}",
        explanation.result.len()
    );
    assert!(explanation.result.ends_with("é…"));
    assert_eq!(
        tree.header.result.unwrap().as_str().unwrap().len(),
        SHOWN + 20
    );
    let whole = explain(&of(SHOWN / 2 - 1)).result;
    assert_eq!((whole.len(), whole.ends_with("é\"")), (SHOWN, true));
}
