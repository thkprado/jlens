//! The code of the Rust crate guide (`docs/src/guides/crate.md`), which includes the parts between
//! the `ANCHOR` comments. Keeping it here means every snippet of the guide compiles and runs.

use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[test]
fn quick_start() -> Result<()> {
    // ANCHOR: quick_start
    use jlens_core::{Bindings, Expression};
    use serde_json::json;

    let expr = Expression::compile("$sum(items[type = $kind].(price * qty))")?;
    let order = json!({"items": [
        {"type": "book", "price": 12.5, "qty": 2},
        {"type": "pen", "price": 1.5, "qty": 10}
    ]});
    let bindings = Bindings::new().var("kind", "book");
    let total = expr.evaluate(Some(&order), &bindings)?;
    assert_eq!(total, Some(json!(25)));
    // ANCHOR_END: quick_start
    Ok(())
}

#[test]
fn undefined_results() -> Result<()> {
    use jlens_core::{Bindings, Expression};
    use serde_json::json;
    // ANCHOR: undefined
    let expr = Expression::compile("customer.email")?;
    // No input document: `None`. A result of `None`: the expression produced nothing.
    assert_eq!(expr.evaluate(None, &Bindings::new())?, None);
    assert_eq!(
        expr.evaluate(Some(&json!({"customer": {}})), &Bindings::new())?,
        None
    );
    // ANCHOR_END: undefined
    Ok(())
}

#[test]
fn options() -> Result<()> {
    use jlens_core::{Bindings, Expression};
    // ANCHOR: options
    use jlens_core::Options;
    use std::time::Duration;

    let options = Options::new()
        .timeout(Duration::from_millis(100)) // D1012 when exceeded
        .max_depth(500); // D1011 when exceeded
    let runaway = Expression::compile("($f := function($n) { $f($n + 1) }; $f(0))")?;
    let err = runaway
        .evaluate_with(None, &Bindings::new(), &options)
        .unwrap_err();
    assert_eq!(err.code(), "D1012");

    // The same budget stops the same evaluation everywhere: U1006 when spent.
    let loops = Expression::compile("$sum($map([1..100], function($i) { $i * 2 }))")?;
    let err = loops
        .evaluate_with(None, &Bindings::new(), &options.clone().max_steps(400))
        .unwrap_err();
    assert_eq!(err.code(), "U1006");
    // ANCHOR_END: options

    // An audit reports the steps an evaluation takes, which the budget then allows.
    let (_, audit) = loops.evaluate_audited(
        None,
        &Bindings::new(),
        &options,
        &jlens_core::audit::AuditOptions::decisions(),
    );
    let within = options.max_steps(audit.header.steps);
    assert!(loops.evaluate_with(None, &Bindings::new(), &within).is_ok());
    Ok(())
}

#[test]
fn cancel() -> Result<()> {
    use jlens_core::{Bindings, Expression, Options};
    // ANCHOR: cancel
    use jlens_core::CancelToken;
    use std::{thread, time::Duration};

    let token = CancelToken::new();
    let options = Options::new().cancel_token(token.clone());
    let forever = Expression::compile("($loop := function() { $loop() }; $loop())")?;
    let worker = thread::spawn(move || forever.evaluate_with(None, &Bindings::new(), &options));
    thread::sleep(Duration::from_millis(50));
    token.cancel(); // from any thread that holds a clone
    let err = worker.join().unwrap().unwrap_err();
    assert_eq!(err.code(), "U1003");
    // ANCHOR_END: cancel
    Ok(())
}

#[test]
fn reproducible() -> Result<()> {
    use jlens_core::{Bindings, Expression, Options};
    use serde_json::json;
    // ANCHOR: reproducible
    let options = Options::new()
        .now(1_700_000_000_000) // $now(), $millis()
        .seed(42); // $random(), $shuffle()
    let expr = Expression::compile("{'at': $now(), 'order': $shuffle([1, 2, 3, 4, 5])}")?;
    let bindings = Bindings::new();
    let first = expr.evaluate_with(None, &bindings, &options)?.unwrap();
    assert_eq!(first["at"], json!("2023-11-14T22:13:20.000Z"));
    // Same expression, input and options: the same result.
    assert_eq!(expr.evaluate_with(None, &bindings, &options)?, Some(first));
    // ANCHOR_END: reproducible
    Ok(())
}

#[test]
fn errors() {
    use jlens_core::{Bindings, Expression};
    use serde_json::json;
    // ANCHOR: errors
    let err = Expression::compile("Account.Order[0;]").unwrap_err();
    assert_eq!(err.code(), "S0202");
    assert_eq!(err.message(), r#"Expected "]", got ";""#);
    assert_eq!(err.position(), Some(16)); // UTF-16 offset, as in jsonata-js
    let span = err.span().unwrap(); // byte range of the offending token
    assert_eq!((span.start, span.end), (15, 16));
    assert_eq!(err.token().as_deref(), Some(";"));

    let expr = Expression::compile("name + 1").unwrap();
    let err = expr
        .evaluate(Some(&json!({"name": "x"})), &Bindings::new())
        .unwrap_err();
    assert_eq!(err.code(), "T2001");
    assert_eq!(err.value(), Some(&json!("x")));
    // `Display` gives the code, the message and the position.
    assert_eq!(
        err.to_string(),
        r#"T2001: The left side of the "+" operator must evaluate to a number (at position 6)"#
    );
    // ANCHOR_END: errors
}

#[test]
fn host_functions() -> Result<()> {
    use jlens_core::{Bindings, Expression};
    use serde_json::json;
    // ANCHOR: host_functions
    use jlens_core::{Error, HostFunction};

    // `$shipping(weight, region?)`: the region defaults to the context value's `region`.
    let shipping = HostFunction::with_signature("<ns?:n>", |args, call| {
        let weight = args[0].as_ref().and_then(|w| w.as_f64()).unwrap_or(0.0);
        let region = match &args[1] {
            Some(region) => region.clone(),
            None => call
                .input()
                .map_or(json!(null), |order| order["region"].clone()),
        };
        let rate = match region.as_str() {
            Some("north") => 1.5,
            Some("south") => 2.0,
            _ => return Err(Error::new("SHIP01").with("message", format!("No rate for {region}"))),
        };
        Ok(Some(json!(weight * rate)))
    })?;
    let bindings = Bindings::new().function("shipping", shipping);

    let expr = Expression::compile("$shipping($sum(items.weight))")?;
    let order = json!({"region": "south", "items": [{"weight": 2}, {"weight": 1.5}]});
    assert_eq!(expr.evaluate(Some(&order), &bindings)?, Some(json!(7)));

    let err = Expression::compile("$shipping(3, 'west')")?
        .evaluate(None, &bindings)
        .unwrap_err();
    assert_eq!(err.code(), "SHIP01");
    assert_eq!(err.message(), r#"No rate for "west""#);
    assert_eq!(err.position(), Some(10)); // the call, as for built-in functions
    // ANCHOR_END: host_functions
    Ok(())
}

#[test]
fn host_callbacks() -> Result<()> {
    use jlens_core::{Bindings, Expression, HostFunction};
    use serde_json::json;
    // ANCHOR: host_callbacks
    // `$rate(region, fallback)`: the rate from the application's table, or `fallback(region)`.
    let rate = HostFunction::with_signature("<sf:n>", |args, call| {
        match args[0].as_ref().and_then(|r| r.as_str()) {
            Some("north") => Ok(Some(json!(1.5))),
            Some("south") => Ok(Some(json!(2))),
            _ => {
                let fallback = call.function(1).expect("the signature requires a function");
                fallback.call(&[args[0].clone()])
            }
        }
    })?;
    let bindings = Bindings::new().function("rate", rate);

    let expr = Expression::compile("$rate(region, function($r) { $length($r) / 10 })")?;
    let order = json!({"region": "west"});
    assert_eq!(expr.evaluate(Some(&order), &bindings)?, Some(json!(0.4)));

    // An error in the fallback comes back to the host function, which returns it here.
    let err = Expression::compile("$rate('west', function($r) { $error('No rate for ' & $r) })")?
        .evaluate(None, &bindings)
        .unwrap_err();
    assert_eq!(err.code(), "D3137");
    assert_eq!(err.message(), "No rate for west");
    // ANCHOR_END: host_callbacks
    Ok(())
}

#[test]
fn documents() -> Result<()> {
    use jlens_core::{Bindings, Expression, Options};
    use serde_json::json;
    // ANCHOR: documents
    use jlens_core::Document;

    let rules = [
        ("minimum total", "$sum(items.(price * qty)) >= 20"),
        ("at most 50 items", "$sum(items.qty) <= 50"),
        ("no pens", "$not('pen' in items.type)"),
    ];
    let compiled: Vec<_> = rules
        .iter()
        .map(|(name, source)| Ok((*name, Expression::compile(source)?)))
        .collect::<Result<_>>()?;

    let order = Document::parse(
        r#"{"items": [{"type": "book", "price": 12.5, "qty": 2},
                      {"type": "pen", "price": 1.5, "qty": 10}]}"#,
    )?;
    let failed: Vec<&str> = compiled
        .iter()
        .filter(|(_, rule)| {
            let outcome = rule.evaluate_document(&order, &Bindings::new(), &Options::default());
            outcome.ok().flatten() != Some(json!(true))
        })
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(failed, ["no pens"]);
    // ANCHOR_END: documents
    Ok(())
}

#[test]
fn documents_without_null_fields() -> Result<()> {
    use jlens_core::{Bindings, Expression, Options};
    use serde_json::json;
    // ANCHOR: document_nulls
    use jlens_core::{Document, DocumentOptions};

    let text = r#"{"total": 120, "discount": null, "items": [{"sku": "a", "note": null}]}"#;
    let discounted = Expression::compile("discount > 10")?;
    let (bindings, options) = (Bindings::new(), Options::default());

    // As written, the comparison meets a `null`.
    let kept = Document::parse(text)?;
    let error = discounted
        .evaluate_document(&kept, &bindings, &options)
        .unwrap_err();
    assert_eq!(error.code(), "T2010");

    // Read without its `null` fields, the order has no discount.
    let no_nulls = DocumentOptions::new().drop_null_fields(true);
    let order = Document::parse_with(text, &no_nulls)?;
    assert_eq!(
        discounted.evaluate_document(&order, &bindings, &options)?,
        None
    );
    assert_eq!(
        order.to_json(),
        json!({"total": 120, "items": [{"sku": "a"}]})
    );
    // ANCHOR_END: document_nulls
    Ok(())
}

#[test]
fn documents_from_rust() -> Result<()> {
    use jlens_core::{Bindings, Document, Expression, Options};
    use serde_json::json;
    // ANCHOR: from_serialize
    use serde::Serialize;

    #[derive(Serialize)]
    struct Task {
        name: String,
        priority: u32,
        open: bool,
    }
    #[derive(Serialize)]
    struct Queue {
        tasks: Vec<Task>,
    }

    let target = Expression::compile("(tasks[open]^(priority))[0].name")?;
    let mut queue = Queue {
        tasks: vec![
            Task {
                name: "write".into(),
                priority: 30,
                open: false,
            },
            Task {
                name: "review".into(),
                priority: 12,
                open: true,
            },
            Task {
                name: "ship".into(),
                priority: 40,
                open: true,
            },
        ],
    };
    for expected in ["review", "ship"] {
        // The state changes, the document is built again.
        let doc = Document::from_serialize(&queue)?;
        let name = target.evaluate_document(&doc, &Bindings::new(), &Options::default())?;
        assert_eq!(name, Some(json!(expected)));
        queue.tasks.retain(|task| task.name != expected);
    }
    // ANCHOR_END: from_serialize
    Ok(())
}

#[test]
fn document_variables() -> Result<()> {
    use jlens_core::{Bindings, Document, Expression, Options};
    use serde_json::json;
    // ANCHOR: document_variables
    let doc = Document::parse(
        r#"{"limit": 20, "tasks": [
            {"name": "write", "hours": 12},
            {"name": "review", "hours": 30}
        ]}"#,
    )?;
    let late = Expression::compile("$self.hours > limit")?;
    let options = Options::default();
    let mut flagged = Vec::new();
    for i in 0..2 {
        // `$self` is the task itself, shared with the document, not a copy.
        let task = doc.pointer(&format!("/tasks/{i}")).unwrap();
        let result =
            late.evaluate_document_with(&doc, &[("self", &task)], &Bindings::new(), &options)?;
        if result == Some(json!(true)) {
            flagged.push(task.to_json()["name"].clone());
        }
    }
    assert_eq!(flagged, [json!("review")]);
    // ANCHOR_END: document_variables
    Ok(())
}

#[test]
fn fields_read() -> Result<()> {
    use jlens_core::{Bindings, Document, Expression, HostFunction, Options};
    use serde_json::json;
    // ANCHOR: reads
    // `$rate` looks up a tax rate; it never reads the context of its call.
    let rate = HostFunction::new(1, |args, _call| {
        Ok(Some(json!(if args[0] == Some(json!("BR")) {
            0.2
        } else {
            0.1
        })))
    })
    .without_input();
    let bindings = Bindings::new().function("rate", rate);

    let rules = [
        "$sum(items.(price * qty)) * $rate(customer.country) < 100",
        "$count(items) <= 50",
    ];
    let mut reads = None;
    for source in rules {
        let rule = Expression::compile(source)?.reads_with(&bindings);
        reads = Some(match reads {
            None => rule,
            Some(all) => rule.union(&all),
        });
    }
    let reads = reads.expect("at least one rule");
    assert_eq!(
        serde_json::to_value(reads.input())?,
        json!({"items": {"price": true, "qty": true}, "customer": {"country": true}})
    );

    // Fetch only those fields, or cut a document down to them.
    let order = json!({
        "items": [{"sku": "B-12", "price": 12.5, "qty": 2}],
        "customer": {"name": "Ada", "country": "BR"}
    });
    let cut = reads.input().expect("the rules read the input").cut(&order);
    assert_eq!(
        cut,
        json!({"items": [{"price": 12.5, "qty": 2}], "customer": {"country": "BR"}})
    );

    // Or parse JSON text skipping the fields no rule reads: one document serves every rule.
    let text = order.to_string();
    let doc = Document::parse_cut(&text, reads.input().expect("the rules read the input"))?;
    assert_eq!(doc.to_json(), cut);
    for source in rules {
        let rule = Expression::compile(source)?;
        let result = rule.evaluate_document(&doc, &bindings, &Options::default())?;
        assert_eq!(result, Some(json!(true)));
    }
    // ANCHOR_END: reads
    Ok(())
}

#[test]
fn functions_allowed() -> Result<()> {
    use jlens_core::{Bindings, Expression, HostFunction};
    // ANCHOR: builtins
    // The built-in functions and the variables this application's users may name.
    let functions = ["round", "sum", "string"];
    let variables = ["rate"];
    let refusal = |source: &str| -> Result<Option<String>> {
        let expression = Expression::compile(source)?;
        if let Some(name) = expression
            .builtins()
            .into_iter()
            .find(|n| !functions.contains(n))
        {
            return Ok(Some(format!("${name} is not allowed")));
        }
        // A name the expression binds itself wherever it reads it is not the application's.
        let reads = expression.reads();
        if let Some(name) = reads
            .bindings()
            .keys()
            .find(|n| !variables.contains(&n.as_str()) && !reads.locals().contains(*n))
        {
            return Ok(Some(format!("${name} is not defined")));
        }
        Ok(None)
    };
    assert_eq!(refusal("$round($sum(items.price) * $rate, 2)")?, None);
    assert_eq!(refusal("$now()")?.as_deref(), Some("$now is not allowed"));
    assert_eq!(
        refusal("($f := $millis; $f())")?.as_deref(),
        Some("$millis is not allowed")
    );
    assert_eq!(
        refusal("$secret")?.as_deref(),
        Some("$secret is not defined")
    );
    // `$o` is the expression's own, though a path with no orders ends before it is bound.
    assert_eq!(refusal("orders.items@$o{$o.id: $sum($o.price)}")?, None);
    assert_eq!(
        refusal("(orders.items@$o.sku; $o.id)")?.as_deref(),
        Some("$o is not defined")
    );

    // `$eval` evaluates a string, which may name any built-in: an application that allows it
    // refuses the others at evaluation, with a host function in each one's place. `$clone`
    // stays, as every transform copies with it.
    let mut bindings = Bindings::new().var("rate", 0.2);
    for function in jlens_core::function_catalog() {
        let name = function.name;
        if !functions.contains(&name) && !["eval", "clone"].contains(&name) {
            let refused = HostFunction::new(0, move |_, _| {
                Err(jlens_core::Error::new("APP01")
                    .with("message", format!("${name} is not allowed")))
            });
            bindings = bindings.function(name, refused);
        }
    }
    let expression = Expression::compile("$eval('$now()')")?;
    // An error of the string's comes back as `D3121`, with its message.
    let error = expression.evaluate(None, &bindings).unwrap_err();
    assert_eq!(error.code(), "D3121");
    // ANCHOR_END: builtins
    Ok(())
}

#[test]
fn audit() -> Result<()> {
    use jlens_core::{Bindings, Expression, Options};
    use serde_json::json;
    // ANCHOR: audit
    use jlens_core::audit::{AuditOptions, explain};

    let rule = Expression::compile(
        r#"/** @label "Big order" @message "Orders must total at least 100." */
           $sum(items.(price * qty)) >= 100"#,
    )?;
    let order = json!({"items": [{"price": 12.5, "qty": 2}]});
    let (result, audit) = rule.evaluate_audited(
        Some(&order),
        &Bindings::new(),
        &Options::default(),
        &AuditOptions::decisions(),
    );
    assert_eq!(result?, Some(json!(false)));
    let explanation = explain(&audit);
    assert_eq!(explanation.result, "false");
    assert_eq!(
        explanation.lines[0].text,
        "Big order — $sum(items.(price * qty)) >= 100 → false (25 >= 100)"
    );
    // The whole tree serializes to JSON, to store it with the decision.
    let stored = serde_json::to_string(&audit)?;
    assert!(stored.contains(r#""label":"Big order""#));
    // ANCHOR_END: audit
    // ANCHOR: stored_audit
    use jlens_core::audit::AuditTree;

    let audit = AuditTree::from_json(&stored)?;
    assert_eq!(explain(&audit).lines[0].passed, Some(false));
    // ANCHOR_END: stored_audit
    Ok(())
}

#[test]
fn custom_tracer() -> Result<()> {
    use jlens_core::{Bindings, Expression, Options};
    use serde_json::json;
    // ANCHOR: tracer
    use jlens_core::Node;
    use jlens_core::audit::{Tracer, ValueRef};

    /// Counts the comparisons an evaluation makes.
    #[derive(Default)]
    struct Comparisons(usize);

    impl Tracer for Comparisons {
        fn operands(&mut self, _node: &Node, _lhs: ValueRef<'_>, _rhs: ValueRef<'_>) {
            self.0 += 1;
        }
    }

    let expr = Expression::compile("items[price > 10 and qty < 5]")?;
    let mut counter = Comparisons::default();
    expr.evaluate_traced(
        Some(&json!({"items": [{"price": 12, "qty": 1}, {"price": 5, "qty": 9}]})),
        &Bindings::new(),
        &Options::default(),
        &mut counter,
    )?;
    assert_eq!(counter.0, 3); // the second item fails `price > 10`, so `qty < 5` is skipped
    // ANCHOR_END: tracer
    Ok(())
}

#[test]
fn tooling() -> Result<()> {
    // ANCHOR: tooling
    use jlens_core::{NodeKind, Severity, parse_recover};

    // Recovering parsing never fails: it returns a partial tree and every problem found.
    let ast = parse_recover("Account.Order[0;].Product");
    let errors: Vec<_> = ast
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code.as_str(), d.span.start))
        .collect();
    assert_eq!(errors, [("S0202", 15)]);

    // Walk the tree, for example to list the variables an expression uses (functions are
    // variables too).
    let ast = jlens_core::parse("$a + $b * $sum(items)")?;
    let mut variables = Vec::new();
    ast.root.walk(&mut |node| {
        if let NodeKind::Variable { name, .. } = &node.kind {
            variables.push(name.clone());
        }
    });
    assert_eq!(variables, ["a", "b", "sum"]);
    // ANCHOR_END: tooling
    Ok(())
}

#[test]
fn offsets() {
    // ANCHOR: offsets
    use jlens_core::Offsets;

    // Spans are byte offsets; a browser editor counts UTF-16 code units.
    let text = "nome = 'José' and 🎉";
    let offsets = Offsets::new(text);
    let byte = text.find("and").unwrap();
    assert_eq!((byte, offsets.to_utf16(byte)), (15, 14));
    assert_eq!(offsets.to_byte(14), 15);
    // An emoji is two UTF-16 units: the end of the text is unit 20, byte 23.
    assert_eq!(
        (offsets.to_utf16(text.len()), offsets.to_byte(20)),
        (20, 23)
    );
    // ANCHOR_END: offsets
}

#[test]
fn functions() {
    // ANCHOR: functions
    let catalog = jlens_core::function_catalog();
    let substring = catalog.iter().find(|f| f.name == "substring").unwrap();
    assert_eq!(substring.signature, "<s-nn?:s>");
    assert_eq!(substring.params, ["str", "start", "length"]);
    // ANCHOR_END: functions
}

#[test]
fn threads() -> Result<()> {
    use jlens_core::{Bindings, Expression};
    use serde_json::json;
    // ANCHOR: threads
    use std::sync::Arc;
    use std::thread;

    let expr = Arc::new(Expression::compile("$uppercase(name)")?);
    let workers: Vec<_> = ["ann", "bob"]
        .into_iter()
        .map(|name| {
            let expr = Arc::clone(&expr);
            thread::spawn(move || expr.evaluate(Some(&json!({"name": name})), &Bindings::new()))
        })
        .collect();
    for worker in workers {
        assert!(worker.join().unwrap()?.is_some());
    }
    // ANCHOR_END: threads
    Ok(())
}
