//! End-to-end evaluation through the public API.

use std::time::Duration;

use jlens_core::{Bindings, Document, Expression, HostFunction, Options};
use serde_json::{Value, json};

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn eval(expr: &str, input: Value) -> Option<Value> {
    Expression::compile(expr)
        .unwrap()
        .evaluate(Some(&input), &Bindings::new())
        .unwrap_or_else(|e| panic!("{expr}: {e}"))
}

fn eval_err(expr: &str, input: Value) -> String {
    Expression::compile(expr)
        .unwrap()
        .evaluate(Some(&input), &Bindings::new())
        .map_or_else(|e| e.code().to_string(), |v| panic!("{expr}: {v:?}"))
}

#[test]
fn shipping_rule_fixture_reaches_the_expected_decision() {
    let rule = Expression::compile(&fixture("shipping-rule.jsonata")).unwrap();
    let doc: Value = serde_json::from_str(&fixture("online-store-order.json")).unwrap();
    let result = rule.evaluate(Some(&doc), &Bindings::new()).unwrap();
    assert_eq!(
        result,
        Some(json!({"action": "FREE_SHIPPING", "code": "OK_200"}))
    );

    // Blocking the customer flips the decision.
    let mut blocked = doc.clone();
    blocked["customer"]["login"] = json!("mallory.cheat1");
    let result = rule.evaluate(Some(&blocked), &Bindings::new()).unwrap();
    assert_eq!(result.unwrap()["action"], "REGULAR_FEE");
}

#[test]
fn literals_of_another_tree_keep_their_text() {
    // An evaluation keeps each string literal's string by node id. The tree `$eval` parses
    // numbers its nodes from 0 too: there 'w' and 'z' have the ids of 'k' and 'v' (6 and 7)
    // in the first case, and the key 'w' and 'z' those of 'v' and 'e' (7 and 8) in the second.
    assert_eq!(
        eval(
            "[1..2].{'k': 'v', 'e': $eval(\"[0,0,0,0,0,'w','z']\")}",
            json!(null)
        ),
        Some(json!([
            {"k": "v", "e": [0, 0, 0, 0, 0, "w", "z"]},
            {"k": "v", "e": [0, 0, 0, 0, 0, "w", "z"]}
        ]))
    );
    assert_eq!(
        eval(
            "[1..2].{'k': 'v', 'e': $eval(\"[0,0,0,0,0,{'w': 'z'}]\")}",
            json!(null)
        ),
        Some(json!([
            {"k": "v", "e": [0, 0, 0, 0, 0, {"w": "z"}]},
            {"k": "v", "e": [0, 0, 0, 0, 0, {"w": "z"}]}
        ]))
    );
}

#[test]
fn filters_aggregates_and_construction() {
    let doc: Value = serde_json::from_str(&fixture("online-store-order.json")).unwrap();
    assert_eq!(
        eval(
            "items[type = 'electronic'].(unitPrice * quantity) ~> $sum()",
            doc.clone()
        ),
        Some(json!(37000))
    );
    assert_eq!(
        eval("items{type: $sum($.(unitPrice * quantity))}", doc.clone()),
        Some(json!({"apparel": 20000, "electronic": 37000}))
    );
    assert_eq!(eval("items[0].code", doc.clone()), Some(json!("1")));
    assert_eq!(eval("items[-1].color", doc.clone()), Some(json!("white")));
    assert_eq!(
        eval("items^(>tax).code", doc.clone()),
        Some(json!(["2", "3", "1"]))
    );
    assert_eq!(eval("missing.path", doc), None);
}

#[test]
fn sequences_and_singletons() {
    let data = json!({"a": [{"b": 1}], "c": [1, 2]});
    assert_eq!(eval("a.b", data.clone()), Some(json!(1)));
    assert_eq!(eval("a.b[]", data.clone()), Some(json!([1])));
    assert_eq!(eval("c", data.clone()), Some(json!([1, 2])));
    assert_eq!(eval("$", json!([1, 2])), Some(json!([1, 2])));
}

#[test]
fn a_frame_keeps_its_variables_however_many_it_holds() {
    // Up to, at and past the number of variables a frame lists before it moves them to a table.
    for count in [1, 7, 8, 9, 10, 40] {
        let names: Vec<String> = (0..count).map(|i| format!("v{i}")).collect();
        let binds: String = names
            .iter()
            .enumerate()
            .map(|(i, n)| format!("${n} := {i}; "))
            .collect();
        let sum = names
            .iter()
            .map(|n| format!("${n}"))
            .collect::<Vec<_>>()
            .join(" + ");
        let total: i64 = (0..count).sum();

        // Each one found, and each one bound again in the same frame, before and after a move.
        let rebound = format!(
            "({binds}$v0 := 100; ${} := 200; {sum})",
            names[count as usize - 1]
        );
        let expected = if count == 1 {
            200
        } else {
            total + 100 + 200 - (count - 1)
        };
        assert_eq!(
            eval(&rebound, json!(null)),
            Some(json!(expected)),
            "{rebound}"
        );

        // A closure sees them, a function's name is kept with them, and an inner frame hides one.
        let closure = format!(
            "({binds}$f := function($v0){{ {sum} }}; $g := function(){{ $sum([1, {sum}]) }}; [$f(1000), $g()])"
        );
        assert_eq!(
            eval(&closure, json!(null)),
            Some(json!([total + 1000, total + 1])),
            "{closure}"
        );

        // As many variables from the host, in the root frame, with the built-ins it keeps.
        let bindings = names
            .iter()
            .enumerate()
            .fold(Bindings::new(), |b, (i, n)| b.var(n.clone(), i));
        let bound = format!("$sum([{}]) + $count([$v0]) + $max([$v0])", sum);
        assert_eq!(
            Expression::compile(&bound)
                .unwrap()
                .evaluate(None, &bindings)
                .unwrap(),
            Some(json!(total + 1)),
            "{bound}"
        );
    }
}

#[test]
fn a_frame_keeps_names_of_any_length() {
    // Around the bytes kept in place, by characters of one and of two bytes.
    let names = [
        "a".to_owned(),
        "n".repeat(13),
        "n".repeat(14),
        "n".repeat(15),
        "n".repeat(16),
        "n".repeat(100),
        "é".repeat(7),
        "é".repeat(8),
    ];
    for name in &names {
        // A name that differs in its last byte, one that is one byte longer and one shorter.
        let other = format!(
            "{}x",
            &name[..name.len() - name.chars().last().unwrap().len_utf8()]
        );
        let longer = format!("{name}x");
        let cases = [
            (format!("(${name} := 1; ${name})"), json!(1)),
            (format!("(${name} := 1; ${name} := 2; ${name})"), json!(2)),
            (
                format!(
                    "(${name} := 1; ${other} := 2; ${longer} := 3; [${name}, ${other}, ${longer}])"
                ),
                json!([1, 2, 3]),
            ),
            (
                format!("(${other} := 2; ${name} := 1; ${other} := 4; [${name}, ${other}])"),
                json!([1, 4]),
            ),
            // A name held that starts with the one looked up, in the frame's one place and list.
            (
                format!("(${longer} := 3; [${name}, ${longer}])"),
                json!([3]),
            ),
            (
                format!("(${longer} := 3; ${name} := 1; [${name}, ${longer}])"),
                json!([1, 3]),
            ),
            // In the list and in the table of a frame, bound again.
            (
                format!(
                    "($v0 := 0; $v1 := 1; $v2 := 2; $v3 := 3; $v4 := 4; $v5 := 5; $v6 := 6;                      $v7 := 7; ${name} := 8; ${name} := 9; ${longer} := 10; [${name}, ${longer}, $v0])"
                ),
                json!([9, 10, 0]),
            ),
            // An inner frame hides it, and the outer one still holds it.
            (
                format!("(${name} := 1; [(${name} := 2; ${name}), ${name}])"),
                json!([2, 1]),
            ),
            // The frames of a tuple's step.
            (format!("v@${name}.${name}"), json!([3, 4])),
            (format!("v#${name}.${name}"), json!([0, 1])),
            // In a lambda's frame, a name of its body.
            (
                format!("function($p){{ $append(${name} := 5, ${name} + $p) }}(1)"),
                json!([5, 6]),
            ),
        ];
        for (expr, expected) in cases {
            assert_eq!(eval(&expr, json!({"v": [3, 4]})), Some(expected), "{expr}");
        }

        // From the host, in the root frame, where a name shorter or longer finds nothing.
        let bindings = Bindings::new().var(name.clone(), 1);
        let bound = format!("[${name}, ${other}, ${longer}]");
        assert_eq!(
            Expression::compile(&bound)
                .unwrap()
                .evaluate(None, &bindings)
                .unwrap(),
            Some(json!([1])),
            "{bound}"
        );
    }
}

#[test]
fn a_lambda_frame_names_its_arguments_as_if_each_were_bound() {
    // A call's frame holds the arguments it was given and takes their names from the function.
    // The results are those of jsonata-js.
    let cases = [
        // Of two parameters of one name the last holds, given or not.
        ("function($x, $x){ $x }(1, 2)", Some(json!(2))),
        ("function($x, $x){ $x }(1)", None),
        // Arguments too many are dropped; one missing hides the variable outside.
        ("function($x){ $x }(1, 2, 3)", Some(json!(1))),
        ("($x := 1; function($x){ $x }())", None),
        // The body binds in the frame, a parameter or a name of its own, with no block around.
        ("function($x){ $x := 2 }(1)", Some(json!(2))),
        ("function($x){ $y := $x + 1 }(1)", Some(json!(2))),
        (
            "function($x){ $append($x := 5, $x) }(1)",
            Some(json!([5, 5])),
        ),
        (
            "function($x){ $append($y := $x + 1, $append($y, $x)) }(1)",
            Some(json!([2, 2, 1])),
        ),
        (
            "function($x, $x){ $append($y := 5, $x) }(1, 2)",
            Some(json!([5, 2])),
        ),
        // Past the number of variables a list holds.
        (
            "function($a, $b, $c, $d, $e, $f, $g, $h, $i, $j){ \
             $append($k := 11, $append($a, $append($j, $k))) }(1, 2, 3, 4, 5, 6, 7, 8, 9, 10)",
            Some(json!([11, 1, 10, 11])),
        ),
        // A closure keeps the frame after the call, and sees what the body binds after it.
        (
            "($f := function($x){ function(){ $x } }; $f(3)())",
            Some(json!(3)),
        ),
        (
            "function($x){ $append($string($h := function(){ $y + $x }), \
             $append($y := 1, $h())) }(2)",
            Some(json!(["", 1, 3])),
        ),
        // A partial application names what is left to supply.
        (
            "($f := function($a, $b, $c){ [$a, $b, $c] }; \
             $g := $f(?, 2, ?); $h := $g(1, ?); $h(3))",
            Some(json!([1, 2, 3])),
        ),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, json!(null)), expected, "{expr}");
    }
}

#[test]
fn a_call_reusing_an_argument_list_sees_only_its_own_arguments() {
    // A call's argument list goes back to the evaluation when its frame ends, emptied, for the
    // next call to fill (0.32 #16): a call with fewer arguments, or one called back by a
    // built-in function, never sees one left by a call before it.
    let cases = [
        (
            "($f := function($a, $b){ {'a': $a, 'b': $b} }; [$f(1, 2), $f(3), $f(), $f(4, 5, 6)])",
            json!([{"a": 1, "b": 2}, {"a": 3}, {}, {"a": 4, "b": 5}]),
        ),
        (
            "($f := function($a, $b, $c){ $count([$a, $b, $c]) }; $g := function($x){ $x }; \
             [$f(1, 2, 3), $g(7), $f($g(8)), $f($g(9), $g(10))])",
            json!([3, 7, 1, 2]),
        ),
        // More calls back than the evaluation keeps lists, each with its own item.
        (
            "($f := function($n){ $n <= 1 ? $n : $f($n - 1) + $f($n - 2) }; \
             $map([1..40], function($v, $i){ $v - $i - $f(2) }))",
            json!(vec![0; 40]),
        ),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, json!(null)), Some(expected), "{expr}");
    }
}

#[test]
fn a_read_in_a_lambdas_body_takes_its_parameter_only_from_a_call_of_that_lambda() {
    // A variable read in a lambda's body knows the place of its parameter, or that no parameter
    // has its name, from the compiled expression (0.32 #6). Every other frame between, and every
    // other call that runs the body, looks the name up. The results are those of jsonata-js.
    let cases = [
        // Read by their place, and past the call's frame for a name no parameter has.
        (
            "($f := function($n){ $n <= 1 ? $n : $f($n - 1) + $f($n - 2) }; $f(15))",
            Some(json!(610)),
        ),
        ("function($n){ $sum([$n, 1]) }(1)", Some(json!(2))),
        ("function($sum){ $sum }(5)", Some(json!(5))),
        ("function($x){ $$.a + $x }(1)", Some(json!(3))),
        (
            "$map([1, 2], function($v, $i){ $v * 10 + $i })",
            Some(json!([10, 21])),
        ),
        // A partial application calls the body with the parameters it has left to supply.
        (
            "($f := function($a, $b){ $a & $b }; [$f('a', ?)('b'), $f(?, 'b')('a')])",
            Some(json!(["ab", "ab"])),
        ),
        // A tail call runs in a thunk of its own.
        (
            "($f := function($n, $s){ $n = 0 ? $s : $f($n - 1, $s + $n) }; $f(100, 0))",
            Some(json!(5050)),
        ),
        // A lambda inside reads the outer one's parameter, or hides it with its own.
        (
            "function($x){ function($y){ $x + $y } }(1)(2)",
            Some(json!(3)),
        ),
        ("function($x){ function($x){ $x } }(1)(2)", Some(json!(2))),
        // A block's frame and a tuple's hide a parameter, and only within them.
        (
            "function($x){ [($x := 5; $x), $x] }(1)",
            Some(json!([5, 1])),
        ),
        (
            "function($i){ [items#$i.$i, $i] }(7)",
            Some(json!([0, 1, 7])),
        ),
        // The body binds a name of its own in the call's frame.
        (
            "function($x){ [$y := 2, $x, $y] }(1)",
            Some(json!([2, 1, 2])),
        ),
        // `$eval` compiles an expression of its own, which, as in jsonata-js, does not see the
        // call's parameters, though its lambdas do.
        ("function($n){ $eval('$n + 1') }(1)", None),
        (
            "function($n){ $eval('function($m){ $n + $m }')(2) }(1)",
            Some(json!(3)),
        ),
        (
            "function($n){ $eval('function($n){ $n }')(2) + $n }(1)",
            Some(json!(3)),
        ),
    ];
    for (expr, expected) in cases {
        let input = json!({"a": 2, "items": [{"x": 1}, {"x": 2}]});
        assert_eq!(eval(expr, input), expected, "{expr}");
    }
}

#[test]
fn a_predicate_or_group_on_a_block_or_lambda_binds_in_the_block_around() {
    // The stages and the group of a block or a lambda are evaluated in the frame around it, so a
    // block that holds one that binds needs a frame of its own (0.38 #6). The results are those
    // of jsonata-js 2.3.0.
    let cases = [
        ("($x := 1; ((1)[$x := 2]); $x)", 1),
        ("($x := 1; ((1){'a': $x := 2}); $x)", 1),
        ("($x := 1; (function(){1}[$x := 2]); $x)", 1),
        ("($x := 1; (function(){1}{'a': $x := 2}); $x)", 1),
        ("($x := 1; ((1)[$x := 2][$x = 2]); $x)", 1),
        ("($x := 1; (((1)[$x := 2]); $x))", 1),
        ("($x := 1; ([1, 2].(1)[$x := 2]); $x)", 1),
        // With no block around but the outer one, the outer one's frame.
        ("($x := 1; (1)[$x := 2]; $x)", 2),
        ("($x := 1; ((1)[$x := 2]; $x))", 2),
        // In a lambda's body, the block's frame, and the call's is not the one bound.
        ("function($x){ ((1)[$x := 2]; $x) }(1)", 2),
        ("function($x){ (((1)[$x := 2]); $x) }(1)", 1),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, json!({})), Some(json!(expected)), "{expr}");
    }
}

#[test]
fn a_frame_kept_for_reuse_is_one_nothing_else_holds() {
    // A call's or a block's frame goes back to the evaluation when its scope ends, for the next
    // to reuse (0.32 #4), unless a closure or a thunk still holds it; and a read in a lambda's
    // body takes its parameter by its place (0.32 #6). Closures that outlive their call or
    // block, recursion through closures kept in variables, and `$eval` inside a lambda, against
    // the calls and blocks that run between. The results are those of jsonata-js 2.2.2.
    let cases = [
        // Closures that outlive their call, called after other calls ended.
        (
            "($mk := function($x){ function(){ $x } }; $fs := [1..5].$mk($); \
             $map($fs, function($f){ $f() }))",
            json!([1, 2, 3, 4, 5]),
        ),
        (
            "($mk := function($x){ function($y){ $x + $y } }; $a := $mk(1); $b := $mk(10); \
             [$a(1), $b(1), $mk(100)(1), $a(2)])",
            json!([2, 11, 101, 3]),
        ),
        (
            "($acc := function($n){ $n = 0 ? [] : $append($acc($n - 1), function(){ $n }) }; \
             $map($acc(5), function($f){ $f() }))",
            json!([1, 2, 3, 4, 5]),
        ),
        // Closures that outlive their block.
        (
            "($fs := [1..3].($y := $ * 10; function(){ $y }); \
             $map($fs, function($f){ ($z := 0; $f() + $z) }))",
            json!([10, 20, 30]),
        ),
        (
            "function($x){ ($y := $x * 2; function($z){ $x + $y + $z }) }(1)(10)",
            json!(13),
        ),
        (
            "($f := function($x){ ($y := $x + 1; function(){ ($w := $y * 2; $w + $x) }) }; \
             $g := $f(1); $h := $f(5); [$g(), $h(), $g()])",
            json!([5, 17, 5]),
        ),
        // Recursion through closures kept in variables.
        (
            "($fact := function($n){ $n <= 1 ? 1 : $n * $fact($n - 1) }; $fact(10))",
            json!(3628800),
        ),
        (
            "($even := function($n){ $n = 0 ? true : $odd($n - 1) }; \
             $odd := function($n){ $n = 0 ? false : $even($n - 1) }; \
             [$even(10), $odd(7), $even(7)])",
            json!([true, true, false]),
        ),
        (
            "($Y := function($f){ function($n){ $f($f, $n) } }; \
             $fib := $Y(function($self, $n){ $n < 2 ? $n : \
             $self($self, $n - 1) + $self($self, $n - 2) }); $fib(15))",
            json!(610),
        ),
        (
            "($walk := function($t){ $t.kids ? $t.v + $sum($t.kids.$walk($)) : $t.v }; \
             $walk({'v': 1, 'kids': [{'v': 2}, {'v': 3, 'kids': [{'v': 4}]}]}))",
            json!(10),
        ),
        (
            "($compose := function($f, $g){ function($x){ $g($f($x)) } }; \
             $inc := function($x){ $x + 1 }; $twice := function($f){ $compose($f, $f) }; \
             $twice($twice($inc))(0))",
            json!(4),
        ),
        // `$eval` inside a lambda, binding in the frame of its caller.
        ("function($n){ ($eval('$y := 3'); $y + $n) }(1)", json!(4)),
        // With no block, in the call's frame; jsonata-js gives `[3, 1]`, as its items run
        // concurrently (`a_constructor_evaluates_its_items_in_order`).
        (
            "function($n){ [$eval('$y := 3'), $y, $n] }(1)",
            json!([3, 3, 1]),
        ),
        (
            "$map([1, 2, 3], function($v){ ($eval('$w := 7'); $w + $v) })",
            json!([8, 9, 10]),
        ),
        (
            "$map([1, 2, 3], function($v){ $eval('$ * 2', $v) })",
            json!([2, 4, 6]),
        ),
        (
            "($f := function($n){ $n = 0 ? 0 : $eval('$x := 1') + $f($n - 1) }; $f(5))",
            json!(5),
        ),
        (
            "($e := function($s){ $eval($s) }; [$e('1 + 1'), $e('$e(\"2 + 2\")')])",
            json!([2, 4]),
        ),
        (
            "function($x){ $eval('function($y){ $y * 2 }')($x) }(4)",
            json!(8),
        ),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, json!({})), Some(expected), "{expr}");
    }
}

#[test]
fn a_tuple_frame_kept_for_reuse_is_one_nothing_else_holds() {
    // The frame a tuple step, a filter, a sort's key or a group-by makes for each tuple goes
    // back to the evaluation when its tuple is done, and so does a call's frame whose arguments
    // hold objects (0.32 #20), unless a closure still holds it: closures made for each tuple or
    // call, called after the others ended. The results are those of jsonata-js 2.2.2.
    let input = json!({"items": [{"a": 3}, {"a": 1}, {"a": 2}]});
    let cases = [
        (
            "$map(items@$i.{'f': function(){ $i.a }}, function($o){ ($o.f)() })",
            json!([3, 1, 2]),
        ),
        (
            "$map(items#$p.{'f': function(){ [a, $p] }}, function($o){ ($o.f)() })",
            json!([[3, 0], [1, 1], [2, 2]]),
        ),
        (
            "$map(items#$p[$p > 0].{'f': function(){ [a, $p] }}, function($o){ ($o.f)() })",
            json!([[1, 1], [2, 2]]),
        ),
        (
            "($o := items@$i{$string($i.a): {'f': function(){ $i.a }}}; \
             [($o.`1`.f)(), ($o.`3`.f)()])",
            json!([1, 3]),
        ),
        (
            "$map($map(items, function($o){ {'f': function(){ $o.a }} }), \
             function($x){ ($x.f)() })",
            json!([3, 1, 2]),
        ),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, input.clone()), Some(expected), "{expr}");
    }
}

#[test]
fn a_constructor_evaluates_its_items_in_order() {
    // The first two differ from jsonata-js on purpose (compatibility.md): its items run
    // concurrently, so that a plain `$x` reads the value from before the binding.
    let cases = [
        ("($x := 1; [$x := 5, $x])", json!([5, 5])),
        (
            r#"($x := 1; {"a": $x := 5, "b": $x})"#,
            json!({"a": 5, "b": 5}),
        ),
        ("($x := 1; [$x := 5, 0 + $x])", json!([5, 5])),
        ("($x := 1; [$x, $x := 5])", json!([1, 5])),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, json!(null)), Some(expected), "{expr}");
    }
}

#[test]
fn bindings_and_closures() {
    let expr = Expression::compile("$limit < $sum(values) ? 'over' : 'under'").unwrap();
    let bindings = Bindings::new().var("limit", 10);
    let input = json!({"values": [4, 5, 6]});
    assert_eq!(
        expr.evaluate(Some(&input), &bindings).unwrap(),
        Some(json!("over"))
    );

    assert_eq!(
        eval(
            "($add := function($x){ function($y){ $x + $y } }; $add(2)(3))",
            json!(null)
        ),
        Some(json!(5))
    );
    // Tail calls run in constant stack depth.
    assert_eq!(
        eval(
            "($loop := function($n, $acc){ $n = 0 ? $acc : $loop($n - 1, $acc + 1) }; $loop(100000, 0))",
            json!(null)
        ),
        Some(json!(100000))
    );
}

#[test]
fn a_group_by_on_a_tail_call_is_applied() {
    // jsonata-js runs a call in tail position without its group-by; jlens applies it, as
    // outside a lambda (`compatibility.md`).
    let input = json!({"items": [{"a": 1, "k": "x"}, {"a": 2, "k": "y"}, {"a": 3, "k": "x"}]});
    let grouped = json!({"x": 4, "y": 2});
    for body in [
        "$append(items, []){k: $sum(a)}",
        "true ? $append(items, []){k: $sum(a)}",
        "false ? 0 : $append(items, []){k: $sum(a)}",
        "($x := 1; $append(items, []){k: $sum(a)})",
        "nothing ?? $append(items, []){k: $sum(a)}",
        "$append(items, []){k: $sum(a)} ?: 0",
    ] {
        let source = format!("($f := function() {{ {body} }}; $f())");
        assert_eq!(
            eval(&source, input.clone()),
            Some(grouped.clone()),
            "{body}"
        );
    }
    assert_eq!(
        eval(
            "($f := function() { $zip(items){'k': $} }; $f())",
            input.clone()
        ),
        Some(json!({"k": input["items"]}))
    );
    // The calls without a group-by are still tail calls: the recursion runs in constant stack
    // depth.
    assert_eq!(
        eval(
            "($f := function($n){ $n = 0 ? items{k: $sum(a)} : $f($n - 1) }; $f(100000))",
            input
        ),
        Some(grouped)
    );
}

#[test]
fn what_follows_a_tail_call_in_a_processed_expression_is_applied() {
    // A predicate, a group-by or `[]` on a block or a condition that ends in a call, and `[]` on
    // the call, as jsonata-js does since 2.3.1 (pull request #885); 2.3.0 dropped them.
    for (source, want) in [
        ("(function($x){ ($append($x, 2))[0] })([1])", json!(1)),
        (
            "(function($x){ $filter($x, function($v){ true })[] })(['a'])",
            json!(["a"]),
        ),
        (
            "(function($o){ ($spread($o)){ $keys(): 1 } })({'a': 5})",
            json!({"a": 1}),
        ),
        (
            "(function($o){ ($o ? $spread($o) : 0){ $keys(): 1 } })({'a': 5})",
            json!({"a": 1}),
        ),
        (
            "(function($x){ ($y := 1; $append($x, $y))[-1] })(0)",
            json!(1),
        ),
    ] {
        assert_eq!(eval(source, json!(null)), Some(want), "{source}");
    }
}

#[test]
fn a_partial_application_binds_as_in_jsonata_js() {
    // By place: a parameter takes what its place was given, in whichever application. Of two of
    // one name, the body reads the last that the latest binds, and one left out is undefined,
    // which hides an outer variable. Each result is jsonata-js 2.3.3's.
    for (expr, expected) in [
        ("(function($a, $a){ $a })(?, 1)(2)", json!(2)),
        ("(function($a, $a){ $a })(1, ?)(2)", json!(2)),
        ("(function($a, $a, $a){ $a })(?, ?, 1)(2, 3)", json!(3)),
        ("(function($a, $a, $a){ $a })(?, 1, ?)(?, 2)(3)", json!(3)),
        ("(function($a, $a, $a){ $a })(?, ?, 1)(2, ?)(3)", json!(3)),
        ("(function($a, $a, $a){ $a })(?, ?, 1)(?, 2)(3)", json!(3)),
        ("(function($a, $a){ $type($a) })(?)(2)", json!("number")),
        (
            "(function($a, $b, $a){ [$a, $b] })(?, 2, 5)(1)",
            json!([1, 2]),
        ),
        (
            "(function($a, $b, $a){ [$a, $b] })(?, 2, ?)(1, 3)",
            json!([3, 2]),
        ),
        (
            "($b := 'outer'; (function($a, $b){ [$a, $b] })(?)(1))",
            json!([1]),
        ),
        (
            "($b := 'outer'; (function($a, $b){ [$a, $b] })(?, 2)())",
            json!([2]),
        ),
        (
            "($b := 'outer'; (function($a, $b){ [$a, $b] })(1, 2, ?)(3))",
            json!([1, 2]),
        ),
        (
            "(function($a, $b){ [$a, $b] })(?, 2)(1, 3, 4)",
            json!([1, 2]),
        ),
        (
            "(function($a, $b){ function($c){ [$a, $b, $c] } })('x', ?)('y')('z')",
            json!(["x", "y", "z"]),
        ),
        (
            "(function($a, $b, $c){ [$a, $b, $c] })(?, ?, 3)(?, 2)(1)",
            json!([1, 2, 3]),
        ),
        (
            "(function($a, $b, $a){ ($c := 1; [$a, $b, $c]) })(?, 2, 5)(1)",
            json!([1, 2, 1]),
        ),
        // Neither the application nor its call is checked against the signature.
        (
            "(function($a, $b)<nn:n>{ $string($a) & $b })(1, 'x', ?)()",
            json!("1x"),
        ),
        // The body's context is that of the function.
        (
            "[1, 2].($f := function($a, $b){ [$, $a, $b] }(?, 5); $map([10, 20], $f))",
            json!([[1, 10, 5], [1, 20, 5], [2, 10, 5], [2, 20, 5]]),
        ),
        // What calls it back passes as many arguments as it has places left.
        (
            "$map([1, 2, 3], function($x, $v, $i){ [$x, $v, $i] }('x', ?, ?))",
            json!([["x", 1, 0], ["x", 2, 1], ["x", 3, 2]]),
        ),
        (
            "$reduce([1, 2, 3], function($s, $a, $b){ $a + $b * $s }(2, ?, ?))",
            json!(11),
        ),
        (
            "$sort([3, 1, 2], function($z, $l, $r){ $l > $r }(0, ?, ?))",
            json!([1, 2, 3]),
        ),
        ("3 ~> function($a, $b){ $a - $b }(?, 1)", json!(2)),
        ("3 ~> (function($a, $b){ $a - $b })(1, ?)", json!(-2)),
        (
            "($f := function($n, $k){ $n = 0 ? $k : $f($n - 1, ?)($k + 1) }; $f(50, 0))",
            json!(50),
        ),
        (
            "(function($a){ $a })(?)(function($b){ $b + 1 })(2)",
            json!(3),
        ),
        ("($substring(?, ?, ?))(?, 1, ?)('hello', 3)", json!("ell")),
    ] {
        assert_eq!(eval(expr, json!(null)), Some(expected), "{expr}");
    }
    // The body binds a name with no block around it: a parameter's, one whose argument was left
    // out, or another.
    for (expr, expected) in [
        (
            "function($a, $b){ $append($b := 5, [$a, $b]) }(1)",
            json!([5, 1, 5]),
        ),
        (
            "function($a, $b){ $append($b := 5, [$a, $b]) }(?)(1)",
            json!([5, 1, 5]),
        ),
        (
            "function($a, $b){ $append($c := $b, [$a, $b, $c]) }(?, 2)(1)",
            json!([2, 1, 2, 2]),
        ),
        (
            "function($a, $b, $a){ $append($a := 6, [$a, $b]) }(?, 2, 5)(1)",
            json!([6, 6, 2]),
        ),
    ] {
        assert_eq!(eval(expr, json!(null)), Some(expected), "{expr}");
    }
}

/// 0.41 #12: a call of a partial application of a built-in function checks its signature as a
/// direct call does. Unchecked, an argument of another type was none to the function, which gave
/// nothing (`$round(?, 1)('2.25')`), where jsonata-js lets JavaScript read it (`2.2`). For each
/// function, and each argument of these in each place, the two give the same.
#[test]
fn a_partial_application_is_checked_as_the_call_it_makes() {
    const VALUES: &[&str] = &[
        "$missing",
        "'ab'",
        "2",
        "/a/",
        "null",
        "['b', 'a']",
        "function($v, $i){ $v }",
        "{'a': 1}",
        "'0'",
        "true",
        "[]",
        "[1, 'a']",
        "[{'a': 1}]",
    ];
    // The input is null, which no `-` parameter of another type takes: a direct call whose first
    // argument is not of that type fails, as the partial application does with no context.
    let options = Options::new().now(0).seed(1);
    let outcome = |source: &str| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(Some(&Value::Null), &Bindings::new(), &options)
            .map_err(|e| match e.code() {
                "T0411" => "T0410".to_owned(),
                code => code.to_owned(),
            })
    };
    let (mut calls, mut refused, mut wrong) = (0, 0, Vec::new());
    for function in jlens_core::function_catalog() {
        let (name, signature) = (function.name, function.signature.as_str());
        // `$random` and `$millis` declare no parameter, and ignore what a partial application
        // gives them, as in jsonata-js.
        let places = jlens_core::signature::Signature::parse(signature)
            .unwrap()
            .params
            .len();
        // Fewer values for a function of three places, or four, as `$replace` has.
        let values = &VALUES[..[VALUES.len(), 8, 5][places.saturating_sub(2)]];
        for given in 1..=places {
            for case in 0..values.len().pow(given as u32) {
                let args: Vec<&str> = (0..given as u32)
                    .map(|place| values[case / values.len().pow(place) % values.len()])
                    .collect();
                // Any of the places may be the ones left to the call.
                let left = 1 + calls % ((1 << given) - 1);
                let place = |i: usize| left & (1 << i) != 0;
                let bound: Vec<&str> = (0..given)
                    .map(|i| if place(i) { "?" } else { args[i] })
                    .collect();
                let passed: Vec<&str> = (0..given).filter(|&i| place(i)).map(|i| args[i]).collect();
                let partial = format!("${name}({})({})", bound.join(", "), passed.join(", "));
                // The places left out are undefined. An optional function cannot be given
                // undefined, but can be left out.
                let undefined = places - usize::from(signature.contains("f?"));
                let mut direct = args.clone();
                direct.resize(given.max(undefined), "$missing");
                let direct = format!("${name}({})", direct.join(", "));
                calls += 1;
                // It reads a text as JSON, as in jsonata-js: `a_text_cloned_…`, below.
                if name == "clone" && args[0].starts_with('\'') {
                    continue;
                }
                let (got, want) = (outcome(&partial), outcome(&direct));
                refused += usize::from(want == Err("T0410".into()));
                if got != want {
                    wrong.push(format!("{partial}: {got:?}, {direct}: {want:?}"));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {calls}: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(20)]
    );
    // Both kinds of case are there.
    assert!(
        refused > 1_000 && calls - refused > 1_000,
        "{refused} of {calls}"
    );
}

#[test]
fn a_tail_call_takes_the_context_jsonata_js_gives_it() {
    // A call that takes the context, in tail position of a lambda applied by a built-in function
    // or `~>`, takes null, unless the lambda was passed as it is: by a tail call, or bound by a
    // partial application. It then takes the input it was made in (`compatibility.md`, 0.36
    // #19). Each result is jsonata-js 2.2.2's on the input 1.
    for (expr, expected) in [
        ("$map([5], function($e){ $string() })", json!("null")),
        (
            "$map([5], function($e){ $map([7], function($f){ $string() }) })",
            json!(["1"]),
        ),
        (
            "$map([5], function($e){ $map([7], function($f){ $map([9], function($g){ $string() }) }) })",
            json!([["1"]]),
        ),
        (
            "$map([5], function($e){ [$map([7], function($f){ $string() })] })",
            json!(["null"]),
        ),
        (
            "$map([5], function($e){ $map([7], function($f){ $not() }) })",
            json!([false]),
        ),
        (
            "$map([5], function($e){ $eval('$map([7], function($f){ $string() })') })",
            json!("null"),
        ),
        (
            "$map([5], function($e){ $reduce([7, 8], function($a, $b){ $string() }) })",
            json!("1"),
        ),
        (
            "$map([5], function($e){ $each({'a': 7}, function($v){ $string() }) })",
            json!(["1"]),
        ),
        (
            "$map([5], function($e){ $replace('ab', /a/, function($m){ $string() }) })",
            json!("1b"),
        ),
        (
            "$replace('ab', /a/, function($m){ $string() })",
            json!("nullb"),
        ),
        (
            "($p := $map(?, function($f){ $string() }); $p([7]))",
            json!("1"),
        ),
        (
            "($p := $map([7], ?); $p(function($f){ $string() }))",
            json!("null"),
        ),
        (
            "($p := $map([7], ?); $map([5], function($e){ $p(function($f){ $string() }) }))",
            json!("1"),
        ),
        ("5 ~> function($x){ $string() }", json!("null")),
        ("5 ~> function($x){ $not() }", json!(true)),
        (
            "($f := function($x){ $string() }; $g := function($x){ $x }; 5 ~> $g ~> $f)",
            json!("null"),
        ),
        (
            "[1, 2].$map([5], function($e){ $map([7], function($f){ $string() }) })",
            json!(["1", "2"]),
        ),
    ] {
        assert_eq!(eval(expr, json!(1)), Some(expected), "{expr}");
    }
}

#[test]
fn errors_carry_code_position_and_token() {
    let err = Expression::compile("1 + 'a'")
        .unwrap()
        .evaluate(None, &Bindings::new())
        .unwrap_err();
    assert_eq!(err.code(), "T2002");
    assert_eq!(err.position(), Some(3));
    assert_eq!(err.token().as_deref(), Some("+"));
    assert_eq!(
        err.message(),
        r#"The right side of the "+" operator must evaluate to a number"#
    );
}

#[test]
fn errors_name_numbers_and_tokens_as_jsonata_js_does() {
    // Every detail and the message, but for the span: a whole number was `2.0` in both, and the
    // token of an operator where a variable, a parameter or a function is meant was `null`, or
    // left out (0.41 #12).
    let error = |source: &str| {
        let error = match Expression::compile(source) {
            Ok(e) => e
                .evaluate(Some(&json!({"a": 1})), &Bindings::new())
                .expect_err(source),
            Err(e) => e,
        };
        let mut error = serde_json::to_value(&error).unwrap();
        error.as_object_mut().unwrap().remove("span");
        error
    };
    for (source, code, position, key, value, message) in [
        ("[1 2]", "S0202", 4, "token", json!(2), "got 2"),
        ("1 2", "S0201", 3, "token", json!(2), "error: 2"),
        ("1 1e21", "S0201", 6, "token", json!(1e21), "error: 1e+21"),
        ("1.a", "S0213", 1, "value", json!(1), "value 1 cannot"),
        ("a.-1", "S0213", 4, "value", json!(-1), "value -1 cannot"),
        ("a.2.5", "S0213", 5, "value", json!(2.5), "value 2.5 cannot"),
        ("$sqrt(-1)", "D3060", 6, "value", json!(-1), "number: -1"),
        (
            "$formatBase(10, 37)",
            "D3100",
            12,
            "value",
            json!(37),
            "given 37",
        ),
        (
            "$power(10, 400)",
            "D3061",
            7,
            "exp",
            json!(400),
            "base=10, exponent=400",
        ),
        (
            "$power(0, -0.5)",
            "D3061",
            7,
            "value",
            json!(0),
            "base=0, exponent=-0.5",
        ),
        (
            "'é𝄞' & $power(10, $x)",
            "D3061",
            15,
            "exp",
            Value::Null,
            "base=10, exponent=undefined",
        ),
    ] {
        let error = error(source);
        assert_eq!(error["code"], code, "{source}: {error}");
        assert_eq!(error["position"], position, "{source}: {error}");
        assert_eq!(error[key], value, "{source}: {error}");
        let text = error["message"].as_str().unwrap();
        assert!(text.contains(message), "{source}: {error}");
        assert!(error.get("exp") != Some(&Value::Null), "{source}: {error}");
    }
    for (source, code, position, token) in [
        // The left side of `:=`: the main token of any expression.
        ("a := 1", "S0212", 1, json!("a")),
        ("1 := 1", "S0212", 1, json!(1)),
        ("null := 1", "S0212", 4, json!(null)),
        ("a.b := 1", "S0212", 2, json!(".")),
        ("a + b := 1", "S0212", 3, json!("+")),
        ("a[0] := 1", "S0212", 2, json!("[")),
        ("a^(b) := 1", "S0212", 2, json!("^")),
        ("a{b: c} := 1", "S0212", 2, json!("{")),
        ("a(1) := 1", "S0212", 2, json!("(")),
        ("{} := 1", "S0212", 1, json!("{")),
        ("[1] := 1", "S0212", 1, json!("[")),
        ("-a := 1", "S0212", 1, json!("-")),
        ("* := 1", "S0212", 1, json!("*")),
        ("** := 1", "S0212", 2, json!("**")),
        ("% := 1", "S0212", 1, json!("%")),
        ("(a) := 1", "S0212", 1, json!("(")),
        ("«t» := 1", "S0212", 1, json!("«")),
        ("|a|{}| := 1", "S0212", 1, json!("|")),
        ("λ($x){1} := 1", "S0212", 2, json!("(")),
        // A parameter.
        ("function(a/i){1}", "S0208", 11, json!("/")),
        ("function(1){1}", "S0208", 10, json!(1)),
        ("function($x, 'é'.b){1}", "S0208", 17, json!(".")),
        ("function(a ? b : c){1}", "S0208", 12, json!("?")),
        ("function(?){1}", "S0208", 10, json!("?")),
        // The function of a call, or of a partial application.
        ("1(1)", "T1006", 2, json!(1)),
        ("'x'(1)", "T1006", 4, json!("x")),
        ("a(1)", "T1006", 2, json!("a")),
        ("*(1)", "T1006", 2, json!("*")),
        ("**(1)", "T1006", 3, json!("**")),
        ("[1](1)", "T1006", 4, json!("[")),
        ("{}(1)", "T1006", 3, json!("{")),
        ("$sum([1])(1)", "T1006", 10, json!("(")),
        ("2(?)", "T1008", 2, json!(2)),
        ("*(?)", "T1008", 2, json!("*")),
        ("[1](?)", "T1008", 4, json!("[")),
    ] {
        let error = error(source);
        assert_eq!(error["code"], code, "{source}: {error}");
        assert_eq!(error["position"], position, "{source}: {error}");
        assert_eq!(error.get("token"), Some(&token), "{source}: {error}");
    }
    // What is undefined in jsonata-js is no detail.
    assert_eq!(error("(1)(1)").get("token"), None);
    assert_eq!(error("function($x)<<n>>{1}").get("value"), None);
    assert_eq!(error("function($x)<s<n>>{1}")["value"], "s");
}

/// The error of the function that `~>` applies, or that a composition calls, is at that `~>` and
/// names the function: it had neither, "Argument 1 of function undefined does not match function
/// signature", and that of a composition had an offset into the text it is built from and its
/// names, `f` and `g` (0.41 #24).
#[test]
fn an_error_after_apply_is_at_the_operator_and_names_the_function() {
    let input = json!({"a": 1, "text": "x"});
    let check = |source: &str, code: &str, at: &str, token: &str| {
        // `at` is the text up to the position, the least that tells it.
        let (bindings, options) = (Bindings::new(), jlens_core::Options::new());
        let expression = Expression::compile(source).unwrap();
        let plain = expression.evaluate(Some(&input), &bindings).unwrap_err();
        let audited = jlens_core::audit::AuditOptions::full();
        let (audited, _) = expression.evaluate_audited(Some(&input), &bindings, &options, &audited);
        for err in [plain, audited.unwrap_err()] {
            assert_eq!(err.code(), code, "{source}: {err}");
            let place = source.find(at).expect(at) + at.len();
            let place = source[..place].encode_utf16().count();
            assert_eq!(err.position(), Some(place), "{source}: {err}");
            assert_eq!(err.token().as_deref(), Some(token), "{source}: {err}");
            let span = err.span().unwrap();
            assert!(span.end <= source.len(), "{source}: {span:?}");
        }
    };
    for (source, code, at, token) in [
        ("5 ~> $uppercase", "T0410", "5 ~>", "uppercase"),
        ("'é𝄞' & (5 ~> $uppercase)", "T0410", "5 ~>", "uppercase"),
        ("'x' ~> $uppercase ~> $abs", "T0410", "case ~>", "abs"),
        ("['a'] ~> $sum", "T0412", "~>", "sum"),
        ("'a' ~> $error", "D3137", "~>", "error"),
        ("'1 +' ~> $eval", "D3120", "~>", "eval"),
        ("text ~> $round(?, 2)", "T0410", "~>", "round"),
        ("a ~> ($f := 1; $uppercase)", "T0410", "~>", "uppercase"),
        (
            "($l := {'up': $uppercase}; 5 ~> $l.up)",
            "T0410",
            "5 ~>",
            "up",
        ),
        // What has no name is told by the operator.
        ("5 ~> |$|{}|", "T0410", "~>", "~>"),
        ("5 ~> function($x)<s>{$x}", "T0410", "~>", "~>"),
        // Within a call, whose place the error had in jsonata-js.
        (
            "($f := function($x){[$x ~> $uppercase]}; $f(5))",
            "T0410",
            "[$x ~>",
            "uppercase",
        ),
        // An error that has its place keeps it, and a call is its own.
        ("5 ~> $uppercase()", "T0410", "$uppercase(", "uppercase"),
        ("5 ~> function($x){ $x + 'a' }", "T2002", "$x +", "+"),
        (
            "5 ~> function($x){ $uppercase($x) }",
            "T0410",
            "{ $uppercase",
            "uppercase",
        ),
        // A composition: each of its functions, wherever it is called.
        (
            "($f := $uppercase ~> $trim; $f(5))",
            "T0410",
            "case ~>",
            "uppercase",
        ),
        ("($f := $trim ~> $abs; $f('a'))", "T0410", "trim ~>", "abs"),
        (
            "($f := $trim ~> $abs; 'a' ~> $f)",
            "T0410",
            "$trim ~>",
            "abs",
        ),
        ("$map(['a'], $trim ~> $abs)", "T0410", "$trim ~>", "abs"),
        (
            "('a' ~> ($trim ~> $lowercase ~> $abs))",
            "T0410",
            "lowercase ~>",
            "abs",
        ),
        ("($g := |a|{}| ~> $keys; $g(1))", "T0410", "|a|{}| ~>", "~>"),
        (
            "($f := $f := $trim ~> $abs; $trim ~> $f ~> $f)('a')",
            "T0410",
            ":= $trim ~>",
            "abs",
        ),
        (
            "($trim ~> function($x){ $x + 1 })('a')",
            "T2001",
            "$x +",
            "+",
        ),
    ] {
        check(source, code, at, token);
    }
}

/// The errors of `&` over what cannot be written, and of `=` over what nests too deep, are at the
/// operator, as those of the others: they had no place and no token (0.41 #24, found by the
/// differential).
#[test]
fn the_errors_of_every_operator_are_at_it() {
    let deep = "$build := function($n, $v){ $n = 0 ? $v : $build($n - 1, [[$v]]) };";
    for (source, code, token) in [
        ("1 & $toMillis('2024-13-01')", "D3001", "&"),
        ("$toMillis('2024-13-01') & 1", "D3001", "&"),
        ("[$toMillis('2024-13-01') & 1]", "D3001", "&"),
        (&format!("({deep} [$build(1100, 1)] & 1)"), "U1001", "&"),
        (
            &format!("({deep} [$build(1100, 1)] = [$build(1100, 1)])"),
            "U1001",
            "=",
        ),
    ] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(None, &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), code, "{source}: {err}");
        assert_eq!(err.token().as_deref(), Some(token), "{source}: {err}");
        // The last of the operator's: `$n = 0` comes before it.
        let position = source.rfind(token).unwrap() + 1;
        assert_eq!(err.position(), Some(position), "{source}: {err}");
    }
}

/// A function that `$eval` gives is called after the text it was written in: an error in it is at
/// the call, as offsets into that text say nothing of the expression (0.41 #24).
#[test]
fn an_error_of_a_function_of_eval_is_at_its_call() {
    for (source, code, position, token) in [
        (
            r#"($f := $eval('function($x){ $x + "a" }'); $f(1))"#,
            "T2002",
            45,
            "+",
        ),
        (
            r#"($f := $eval('function($x){ $x + "a" }'); 1 ~> $f)"#,
            "T2002",
            46,
            "+",
        ),
        (
            "($f := $eval('function($x){ $abs($x) }'); $f(''))",
            "T0410",
            45,
            "abs",
        ),
        (
            "$map([''], $eval('function($x){ [$abs($x)] }'))",
            "T0410",
            5,
            "abs",
        ),
        ("($f := $eval('$trim ~> $abs'); $f(''))", "T0410", 34, "abs"),
        ("$eval('|$|7|')({})", "T2011", 15, "("),
        (
            r#"$eval('function($x){ $x{1: 2} }')({"a": 1})"#,
            "T1003",
            34,
            "(",
        ),
        // The function it calls is the expression's.
        (
            "$eval('function($g){ [$g()] }')(function(){ -'a' })",
            "D1002",
            45,
            "-",
        ),
    ] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(Some(&json!({})), &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), code, "{source}: {err}");
        assert_eq!(err.position(), Some(position), "{source}: {err}");
        assert_eq!(err.token().as_deref(), Some(token), "{source}: {err}");
        assert!(err.span().is_some(), "{source}: {err}");
    }
}

/// The errors of a group-by are after its `{`, as in jsonata-js 2.3.3, and span the clause: they
/// were at the first step of the path it follows, which may be lines above (0.41 #12).
#[test]
fn a_group_by_has_its_errors_at_its_brace() {
    let input = json!({"items": [{"price": 1, "a": {"b": 2}}, {"price": 1}]});
    for (source, code, position) in [
        ("items{price: 1}", "T1003", 6),
        ("items[price=1]^(price){'a': 1, 'a': 2}", "D1009", 23),
        ("items[0]{'a': 1, 'a': 2}", "D1009", 9),
        ("items.a{b: 1}.x", "T1003", 8),
        ("${$: 1}", "T1003", 2),
        ("(items.price){$: 1}", "T1003", 14),
        ("$sum(items.price){$: 1}", "T1003", 18),
        ("items@$i.$i{$: 1}", "T1003", 12),
        ("items{'x': $count($){$: 1}}", "T1003", 21),
        // In UTF-16 units, as every position.
        ("'é𝄞' & items{$: 1}", "T1003", 14),
        // An object constructor is itself after its `{`.
        ("  {'a': 1, 'a': 2}", "D1009", 3),
    ] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(Some(&input), &Bindings::new())
            .unwrap_err();
        assert_eq!(
            (err.code(), err.position()),
            (code, Some(position)),
            "{source}"
        );
        let span = err.span().unwrap();
        assert!(source[span.start..].starts_with('{'), "{source}: {span:?}");
        assert!(source[..span.end].ends_with('}'), "{source}: {span:?}");
    }
}

#[test]
fn guardrails_stop_runaway_evaluations() {
    let deep = Expression::compile("($f := function($n){ 1 + $f($n + 1) }; $f(0))").unwrap();
    let options = Options::new().max_depth(500);
    let err = deep
        .evaluate_with(None, &Bindings::new(), &options)
        .unwrap_err();
    assert_eq!(err.code(), "D1011");

    let forever = Expression::compile("($f := function($n){ $f($n + 1) }; $f(0))").unwrap();
    let options = Options::new().timeout(Duration::from_millis(50));
    let err = forever
        .evaluate_with(None, &Bindings::new(), &options)
        .unwrap_err();
    assert_eq!(err.code(), "D1012");
}

#[test]
fn recursion_through_native_callbacks_is_bounded() {
    // The lambda's body is a tail call, so no expression stays on the stack between levels:
    // only the calls back from the native function count toward the depth.
    for callback in [
        "$map([$n], function($v){ $f($v) })",
        "$filter([$n], function($v){ $f($v) })",
        "$reduce([1, 2], function($a, $v){ $f($v) })",
        "$sort([1, 2], function($a, $b){ $f($n) })",
        "$sift({'a': 1}, function($v){ $f($v) })",
        "$each({'a': 1}, function($v){ $f($v) })",
        "$single([$n], function($v){ $f($v) })",
        "$replace('a', /a/, function($m){ $f($n) })",
        "$replace('a', function($s){ $f($n) }, 'b')",
    ] {
        let source = format!("($f := function($n){{ {callback} }}; $f(0))");
        let options = Options::new().max_depth(2_000);
        let err = Expression::compile(&source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), &options)
            .unwrap_err();
        assert_eq!(err.code(), "D1011", "{source}");
    }
}

/// Deep recursion on a small stack runs on new segments of stack and comes back from them, more
/// than once in an evaluation and through functions called back: each segment's floor is kept
/// while it runs, and the caller's put back (0.32 #3).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn deep_recursion_grows_the_stack_and_returns() {
    let run = || {
        let options = Options::new().max_depth(200_000);
        for (source, expected) in [
            (
                "($f := function($n){ $n = 0 ? 0 : 1 + $f($n - 1) }; [$f(20000), $f(20000)])",
                json!([20000, 20000]),
            ),
            (
                "($f := function($n){ $n = 0 ? 0 : 1 + $map([$n - 1], function($v){ $f($v) })[0] }; \
                 $f(5000) + $f(5000))",
                json!(10000),
            ),
        ] {
            let result = Expression::compile(source)
                .unwrap()
                .evaluate_with(None, &Bindings::new(), &options)
                .unwrap();
            assert_eq!(result, Some(expected), "{source}");
        }
    };
    std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// Runs `f` with the stack used down to a little above the floor of [`jlens_core::stack::floor`],
/// where an evaluation finds only the headroom the evaluator keeps.
#[cfg(not(target_arch = "wasm32"))]
fn near_the_floor<R>(f: impl FnOnce() -> R) -> R {
    #[inline(never)]
    fn down<R>(floor: usize, f: impl FnOnce() -> R) -> R {
        let page = [0u8; 1024];
        let here = std::hint::black_box(&page) as *const _ as usize;
        if here < floor.saturating_add(8 << 10) {
            f()
        } else {
            down(floor, f)
        }
    }
    down(jlens_core::stack::floor(), f)
}

/// The patterns of the review of `ab70df7` whose compiling or matching recursed past the stack
/// the evaluator keeps, which `jlens-regress` does without a guard: each runs on threads of 192
/// KiB to 1 MiB, from the thread's start and from a little above the evaluator's floor
/// (0.40 #26). So do patterns whose groups hold a `)` that closes none, escaped or in a class,
/// which would hide how deep they nest; the `(` in a class after it is for the scan of the
/// literal, which looks for its end where they balance (0.40 #70).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn regular_expressions_run_on_small_stacks() {
    let nested = |open: &str, close: &str, n| format!("{}a{}", open.repeat(n), close.repeat(n));
    let alternatives = format!(
        "{}x{}",
        format!("(b|{}a", "b|".repeat(1022)).repeat(254),
        ")+".repeat(254)
    );
    // Where a match may begin is looked for in every group, as none starts with a character of
    // its own (0.40 #64): what takes the most stack, tried on the smallest alone, as it is 2 MB.
    let starts = format!(
        "{}a{}",
        format!("(?:{}", "b|".repeat(4095)).repeat(254),
        ")".repeat(254)
    );
    let cases = [
        (nested("(?=", ")", 255), true),
        (nested("(?<=", ")", 255), true),
        (nested("(?!(?!", "))", 127), true),
        (nested("([)]?", "[(]?)", 250), true),
        (nested("(?:\\)?[\\])]?", "[(]?)", 250), true),
        (alternatives, false),
    ];
    let largest = (starts, true);
    for kib in [192, 256, 384, 512, 1024] {
        let smallest = (kib == 192).then_some(&largest);
        for (pattern, expected) in cases.iter().chain(smallest) {
            let source = format!(
                "$contains(\"{}\", /{pattern}/)",
                if *expected { "a" } else { "x" }
            );
            let runs = [(false, false), (true, false), (false, true), (true, true)];
            let runs = runs.map(|(at_the_floor, limited)| {
                // Compiled again each time, so that its literal compiles where it is evaluated.
                let expr = Expression::compile(&source).unwrap();
                let run = move || {
                    // With a limit the matcher polls it, in frames of another size.
                    let options = match limited {
                        true => Options::new().timeout(Duration::from_secs(600)),
                        false => Options::new(),
                    };
                    let evaluate = || {
                        expr.evaluate_with(None, &Bindings::new(), &options)
                            .unwrap()
                    };
                    if at_the_floor {
                        near_the_floor(evaluate)
                    } else {
                        evaluate()
                    }
                };
                std::thread::Builder::new()
                    .stack_size(kib << 10)
                    .spawn(run)
                    .unwrap()
            });
            for run in runs {
                assert_eq!(
                    run.join().unwrap(),
                    Some(json!(expected)),
                    "{kib} KiB, {}",
                    &pattern[..12]
                );
            }
        }
    }
}

#[test]
fn guardrails_stop_catastrophic_regexes() {
    // Without a limit this match would backtrack for years (ADR 0009).
    let source = format!("$contains('{}!', /^(a+)+$/)", "a".repeat(40));
    let expr = Expression::compile(&source).unwrap();

    let options = Options::new().timeout(Duration::from_millis(50));
    let started = std::time::Instant::now();
    let err = expr
        .evaluate_with(None, &Bindings::new(), &options)
        .unwrap_err();
    assert_eq!(err.code(), "D1012");
    assert!(started.elapsed() < Duration::from_secs(2));

    let token = jlens_core::CancelToken::new();
    let options = Options::new().cancel_token(token.clone());
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        token.cancel();
    });
    let err = expr
        .evaluate_with(None, &Bindings::new(), &options)
        .unwrap_err();
    assert_eq!(err.code(), "U1003");
    canceller.join().unwrap();
}

/// A match object copies the text of each of its groups: 250 of them one within another over 2 MB
/// copied 500 MB after the last look at the clock, in 0.2 s under a timeout of 50 ms (0.40 #70).
#[test]
fn copying_the_groups_of_a_match_reads_the_clock() {
    // A backreference compares its text at once, so that the search takes little of the time in a
    // debug build too.
    let re = format!(r"/{}(a{{1000}})\250*{}/", "(".repeat(249), ")".repeat(249));
    let input = json!("a".repeat(2_000_000));
    let run = |source: String, options: Options| {
        let expr = Expression::compile(&source).unwrap();
        let started = std::time::Instant::now();
        let result = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
        (started.elapsed(), result)
    };
    // Time for the search, which reads the clock too, and for little more.
    let (search, _) = run(format!("$contains($, {re})"), Options::new());
    let timeout = search * 3 / 2;
    let options = Options::new().timeout(timeout);
    let (took, result) = run(format!("$count($match($, {re}, 1))"), options);
    // A machine may copy them all in time.
    assert!(
        result.as_ref().is_err_and(|e| e.code() == "D1012") || took < 2 * timeout,
        "{took:?} within {timeout:?}: {result:?}"
    );
}

/// Compiling a regular expression asks the limits as a match does: under a timeout of 50 ms the
/// first pattern stopped at 9.3 s and the second at 2.4 (0.40 #64). What a limit stopped is
/// compiled again by the next evaluation. Two of them take 20 ms in all in a release build.
#[test]
fn guardrails_stop_a_regex_being_compiled() {
    let classes = |n: u32| -> String {
        let c = |c: u32| char::from_u32(c).unwrap();
        (0..n)
            .map(|i| format!(r"[\p{{C}}{}{}]", c(0x4e00 + i), c(0x20000 + i)))
            .collect()
    };
    let nested = |body: &str| format!("{}{body}{}", "(?:".repeat(250), "x)".repeat(250));
    for (pattern, flags) in [
        (r"\p{C}".repeat(50_000), "iu"),
        (classes(11_000), "iu"),
        (nested(&"a.".repeat(100_000)), ""),
        ("[a]|".repeat(50_000), "i"),
        (r"\p{RGI_Emoji}".repeat(25), "iv"),
    ] {
        let literal = format!("/{pattern}/{flags}");
        for source in [format!("$contains('a', {literal})"), "$eval($text)".into()] {
            let expr = Expression::compile(&source).unwrap();
            let bindings = Bindings::new().var("text", json!(format!("$contains('a', {literal})")));
            let stopped = |err: jlens_core::Error, taken: Duration, code: &str| {
                let start: String = literal.chars().take(12).collect();
                assert_eq!(err.code(), code, "{start}, {taken:?}");
                // Steps bound the work, not the time: 1,000 take a second in a debug build.
                let timed = code != "U1006";
                assert!(
                    !timed || taken < Duration::from_secs(2),
                    "{start}, {code}, {taken:?}"
                );
            };
            let stops = |options: &Options, code: &str| {
                let started = std::time::Instant::now();
                let err = expr.evaluate_with(None, &bindings, options).unwrap_err();
                stopped(err, started.elapsed(), code);
            };
            let timeout = Options::new().timeout(Duration::from_millis(5));
            stops(&timeout, "D1012");
            stops(&timeout, "D1012");
            stops(&Options::new().max_steps(1_000), "U1006");
            // Another thread cancels it. One that a busy machine wakes too late finds the pattern
            // compiled, which the expression keeps, so a new one is tried again.
            let cancelled = (0..5).find_map(|_| {
                let expr = Expression::compile(&source).unwrap();
                let token = jlens_core::CancelToken::new();
                let options = Options::new().cancel_token(token.clone());
                let canceller = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(5));
                    token.cancel();
                });
                let started = std::time::Instant::now();
                let result = expr.evaluate_with(None, &bindings, &options);
                let taken = started.elapsed();
                canceller.join().unwrap();
                Some((result.err()?, taken))
            });
            let (err, taken) = cancelled.expect("compiled before each of the cancels");
            stopped(err, taken, "U1003");
        }
    }

    let pattern = r"\p{L}".repeat(500);
    let expr = Expression::compile(&format!("$contains($, /^{pattern}$/iu)")).unwrap();
    let text = json!("é".repeat(500));
    let evaluate = |options: &Options| expr.evaluate_with(Some(&text), &Bindings::new(), options);
    let token = jlens_core::CancelToken::new();
    let stopped = evaluate(&Options::new().max_steps(100).cancel_token(token));
    assert_eq!(stopped.unwrap_err().code(), "U1006");
    assert_eq!(evaluate(&Options::new()).unwrap(), Some(json!(true)));
}

#[test]
fn a_regex_backtrack_stack_has_a_limit() {
    // Each iteration pushes a few entries to backtrack: the stack would take gigabytes. It
    // fails with or without limits, however few steps are left.
    let expr = Expression::compile("$contains('', /(){100000000}/)").unwrap();
    for options in [Options::new(), Options::new().max_steps(1_000_000_000)] {
        let err = expr
            .evaluate_with(None, &Bindings::new(), &options)
            .unwrap_err();
        assert_eq!(err.code(), "U1001");
    }
    // A step limit stops the iterations before.
    let source = format!("$contains('', /({}){{1025}}/)", "()".repeat(10_000));
    let err = Expression::compile(&source)
        .unwrap()
        .evaluate_with(None, &Bindings::new(), &Options::new().max_steps(100))
        .unwrap_err();
    assert_eq!(err.code(), "U1006");
}

#[test]
fn the_application_sets_the_regex_backtrack_stack_limit() {
    let input = json!("ab".repeat(1_000));
    let bindings = Bindings::new();
    // Every way to run a regex: a literal applied, its next(), and the functions over matches.
    for source in [
        "/^(a|b)*$/($)",
        "/(a|b)*$/($).next()",
        "$contains($, /^(a|b)*$/)",
        "$match($, /^(a|b)*$/)",
        "$replace($, /^(a|b)*$/, 'x')",
        "$split($, /^(a|b)*$/)",
    ] {
        let expr = Expression::compile(source).unwrap();
        for timeout in [None, Some(Duration::from_secs(60))] {
            let with = |options: Options| match timeout {
                Some(t) => options.timeout(t),
                None => options,
            };
            let low = with(Options::new().max_backtrack_stack(1_000));
            let err = expr
                .evaluate_with(Some(&input), &bindings, &low)
                .unwrap_err();
            assert_eq!(err.code(), "U1001", "{source}");
            let high = with(Options::new().max_backtrack_stack(100_000));
            expr.evaluate_with(Some(&input), &bindings, &high)
                .unwrap_or_else(|e| panic!("{source}: {e}"));
        }
    }
    // Above the default: 1.8 million characters take more entries than it allows.
    let input = json!("ab".repeat(900_000));
    let expr = Expression::compile("$contains($, /^(a|b)*$/)").unwrap();
    let err = expr
        .evaluate_with(Some(&input), &bindings, &Options::new())
        .unwrap_err();
    assert_eq!(err.code(), "U1001");
    let high = Options::new().max_backtrack_stack(1 << 24);
    let found = expr.evaluate_with(Some(&input), &bindings, &high).unwrap();
    assert_eq!(found, Some(json!(true)));
}

/// A loop over one character holds one entry however long its text, also when the evaluation
/// has limits to poll: each 65,536 characters took one then, and a low limit went unseen.
#[test]
fn the_regex_backtrack_stack_is_the_same_with_and_without_a_timeout() {
    let input = json!("a".repeat(1_200_000));
    let expr = Expression::compile("$contains($, /^a*/)").unwrap();
    let outcome = |options: Options| {
        expr.evaluate_with(Some(&input), &Bindings::new(), &options)
            .map_err(|e| e.code().to_owned())
    };
    let limited = || Options::new().max_backtrack_stack(10);
    let expected = if cfg!(debug_assertions) {
        // The engine's debug build takes an entry each 75 characters, to test the limit.
        Err("U1001".to_owned())
    } else {
        Ok(Some(json!(true)))
    };
    assert_eq!(outcome(limited()), expected);
    assert_eq!(
        outcome(limited().timeout(Duration::from_secs(60))),
        expected
    );
    assert_eq!(outcome(limited().max_steps(1_000_000)), expected);
    assert_eq!(outcome(Options::new()), Ok(Some(json!(true))));
}

/// `$eval` reports an error of its text as `D3121`, but a limit of the evaluation passes
/// through, located at the call of `$eval` as `D3121` is.
#[test]
fn eval_lets_the_limits_of_the_evaluation_through() {
    let run = |text: &str, options: &Options| {
        let source = format!("1 + $eval({})", serde_json::to_string(text).unwrap());
        Expression::compile(&source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), options)
            .unwrap_err()
    };
    let wrapped = run("1 + 'a'", &Options::new());
    assert_eq!(wrapped.code(), "D3121");

    let forever = "($f := function($n){ $f($n + 1) }; $f(0))";
    // A text of two million bytes that ends in a syntax error, which a limit reached as it is
    // parsed comes before (0.40 #71).
    let long = format!("[{}1)", "1,".repeat(1_000_000));
    assert_eq!(run(&long, &Options::new()).code(), "D3120");
    let token = jlens_core::CancelToken::new();
    let cancel = || {
        let token = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            token.cancel();
        })
    };
    let cancelled = Options::new().cancel_token(token.clone());
    let mut canceller = None;
    for (text, options, code) in [
        (
            "($f := function($n){ 1 + $f($n + 1) }; $f(0))",
            Options::new().max_depth(500),
            "D1011",
        ),
        (
            forever,
            Options::new().timeout(Duration::from_millis(50)),
            "D1012",
        ),
        ("[1..1000]", Options::new().max_array_length(100), "U1001"),
        (
            &long,
            Options::new().timeout(Duration::from_millis(20)),
            "D1012",
        ),
        (&long, Options::new().max_steps(4_000), "U1006"),
        (forever, cancelled, "U1003"),
        (
            "$sum([1..10].($ * 2))",
            Options::new().max_steps(10),
            "U1006",
        ),
    ] {
        // The token is cancelled while `$eval` runs, not before the evaluation starts.
        if code == "U1003" {
            canceller = Some(cancel());
        }
        let err = run(text, &options);
        assert_eq!(err.code(), code, "{text:.80}");
        assert_eq!(err.position(), wrapped.position(), "{text:.80}");
        assert_eq!(err.token(), wrapped.token(), "{text:.80}");
    }
    canceller.unwrap().join().unwrap();
}

/// The `value` of an error of `$eval` quotes the message of its text's error whole up to the
/// bound of any error's `value`, 64 KiB or the limit on a result, and a part of it past that. A
/// call of `$eval` around another gives the inner error once it no longer fits: each quoted the
/// one before whole, as JSON text, whose quotes double, past every limit (0.40 #71).
#[test]
fn eval_quotes_a_bounded_part_of_a_message() {
    let run = |source: &str, options: &Options| {
        let expr = Expression::compile(source).unwrap();
        expr.evaluate_with(None, &Bindings::new(), options)
            .unwrap_err()
    };
    let value =
        |error: &jlens_core::Error| error.detail("value").unwrap().as_str().unwrap().to_owned();
    const LIMIT: usize = 64 * 1024;

    let nested = |levels: usize| {
        let source = format!(
            "($f := function($n) {{ $n = 0 ? $error('no') : $eval('$f(' & ($n - 1) & ')') }}; \
             $f({levels}))"
        );
        run(&source, &Options::new())
    };
    // As jsonata-js, while the message is short.
    let mut quoted = "no".to_owned();
    for levels in 1..=10 {
        let error = nested(levels);
        assert_eq!((error.code(), &value(&error)), ("D3121", &quoted));
        quoted = error.message();
    }
    let at_ten = nested(10);
    for levels in [14, 15, 16, 20, 60, 180] {
        let error = nested(levels);
        assert_eq!(error.code(), "D3121", "{levels} levels");
        // Whole messages only, down to the error the text met first.
        let quoted = value(&error);
        assert!(quoted.len() <= LIMIT, "{} bytes at {levels}", quoted.len());
        assert!(
            quoted.ends_with('"') && quoted.contains(r#"eval: \"#),
            "{quoted:.200}"
        );
        assert!(quoted.len() > value(&at_ten).len());
        // Where the call of the expression is, as at any depth.
        assert_eq!(error.position(), at_ten.position());
    }

    // The error of a text, and a syntax error, whose own message is long. Each `é` is two bytes,
    // so that the bound falls inside one at one of the two lengths before them.
    for (source, code) in [
        ("$eval(\"$error($pad('', 100000, 'é'))\")", "D3121"),
        ("$eval(\"$error('a' & $pad('', 100000, 'é'))\")", "D3121"),
        ("$eval('(1 `' & $pad('', 100000, 'é') & '`)')", "D3120"),
        ("$eval('(1 `a' & $pad('', 100000, 'é') & '`)')", "D3120"),
        // Quoted by the call around it, whose text's error it is.
        (
            r#"$eval("$eval('(1 `' & $pad('', 100000, 'é') & '`)')")"#,
            "D3121",
        ),
    ] {
        for (options, limit) in [
            (Options::new(), LIMIT),
            (Options::new().max_result_size(1_000_000), LIMIT),
            (Options::new().max_result_size(300), 300),
        ] {
            let error = run(source, &options);
            assert_eq!(error.code(), code, "{source}");
            let quoted = value(&error);
            let kept = quoted.strip_suffix('…').expect("cut");
            assert!(kept.ends_with('é'), "{source}: {kept:.80}");
            assert!(
                (limit - 1..=limit).contains(&kept.len()),
                "{source}: {}",
                kept.len()
            );
        }
    }
}

#[test]
fn deeply_nested_regexes_are_syntax_errors() {
    // regress 0.10.5 overflowed the stack parsing this; 0.12.0 caps the nesting.
    let source = format!("/{}a{}/", "(".repeat(50_000), ")".repeat(50_000));
    let err = Expression::compile(&source)
        .and_then(|e| e.evaluate(None, &Bindings::new()))
        .unwrap_err();
    assert_eq!(err.code(), "S0302");
}

#[test]
fn jsonata_js_quirks_that_expose_javascript_are_dropped() {
    let input = json!({"o": {"a": 1}, "list": [1, [null, []], true]});
    // A regex applied to a value that is not a string gives undefined, not a match of
    // JavaScript's `String(value)`.
    for expr in [
        r"0 ~> /\d+/",
        r"missing ~> /\w+/",
        r"o ~> /\[.*\]/",
        "list ~> /.+/",
    ] {
        assert_eq!(eval(expr, input.clone()), None, "{expr}");
    }
    assert_eq!(eval("('abc' ~> /b/).match", json!(null)), Some(json!("b")));
    // A grouping separator needs a digit on its left.
    let formatted =
        |n: i32, picture: &str| eval(&format!("$formatNumber({n}, '{picture}')"), json!(null));
    for (n, expected) in [
        (0, "0"),
        (12, "12"),
        (123, "123"),
        (1234, "1,234"),
        (12345, "12,345"),
        (123456, "1,23,456"),
        (1234567, "12,34,567"),
        (-1234, "-1,234"),
    ] {
        assert_eq!(formatted(n, "#,##,##0"), Some(json!(expected)), "{n}");
    }
    assert_eq!(formatted(1234, "#,##,##0.00"), Some(json!("1,234.00")));
    assert_eq!(formatted(1, "0,000"), Some(json!("0,001")));
    // The options that are strings are taken whole, an empty one too, as in jsonata-js; those
    // that are characters take the first of the string and keep the default for an empty one.
    for (expr, expected) in [
        ("$formatNumber(-5, '0', {'minus-sign': ''})", json!("5")),
        ("$formatNumber(-5, '0', {'minus-sign': '--'})", json!("--5")),
        (
            "$formatNumber(-0.012, '0.0e0', {'minus-sign': ''})",
            json!("1.2e2"),
        ),
        ("$formatNumber(1e308, '0%', {'infinity': ''})", json!("%")),
        (
            "$formatNumber(1234.5, '#,##0.00', {'decimal-separator': ''})",
            json!("1,234.50"),
        ),
        (
            "$formatNumber(1234.5, '#,##0x00', {'decimal-separator': 'xy'})",
            json!("1,234x50"),
        ),
    ] {
        assert_eq!(eval(expr, json!(null)), Some(expected), "{expr}");
    }
    // `$substringBefore` and `$substringAfter` without `chars` give the string unchanged.
    let text = json!("a-undefined-b");
    assert_eq!(
        eval("$substringBefore($, missing)", text.clone()),
        Some(text.clone())
    );
    assert_eq!(
        eval("$substringAfter($, missing)", text.clone()),
        Some(text.clone())
    );
    assert_eq!(
        eval("$substringAfter($, '-')", text),
        Some(json!("undefined-b"))
    );
}

/// A group-by ends its path (jsonata-js#838, in 2.3.0), as if the path were in
/// parentheses: it is evaluated for each item of its input, as a block is, so a group-by that
/// reads an array of several objects groups each one. The suite has #838's other cases.
#[test]
fn a_group_by_followed_by_a_step_is_evaluated_for_each_item_as_jsonata_js_2_3_does() {
    let orders = json!({"orders": [
        {"c": "A", "lines": [{"p": "w", "q": 1}]},
        {"c": "A", "lines": [{"p": "w", "q": 2}]}
    ]});
    assert_eq!(
        eval("orders{c: lines{p: $sum(q)}.w}", orders),
        Some(json!({"A": [1, 2]}))
    );
    let lookup = json!({"lk": [{"k": "x", "v": 5}], "orders": [{"c": "A"}, {"c": "A"}]});
    assert_eq!(
        eval("orders{c: $$.lk{k: $sum(v)}.x}", lookup),
        Some(json!({"A": [5, 5]}))
    );
    // A grouped path that starts with an array constructor is evaluated once, and the step
    // after it reads nothing from the object it builds, as the same path in parentheses gives.
    for expr in [
        "[{'a': {'k': 'x', 'v': 1}}, {'a': {'k': 'x', 'v': 2}}].a{k: $sum(v)}.x",
        "([{'a': {'k': 'x', 'v': 1}}, {'a': {'k': 'x', 'v': 2}}].a{k: $sum(v)}).x",
    ] {
        assert_eq!(eval(expr, json!({})), None, "{expr}");
    }
}

/// `$toMillis` reads month and day names, and `am` and `pm`, in any case, as jsonata-js's pull
/// request #875 does (merged after 2.3.3, which fails with `D3136`; its cases are the suite's
/// `monthNameCase.json`), and roman numerals too.
/// A name it does not know is missing, so the picture lacks a part, where jlens before 0.36 read
/// January or ignored the word.
#[test]
fn to_millis_reads_names_in_any_case() {
    for (expr, millis) in [
        (
            "$toMillis('27 APRIL 2008', '[D1] [MN] [Y0001]')",
            1_209_254_400_000_u64,
        ),
        (
            "$toMillis('27 april 2008', '[D1] [Mn] [Y0001]')",
            1_209_254_400_000,
        ),
        (
            "$toMillis('2 FEB 2012', '[D1] [MN,3-3] [Y0001]')",
            1_328_140_800_000,
        ),
        (
            "$toMillis('MONDAY 2 APRIL 2018', '[FN] [D1] [MN] [Y0001]')",
            1_522_627_200_000,
        ),
        (
            "$toMillis($fromMillis(1522159380000, '[D1] [MN] [Y0001] [h]:[m01] [PN]'), '[D1] [MN] [Y0001] [h]:[m01] [PN]')",
            1_522_159_380_000,
        ),
        ("$toMillis('MMXVIII-12', '[YI]-[M01]')", 1_543_622_400_000),
        ("$toMillis('mmxviii-12', '[YI]-[M01]')", 1_543_622_400_000),
    ] {
        assert_eq!(eval(expr, json!(null)), Some(json!(millis)), "{expr}");
    }
    for expr in [
        "$toMillis('27 Apri 2008', '[D1] [MNn] [Y0001]')",
        "$toMillis('2020-01-01 10:00 xx', '[Y0001]-[M01]-[D01] [h]:[m01] [P]')",
        "$toMillis('2020-01-01 10:00 constructor', '[Y0001]-[M01]-[D01] [h]:[m01] [P]')",
    ] {
        let error = Expression::compile(expr)
            .unwrap()
            .evaluate(None, &Bindings::new())
            .unwrap_err();
        assert_eq!(error.code(), "D3136", "{expr}");
    }
}

#[test]
fn quirks_found_by_the_differential_tests_match_jsonata_js() {
    // `$base64decode` ignores every character that is not a Base64 digit, outside Latin-1 too,
    // as Node's `Buffer` does since 22.24: before, `𝄞` (U+D834 U+DD1E) was read as the digit
    // `4` and an ignored byte, `Ł` (U+0141) as `A`.
    let decoded = |s: &str| eval(&format!("$base64decode('{s}')"), json!(null));
    assert_eq!(decoded("hello 𝄞"), decoded("hello"));
    assert_eq!(decoded("helloŁ"), decoded("hello"));
    assert_eq!(decoded("QUĴJD"), Some(json!("ABC")));
    assert_eq!(decoded("QUÿJD"), Some(json!("ABC")));
    assert_eq!(decoded("aĀb"), Some(json!("i")));
}

#[test]
fn order_by_evaluates_each_key_once_per_item() {
    use jlens_core::HostFunction;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let bindings = Bindings::new().function(
        "key",
        HostFunction::new(1, move |args, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            Ok(args[0].clone())
        }),
    );
    let run = |expr: &str, input: Value| {
        calls.store(0, Ordering::Relaxed);
        let result = Expression::compile(expr)
            .unwrap()
            .evaluate(Some(&input), &bindings)
            .unwrap();
        (result, calls.load(Ordering::Relaxed))
    };

    let input = json!([5, 3, 8, 1, 9, 2, 7, 4, 6, 0]);
    assert_eq!(
        run("$^($key($))", input),
        (Some(json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9])), 10)
    );
    // A second term is evaluated only for the items that tie on the first.
    let input = json!([
        {"a": 2, "b": "x"}, {"a": 1, "b": "z"}, {"a": 2, "b": "w"}, {"a": 3, "b": "y"}
    ]);
    assert_eq!(
        run("$^($key(a), $key(b)).b", input),
        (Some(json!(["z", "w", "x", "y"])), 6)
    );
    // Tuple streams bind each item's variables for its keys.
    let input = json!({"items": [{"n": 2}, {"n": 1}, {"n": 3}]});
    assert_eq!(
        run("items@$i^($key($i.n)).$i.n", input),
        (Some(json!([1, 2, 3])), 3)
    );
}

#[test]
fn order_by_raises_the_first_error_jsonata_js_raises() {
    // The halves of the merge sort are sorted first, so the last two items are compared before
    // the first one is: these are the codes jsonata-js 2.2.2 raises.
    for (input, code) in [
        (json!([{"a": 1}, {"a": "x"}]), "T2007"),
        (json!([{"a": 1}, {"a": "x"}, {"a": true}]), "T2008"),
        (json!([{"a": true}, {"a": "x"}, {"a": 1}]), "T2007"),
        (json!([{"a": "x"}, {"a": 1}, {"a": [1]}]), "T2008"),
    ] {
        let err = Expression::compile("$^(a)")
            .unwrap()
            .evaluate(Some(&input), &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), code, "{input}");
    }
}

#[test]
fn order_by_swaps_nan_keys_both_ways_as_jsonata_js() {
    // jsonata-js compares keys with `===` and `<`: a NaN key is neither equal to nor less than
    // another, so the comparison asks for a swap either way. These are its 2.2.2 results.
    let digits = json!([5, 3, 8, 1, 9, 2, 7, 4, 6, 0]);
    for (expr, input, expected) in [
        ("$^(0 / 0)", json!([1, 2, 3, 4, 5]), json!([5, 4, 3, 2, 1])),
        (
            "$^(>(0 / 0))",
            json!([1, 2, 3, 4, 5]),
            json!([1, 2, 3, 4, 5]),
        ),
        (
            "$^($parseInteger('x', 'w'))",
            json!([1, 2, 3]),
            json!([3, 2, 1]),
        ),
        (
            "$^($ = 3 ? 0 / 0 : $)",
            digits.clone(),
            json!([0, 1, 2, 4, 6, 7, 8, 9, 3, 5]),
        ),
        (
            "$^(>($ = 3 ? 0 / 0 : $))",
            digits.clone(),
            json!([9, 8, 7, 6, 5, 3, 4, 2, 1, 0]),
        ),
        (
            "$^($ % 2 = 0 ? 0 / 0 : $)",
            digits,
            json!([0, 6, 4, 1, 3, 5, 7, 2, 9, 8]),
        ),
        // The next term is never reached: the first one never ties.
        (
            "$^(0 / 0, >$)",
            json!([1, 2, 3, 4, 5]),
            json!([5, 4, 3, 2, 1]),
        ),
        // Undefined keys still go last.
        (
            "$^($ = 2 ? undefined : 0 / 0)",
            json!([1, 2, 3, 4]),
            json!([4, 3, 1, 2]),
        ),
    ] {
        assert_eq!(eval(expr, input), Some(expected), "{expr}");
    }
}

#[test]
fn group_by_joins_each_group_as_jsonata_js_appends_it() {
    // The results of jsonata-js 2.2.2: a group of one item keeps it as it is, and the arrays
    // of a larger group are flattened one level.
    let tuples = json!({"items": [{"t": "a", "c": 1}, {"t": "b", "c": 2}, {"t": "a", "c": 3}]});
    for (expr, input, expected) in [
        (
            r#"${"x": $}"#,
            json!([[1, 2], [3]]),
            json!({"x": [1, 2, 3]}),
        ),
        (r#"${"x": $}"#, json!([[1, 2]]), json!({"x": [1, 2]})),
        (
            r#"${"x": $count($)}"#,
            json!([[1, 2], [3], 4]),
            json!({"x": 4}),
        ),
        (
            "items@$i{$i.t: $i.c}",
            tuples.clone(),
            json!({"a": [1, 3], "b": 2}),
        ),
        ("items#$p{t: $p}", tuples, json!({"a": [0, 2], "b": 1})),
        (
            "items@$i{$i.t: $i}",
            json!({"items": [{"t": "a", "c": [1, 2]}, {"t": "a", "c": 3}]}),
            json!({"a": [{"t": "a", "c": [1, 2]}, {"t": "a", "c": 3}]}),
        ),
    ] {
        assert_eq!(eval(expr, input), Some(expected), "{expr}");
    }
}

#[test]
fn a_tuple_binds_each_of_its_fields() {
    // A tuple's frame is made at the number of its fields: one name, a list up to eight, a
    // table past it. Each step binds one more, as jsonata-js 2.2.2 does.
    let input = json!({"v": [3, 4]});
    for k in 1..=10 {
        let names: Vec<String> = (1..=k).map(|i| format!("$x{i}")).collect();
        let steps = names
            .iter()
            .map(|n| format!("v@{n}"))
            .collect::<Vec<_>>()
            .join(".");
        let last = &names[k - 1];
        let all = names.join(", ");
        // Each tuple, in order, the first name the outermost; the filter binds them too. Each
        // tuple gives its own array, as in jsonata-js since its pull request #841 (2.2.2
        // flattened them); a single tuple's array is the path's one value.
        let tuples: Vec<Vec<i64>> = (0..1 << k)
            .filter(|t| t & 1 == 1)
            .map(|t| (0..k).rev().map(move |i| 3 + (t >> i & 1)).collect())
            .collect();
        let expected = match tuples.as_slice() {
            [one] => json!(one),
            _ => json!(tuples),
        };
        let expr = format!("[{steps}[{last} = 4].[{all}]]");
        assert_eq!(eval(&expr, input.clone()), Some(expected), "{expr}");
        // A group's frame binds each field of the tuples it merges.
        let expr = format!("{steps}{{$string($x1): $count({last})}}");
        let half = 1 << (k - 1);
        assert_eq!(
            eval(&expr, input.clone()),
            Some(json!({"3": half, "4": half})),
            "{expr}"
        );
    }
}

#[test]
fn an_order_by_keeps_the_tuple_stream() {
    // jsonata-js 2.3.0 gave a filter, group-by or second order-by after the sort its internal
    // tuples, unless the stream had a single item; jlens and 2.3.1 (pull request #886) keep the
    // tuple stream.
    let input = json!({"items": [{"p": 2, "t": "a"}, {"p": 1, "t": "b"}, {"p": 3, "t": "a"}]});
    for (expr, expected) in [
        ("items@$o^($o.p){'s': $o.p}", json!({"s": [1, 2, 3]})),
        ("items@$o^($o.p){$o.t: $o.p}", json!({"b": 1, "a": [2, 3]})),
        ("items@$o.{}^(1){'s': $}", json!({"s": [{}, {}, {}]})),
        ("items@$o^(>$o.p)[$o.p > 1].$o.t", json!(["a", "a"])),
        ("items#$i^(p)[$i > 0].p", json!([1, 3])),
        // jsonata-js keeps the first order ([1, 2, 3]): every key of the second is missing.
        ("items#$i^(p)^(>$i).p", json!([3, 1, 2])),
        // jsonata-js fails with T2008: `$` is a tuple, an object.
        ("items#$i.p^($)^(>$)", json!([3, 2, 1])),
        // jsonata-js leaves `$j` unbound: it binds a sort's position only when the sort starts
        // the stream, or through a stage (`items#$i^(p)[true]#$j`).
        ("items#$i^(p)#$j.($i * 10 + $j)", json!([10, 1, 22])),
        ("items@$o^($o.p)#$j.($j & $o.t)", json!(["0b", "1a", "2a"])),
        ("items#$i^(p)#$j[$j > 0].t", json!(["a", "a"])),
    ] {
        assert_eq!(eval(expr, input.clone()), Some(expected), "{expr}");
    }
}

#[test]
fn blocks_scope_the_variables_they_bind() {
    // Results from jsonata-js 2.2.2. A block binds in a frame of its own only when it may
    // bind; these check that the others still see, and never leak, the variables around them.
    for (expr, expected) in [
        ("($x := 1; ($x := 2); $x)", Some(json!(1))),
        ("($x := 1; ($y := 2; $x + $y))", Some(json!(3))),
        ("($x := 1; (($x := 2)); $x)", Some(json!(1))),
        ("($x := 1; ($x > 0 ? ($x := 5) : 0); $x)", Some(json!(1))),
        ("($x := 1; [1,2].($y := $); $y)", None),
        ("[1,2].($x := $; $x * 2)", Some(json!([2, 4]))),
        // Closures defined in a block.
        (
            "($f := ($n := 10; function($v){$v + $n}); [$f(1), $n])",
            Some(json!([11])),
        ),
        ("($g := (function(){ $y }); $y := 5; $g())", Some(json!(5))),
        // `$eval` binds in the frame of its caller, under any name.
        ("( $eval('$x := 5'); $x )", Some(json!(5))),
        ("( ($eval('$x := 5')); $x )", None),
        ("($e := $eval; ($e('$x := 5')); $x)", None),
        ("($e := $eval; ('$x := 5' ~> $e); $x)", None),
        ("($e := $eval; $e('($e(\"$z := 3\"); $z)'))", Some(json!(3))),
        ("($e := $eval; $e('(($e(\"$z := 3\")); $z)'))", None),
    ] {
        assert_eq!(eval(expr, json!({})), expected, "{expr}");
    }
}

#[test]
fn a_field_of_one_value_keeps_the_sequence_rules() {
    // Results from jsonata-js 2.2.2. A name evaluated on a value that is not an array is a
    // lookup; these check the sequence and singleton rules of the general path it skips.
    for (expr, input, expected) in [
        ("a", json!({"a": 1}), Some(json!(1))),
        ("a", json!({"a": null}), Some(json!(null))),
        ("a", json!({"a": [1]}), Some(json!([1]))),
        ("a", json!({"a": [1, [2, 3]]}), Some(json!([1, [2, 3]]))),
        ("a", json!({"a": []}), Some(json!([]))),
        ("a", json!({}), None),
        ("a", json!("text"), None),
        ("a[]", json!({"a": 1}), Some(json!([1]))),
        ("a[]", json!({"a": [1]}), Some(json!([1]))),
        ("[a]", json!({"a": 1}), Some(json!([1]))),
        ("[a]", json!({"a": [1]}), Some(json!([1]))),
        ("a[0]", json!({"a": 5}), Some(json!(5))),
        ("a[0]", json!({"a": [5, 6]}), Some(json!(5))),
        ("a{\"k\": $}", json!({"a": 1}), Some(json!({"k": 1}))),
        ("$count(a)", json!({"a": [1]}), Some(json!(1))),
        ("$type(a)", json!({"a": [1]}), Some(json!("array"))),
        (
            "a.(b)",
            json!({"a": [{"b": [1]}, {"b": [[2]]}]}),
            Some(json!([1, [2]])),
        ),
        (
            "items.(p)",
            json!({"items": [{"p": [1, 2]}, {"p": 3}, {}]}),
            Some(json!([1, 2, 3])),
        ),
        // Fields of constructed objects: a sequence, an array of arrays, a function.
        (
            "($o := {\"s\": [1,2].($ * 2)}; $o.(s))",
            json!({}),
            Some(json!([2, 4])),
        ),
        (
            "($o := {\"s\": [[1]]}; $o.(s))",
            json!({}),
            Some(json!([[1]])),
        ),
        (
            "($f := function(){1}; {\"f\": $f}.(f)())",
            json!({}),
            Some(json!(1)),
        ),
    ] {
        assert_eq!(eval(expr, input), expected, "{expr}");
    }
    let err = Expression::compile("items.(p * q)")
        .unwrap()
        .evaluate(
            Some(&json!({"items": [{"p": 2, "q": [5]}]})),
            &Bindings::new(),
        )
        .unwrap_err();
    assert_eq!(err.code(), "T2002");
}

#[test]
fn equality_with_a_string_literal_keeps_the_rules_of_equality() {
    // Results from jsonata-js 2.2.2. `=` and `!=` compare with a string literal without
    // building its value; these check the undefined, type and sequence rules.
    for (expr, input, expected) in [
        ("a = 'x'", json!({"a": "x"}), true),
        ("a != 'x'", json!({"a": "x"}), false),
        ("'x' = a", json!({"a": "x"}), true),
        ("'x' != a", json!({"a": "y"}), true),
        ("a = 'x'", json!({}), false),
        ("a != 'x'", json!({}), false),
        ("'x' != a", json!({}), false),
        ("a = 'x'", json!({"a": ["x"]}), false),
        ("a != 'x'", json!({"a": ["x"]}), true),
        ("a = '1'", json!({"a": 1}), false),
        ("a != '1'", json!({"a": 1}), true),
        ("a != 'x'", json!({"a": null}), true),
        ("'x' = 'x'", json!({}), true),
        ("a = 'x'[0]", json!({"a": "x"}), true),
        ("a.b = 'x'", json!({"a": [{"b": "x"}]}), true),
        ("a.b = 'x'", json!({"a": [{"b": "x"}, {"b": "x"}]}), false),
        ("a.b != 'x'", json!({"a": [{"b": "x"}, {"b": "x"}]}), true),
        ("a = ''", json!({"a": ""}), true),
        ("a = 'é'", json!({"a": "e\u{301}"}), false),
    ] {
        assert_eq!(eval(expr, input), Some(json!(expected)), "{expr}");
    }
    for source in ["$error('m') = 'x'", "'x' = $error('m')"] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(None, &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), "D3137", "{source}");
    }
    // The literal's depth counts as if it were evaluated: an audit takes the general path.
    for source in ["((a = 'x'))", "(('x' = a))"] {
        let expr = Expression::compile(source).unwrap();
        let input = json!({"a": "x"});
        for depth in 1..6 {
            let options = Options::new().max_depth(depth);
            let plain = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
            let (audited, _) = expr.evaluate_audited(
                Some(&input),
                &Bindings::new(),
                &options,
                &jlens_core::audit::AuditOptions::full(),
            );
            assert_eq!(
                format!("{plain:?}"),
                format!("{audited:?}"),
                "{source} {depth}"
            );
        }
    }
}

/// The detail of `D2016` is the padding's length as an integer, as jsonata-js prints it
/// (jsonata-js #832, in 2.3.0); before 0.28 it was `19999999.0`.
#[test]
fn a_pad_too_long_reports_its_length_as_an_integer() {
    let err = Expression::compile(r#"$pad("x", 20000000)"#)
        .unwrap()
        .evaluate(None, &Bindings::new())
        .unwrap_err();
    assert_eq!(err.code(), "D2016");
    assert_eq!(err.detail("value"), Some(&json!(19999999)));
    assert_eq!(
        eval(r#"$length($pad("x", -10000001))"#, json!(null)),
        Some(json!(10000001))
    );
}

/// A regex bound to a variable gives each call the same matches (jsonata-js #845, in 2.3.0;
/// in 2.2.2 its calls shared one `lastIndex`).
#[test]
fn a_regex_in_a_variable_serves_each_call_alike() {
    let expr = r#"( $input := "a,b,c"; $pattern := /[,-]/;
        [$replace($input, $pattern, "|"), $replace($input, $pattern, "|"), $replace($input, $pattern, "|")] )"#;
    assert_eq!(
        eval(expr, json!(null)),
        Some(json!(["a|b|c", "a|b|c", "a|b|c"]))
    );
}

/// Without `u` or `v`, `i` relates no two characters outside the Basic Multilingual Plane, as in
/// jsonata-js, whose patterns match UTF-16 code units; with them it does. The letters are
/// Deseret's long I, capital and small.
#[test]
fn case_outside_the_bmp_is_ignored_with_u_alone() {
    let text = json!("𐐀𐐨");
    let cases = [
        (r"$contains('𐐨', /𐐀/i)", json!(false)),
        (r"$match($, /[𐐨x]/i).index", json!(2)),
        (r"$contains($, /(𐐀)\1/i)", json!(false)),
        (r"$contains('𐐨', /𐐀/iu)", json!(true)),
        (r"$match($, /[𐐨x]/iu).index", json!([0, 2])),
        (r"$contains($, /(𐐀)\1/iv)", json!(true)),
        // In the BMP, `i` alone ignores case in any script.
        (r"$contains('ω', /Ω/i)", json!(true)),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, text.clone()), Some(expected), "{expr}");
    }
}

/// The flags `u` and `v`, an extension (jsonata-js rejects both with `S0202`): Unicode
/// properties for text in any script, `\w` still ASCII, and with `v` set operations on classes
/// and emoji sequences. A repeated flag, or `u` with `v`, is `S0302`, as JavaScript rejects them.
#[test]
fn the_flags_u_and_v_read_text_in_any_script() {
    let text = json!("Café Ωμέγα Москва 東京 🇧🇷 👍🏽");
    let cases = [
        (
            r"$match($, /\p{L}+/u).match",
            json!(["Café", "Ωμέγα", "Москва", "東京"]),
        ),
        (
            r"$match($, /\p{L}+/v).match",
            json!(["Café", "Ωμέγα", "Москва", "東京"]),
        ),
        (r"$match($, /\w+/u).match", json!("Caf")),
        (r"$match($, /\p{Script=Cyrillic}+/u).match", json!("Москва")),
        (
            r"$match($, /[\p{L}--\p{Script=Latin}]+/v).match",
            json!(["Ωμέγα", "Москва", "東京"]),
        ),
        (
            r"$match($, /[\p{L}&&\p{Script=Greek}]+/v).match",
            json!("Ωμέγα"),
        ),
        (
            r"$match($, /\p{RGI_Emoji}/v).(match & index)",
            json!(["🇧🇷21", "👍🏽26"]),
        ),
        (r"$match('ΣΊΣΥΦΟΣ', /σίσυφος/iu).match", json!("ΣΊΣΥΦΟΣ")),
        (
            r"$replace($, /[\p{L}--[a-z]]/v, '_')",
            json!("_af_ _____ ______ __ 🇧🇷 👍🏽"),
        ),
    ];
    for (expr, expected) in cases {
        assert_eq!(eval(expr, text.clone()), Some(expected), "{expr}");
    }
    for expr in [
        "$match('a', /a/ii)",
        "$match('a', /a/uv)",
        "$match('a', /a/vmu)",
        "$match('a', /[a-]/v)",
        r"$match('a', /\p{RGI_Emoji}/u)",
    ] {
        let err = Expression::compile(expr)
            .and_then(|e| e.evaluate(None, &Bindings::new()))
            .unwrap_err();
        assert_eq!(err.code(), "S0302", "{expr}");
    }
    assert_eq!(
        eval("$match('a-', /[a-]+/u).match", json!(null)),
        Some(json!("a-"))
    );
}

#[test]
fn size_caps_stop_huge_values() {
    let code = |source: &str, options: &Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), options)
            .err()
            .map(|e| e.code().to_owned())
    };
    // 30 times a string of 10^7 bytes is over the default 256 MiB.
    let huge = r#"($s := $pad("", 10000000, "x"); $join([1..30].$s))"#;
    assert_eq!(code(huge, &Options::new()).as_deref(), Some("U1001"));
    // An `M` per thousand: above ten million, the number is written in digits, as jsonata-js
    // 2.3.0 does (pull request #869), so 1e21 no longer takes 10^18 bytes.
    assert_eq!(
        eval("$formatInteger(1e21, 'I')", json!(null)),
        Some(json!("1000000000000000000000"))
    );
    // Ten thousand `M`s are still over a cap of 10 bytes.
    assert_eq!(
        code(
            "$formatInteger(1e7, 'I')",
            &Options::new().max_string_length(10)
        )
        .as_deref(),
        Some("U1001")
    );

    let strings = Options::new().max_string_length(10);
    assert_eq!(code(r#""abcde" & "fghij""#, &strings), None);
    assert_eq!(
        code(r#""abcde" & "fghijk""#, &strings).as_deref(),
        Some("U1001")
    );
    assert_eq!(
        code(r#"$uppercase("abcdefghijk")"#, &strings).as_deref(),
        Some("U1001")
    );
    // A template string checks the limit as it adds each part (0.37 #8).
    assert_eq!(code(r#"«abc{"de"}{"fgh"}ij»"#, &strings), None);
    assert_eq!(
        code(r#"«abc{"de"}{"fgh"}ijk»"#, &strings).as_deref(),
        Some("U1001")
    );
    assert_eq!(
        code(r#"«{$pad("", 9, "x")}{[1, 2]}»"#, &strings).as_deref(),
        Some("U1001")
    );

    let arrays = Options::new().max_array_length(3);
    for ok in [
        "[1, 2, 3]",
        "[[1, 2], [3, 4]]",
        "[1..3]",
        "{'a': 1, 'b': 2, 'c': 3}.*",
        "[[1], [2, 3]]{'k': $}",
        "[[1], [2, 3]]@$x{'k': $x}",
        "$zip([1], [2], [3])",
        "$zip([], [], [], [])",
    ] {
        assert_eq!(code(ok, &arrays), None, "{ok}");
    }
    for huge in [
        "[1, 2, 3, 4]",
        "[[1], [2], [3], [4]]",
        "[1..4]",
        "($x := [1, 2]; $x.$x)",
        "($x := [1, 2]; $x@$a.$x@$b)",
        "$append([1, 2], [3, 4])",
        // Each of these gave four items before 0.38 #4.
        "{'a': 1, 'b': 2, 'c': 3, 'd': 4}.*",
        "[[1, 2], [3, 4]]{'k': $}",
        "[[1, 2], [3, 4]]@$x{'k': $count($x)}",
        "$zip([1], [2], [3], [4])",
    ] {
        assert_eq!(code(huge, &arrays).as_deref(), Some("U1001"), "{huge}");
    }
}

/// Functions that multiply their input stop at the size limits while they build their result,
/// not once it is built (an allocation probe measured 20-390 MB built against these limits
/// before 0.37). A filter whose predicate repeats a position was not checked at all.
#[test]
fn size_caps_stop_results_while_they_are_built() {
    let code = |source: &str, options: &Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), options)
            .err()
            .map(|e| e.code().to_owned())
    };
    let strings = Options::new().max_string_length(100_000);
    for huge in [
        r#"$replace($pad("", 1000, "a"), "a", $pad("", 10000, "b"))"#,
        r#"$replace($pad("", 1000, "a"), /a/, $pad("", 10000, "b"))"#,
        r#"$replace($pad("", 10000, "a"), /a+/, $pad("", 2000, "$0"))"#,
        r#"($r := $pad("", 10000, "b"); $replace($pad("", 1000, "a"), /a/, function() { $r }))"#,
        r#"$pad("", 9000000, "é")"#,
        r#"$fromMillis(0, $join($map([1..10000], function() { '[Y,100]' })))"#,
    ] {
        assert_eq!(code(huge, &strings).as_deref(), Some("U1001"), "{huge}");
    }
    let arrays = Options::new().max_array_length(1000);
    for huge in [
        r#"$split($pad("", 100000, "a"), "")"#,
        r#"$split($pad("", 100000, ","), ",")"#,
        r#"$split($pad("", 100000, ","), /,/)"#,
        r#"$split($pad("", 100000, ","), function($s) { $match($s, /,/) })"#,
        r#"$match($pad("", 100000, "a"), /a/)"#,
        r#"$match($pad("", 100000, "a"), function($s) { $match($s, /a/) })"#,
        "[0..99][($i := $; [1..100].$i)]",
    ] {
        assert_eq!(code(huge, &arrays).as_deref(), Some("U1001"), "{huge}");
    }

    // At the limits, the results are whole.
    let ten = Options::new().max_string_length(10).max_array_length(10);
    for (source, want) in [
        (r#"$replace("aaaaa", "a", "bb")"#, json!("bbbbbbbbbb")),
        (r#"$replace("aaaaa", /a/, "$0$0")"#, json!("aaaaaaaaaa")),
        (r#"$pad("é", 5, "é")"#, json!("ééééé")),
        (r#"$pad("", -3, "ab")"#, json!("aba")),
        (r#"$fromMillis(0, "[Y0001]-[M01]")"#, json!("1970-01")),
        (r#"$split("aaaaaaaaaa", "")"#, json!(vec!["a"; 10])),
        (
            r#"$split("a,a,a,a,a,a,a,a,a,a,a,a", ",", 10)"#,
            json!(vec!["a"; 10]),
        ),
        (
            "[0..4][($i := $; [1, 2].$i)]",
            json!([0, 0, 1, 1, 2, 2, 3, 3, 4, 4]),
        ),
    ] {
        let got = Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), &ten)
            .unwrap_or_else(|e| panic!("{source}: {e}"));
        assert_eq!(got, Some(want), "{source}");
    }
    assert_eq!(
        code(r#"$replace("aaaaaa", "a", "bb")"#, &ten).as_deref(),
        Some("U1001")
    );
    assert_eq!(
        code("[0..5][($i := $; [1, 2].$i)]", &ten).as_deref(),
        Some("U1001")
    );
}

/// 0.40 #28: an error's `value` is written within the evaluation's limits, and within 64 KiB:
/// an object holding 200 functions 2^20 times over took 3 s under a timeout of 5 ms to write,
/// and a value of 917 KB went out under a `max_result_size` of 64. It is left out when it does
/// not fit.
#[test]
fn an_error_value_is_written_within_the_limits() {
    let error = |source: &str, options: &Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), options)
            .unwrap_err()
    };
    // `$a` doubled `folds` times over a leaf.
    let folded = |leaf: &str, folds: usize| {
        let mut source = format!("($a := {leaf};");
        for _ in 0..folds {
            source.push_str(" $a := {'a': $a, 'b': $a};");
        }
        source.push_str(" -$a)");
        source
    };
    let functions = format!(
        "($f := function() {{ 1 }}; {{{}}})",
        (0..200)
            .map(|i| format!("'k{i}': $f"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let tight = Options::new()
        .max_result_size(64)
        .max_steps(800)
        .timeout(Duration::from_secs(5));
    let started = std::time::Instant::now();
    let e = error(&folded(&functions, 20), &tight);
    assert_eq!(e.code(), "D1002");
    assert_eq!(e.value(), None);
    assert!(started.elapsed() < Duration::from_secs(2));
    let e = error(&folded("{'a': 1, 'b': 1}", 14), &tight);
    assert_eq!((e.code(), e.value()), ("D1002", None));
    // Under the default limits, a value of more than 64 KiB is left out, a smaller one kept.
    let e = error(&folded("{'a': 1, 'b': 1}", 14), &Options::new());
    assert_eq!((e.code(), e.value()), ("D1002", None));
    let e = error(&folded("{'a': 1, 'b': 1}", 8), &Options::new());
    assert!(e.value().is_some_and(serde_json::Value::is_object));
    // A small value fits within a small limit.
    let e = error("-'abc'", &tight);
    assert_eq!(e.value(), Some(&json!("abc")));
    let e = error("1 + 'abc'", &Options::new().max_result_size(4));
    assert_eq!((e.code(), e.value()), ("T2002", None));
}

/// 0.40 #28: the table that matches arguments against a signature is capped at 16 MiB: 100,000
/// optional parameters against as many arguments took 1.3 GiB, and the second table was made
/// while the first was held.
#[test]
fn a_signature_table_is_capped() {
    let call = |params: usize| {
        format!(
            "function($x)<{}>{{ 1 }}({}'x')",
            "n?".repeat(params),
            "1, ".repeat(params)
        )
    };
    let code = |source: &str| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), &Options::new())
            .unwrap_err()
            .code()
            .to_owned()
    };
    assert_eq!(code(&call(2_000)), "T0410");
    assert_eq!(code(&call(12_000)), "U1001");
}

/// 0.40 #28: text functions check the size limit before they copy their input, which a text
/// of 50 MB passed by up to a gigabyte (`$formatNumber`) before the limit of 10 bytes stopped
/// it; the results within the limit are whole.
#[test]
fn text_functions_check_the_limit_before_they_copy() {
    let ten = Options::new().max_string_length(10);
    let evaluate = |source: &str, input: serde_json::Value| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(Some(&input), &Bindings::new(), &ten)
            .map_err(|e| e.code().to_owned())
    };
    let long = |unit: &str| json!(unit.repeat(100_000));
    for (source, input, code) in [
        ("$base64encode($)", long("a"), "U1001"),
        ("$base64decode($)", long("QUJD"), "U1001"),
        ("$trim($)", long("a"), "U1001"),
        ("$trim($)", long("a "), "U1001"),
        ("$decodeUrl($)", long("a"), "U1001"),
        ("$decodeUrlComponent($)", long("%41"), "U1001"),
        ("$formatInteger(1, $)", long("0"), "U1001"),
        ("$formatInteger(1, $)", long("\u{0660}"), "U1001"),
        ("$formatNumber(1, $)", long("x;"), "D3080"),
        ("$formatNumber(1, $)", long("a0"), "D3086"),
        ("$formatNumber(1, $ & '0')", long("x"), "U1001"),
        ("$formatNumber(-1, '0;' & $ & '0')", long("x"), "U1001"),
    ] {
        assert_eq!(
            evaluate(source, input).map(|_| ()),
            Err(code.to_owned()),
            "{source}"
        );
    }
    let spaces = json!(format!("{0}a{0}b{0}", " \t\n".repeat(1000)));
    for (source, input, want) in [
        ("$trim($)", spaces, json!("a b")),
        (
            "$decodeUrl($)",
            json!("%41".repeat(10)),
            json!("A".repeat(10)),
        ),
        (
            "$base64decode($)",
            json!("QUJD".repeat(3)),
            json!("ABC".repeat(3)),
        ),
        ("$base64encode($)", json!("ABCDEF"), json!("QUJDREVG")),
        ("$base64encode($)", json!("ABCDE"), json!("QUJDREU=")),
        ("$base64encode($)", json!("ABCD"), json!("QUJDRA==")),
        // A picture longer than those an evaluation keeps, and one of characters past ASCII.
        (
            "$formatNumber(1, $)",
            json!(format!("{}0", "#".repeat(5000))),
            json!("1"),
        ),
        ("$formatNumber(-12, $)", json!("0 €"), json!("-12 €")),
        ("$formatNumber(0.5, $)", json!("0%;(0)"), json!("50%")),
        ("$toMillis($, '')", json!("a".repeat(1000)), json!(null)),
    ] {
        assert_eq!(
            evaluate(source, input).map(|v| v.unwrap_or(json!(null))),
            Ok(want),
            "{source}"
        );
    }
}

/// 0.40 #54: `$clone(?)`, which checks no signature, reads a text as JSON, as jsonata-js gives it
/// to `JSON.parse`, within the limits and the steps: a million items passed an array limit of 10,
/// and a text nested past 127 levels failed.
#[test]
fn a_text_cloned_stays_within_the_limits() {
    let clone = |text: &str, options: Options| {
        Expression::compile("$clone(?)($)")
            .unwrap()
            .evaluate_with(Some(&json!(text)), &Bindings::new(), &options)
            .map_err(|e| e.code().to_owned())
    };
    let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    // As jsonata-js 2.3.3 gives them.
    for (text, want) in [
        (
            r#" {"a": [1, "x"], "b": null} "#,
            r#"{"a":[1,"x"],"b":null}"#,
        ),
        (r#"{"a": 1, "b": 2, "a": 3}"#, r#"{"a":3,"b":2}"#),
        (
            "[0.1234567890123456789, -0, 1e3]",
            "[0.12345678901234568,0,1000]",
        ),
        (r#""\ud83d\ude00""#, r#""😀""#),
        ("true", "true"),
        ("[[], {}]", "[[],{}]"),
        (&nested(1_000), &nested(1_000)),
    ] {
        let got = clone(text, Options::new()).unwrap().unwrap();
        assert_eq!(jlens_core::format_json(&got, false), want, "{text}");
    }
    for text in ["", "x", "[1,]", "[1] 2", "\u{feff}[1]", "{\"a\"}"] {
        assert_eq!(clone(text, Options::new()), Err("D3141".into()), "{text}");
    }
    assert_eq!(clone(&nested(1_001), Options::new()), Err("U1001".into()));
    let arrays = |max| Options::new().max_array_length(max);
    let text = r#"{"a": {"b": [1, 2, 3]}, "c": [[]]}"#;
    assert!(clone(text, arrays(3)).is_ok());
    assert_eq!(clone(text, arrays(2)), Err("U1001".into()));
    // A text not longer than the limit has no string that is.
    let strings = |max| Options::new().max_string_length(max);
    assert!(clone(text, strings(text.len())).is_ok());
    assert_eq!(clone(text, strings(text.len() - 1)), Err("U1001".into()));
    // Its bytes are visits, and so is each item: 100,000 of two bytes.
    let long = format!("[{}0]", "0,".repeat(99_999));
    let count = |max| {
        Expression::compile("$count($clone(?)($))")
            .unwrap()
            .evaluate_with(
                Some(&json!(long)),
                &Bindings::new(),
                &Options::new().max_steps(max),
            )
            .map_err(|e| e.code().to_owned())
    };
    assert_eq!(count(105), Err("U1006".into()));
    assert_eq!(count(120), Ok(Some(json!(100_000))));
    // A read that fails deep inside a value gives the evaluation's error, not the parser's.
    let deep = format!("{}[1, 2, 3]{}", r#"{"a": "#.repeat(900), "}".repeat(900));
    std::thread::scope(|scope| {
        let small = std::thread::Builder::new().stack_size(256 * 1024);
        let read = || clone(&deep, arrays(2));
        let got = small.spawn_scoped(scope, read).unwrap().join().unwrap();
        assert_eq!(got, Err("U1001".into()));
    });
}

/// 0.40 #54: a picture fails a limit only for what it writes, and one that is not valid fails
/// with its own code. The strings of `$formatNumber`'s options are counted, and a long picture
/// reads the clock.
#[test]
fn pictures_are_limited_by_what_they_write() {
    let evaluate = |source: &str, input: serde_json::Value, options: Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(Some(&input), &Bindings::new(), &options)
            .map(|v| v.unwrap_or(json!(null)))
            .map_err(|e| e.code().to_owned())
    };
    let ten = || Options::new().max_string_length(10);
    let long = |before: &str, unit: &str, after: &str| {
        json!(format!("{before}{}{after}", unit.repeat(100_000)))
    };
    for (source, input, want) in [
        ("$formatNumber(1, $)", long("", "0,", "0"), Err("U1001")),
        ("$formatNumber(1, $)", long("", "00,0,", "0"), Err("U1001")),
        ("$formatNumber(1, $)", long("0.0", ",0", ""), Err("U1001")),
        ("$formatNumber(1, $)", long("0e", "0", ""), Err("U1001")),
        ("$formatInteger(1, $)", long("", "a", "0"), Err("U1001")),
        ("$formatInteger(1, $)", long("", "ab", "0"), Err("U1001")),
        ("$fromMillis(120, $)", long("[f", ":", "0]"), Err("U1001")),
        ("$fromMillis(120, $)", long("[Y", ":", "0]"), Err("U1001")),
        ("$fromMillis(120, $)", long("", "[Y]", ""), Err("U1001")),
        // Digits and separators that are not written.
        ("$formatNumber(1, $)", long("", "#,", "0"), Ok("1")),
        ("$formatNumber(1.5, $)", long("0.", "#", ""), Ok("1.5")),
        ("$formatInteger(1, $)", long("", "#", "0"), Ok("1")),
        ("$formatInteger(1, $)", long("", "###,", "##0"), Ok("1")),
        ("$fromMillis(120, $)", long("[f0", ":", "]"), Ok("1")),
        ("$fromMillis(0, $)", json!("[Z0000:00t]"), Ok("Z")),
        (
            "$formatNumber(1, '0', {'minus-sign': $})",
            long("", "-", ""),
            Ok("1"),
        ),
        (
            "$formatNumber(-1, '0', {'minus-sign': $})",
            long("", "-", ""),
            Err("U1001"),
        ),
        // An invalid part, after what passes the limit.
        ("$fromMillis(0, $)", long("", "[Y]", "[q]"), Err("D3132")),
        ("$fromMillis(0, $)", long("", "[Y]", "[Y"), Err("D3135")),
    ] {
        let got = evaluate(source, input, ten());
        assert_eq!(
            got,
            want.map(|v| json!(v)).map_err(str::to_owned),
            "{source}"
        );
    }
    let signs = "$formatNumber(1, '0', {'minus-sign': $, 'NaN': $})";
    let steps = |max| Options::new().max_steps(max);
    // Two strings of 1.6 MB, a visit for each 16 bytes.
    let sign = || json!("-".repeat(1_600_000));
    assert_eq!(evaluate(signs, sign(), steps(190)), Err("U1006".into()));
    assert_eq!(evaluate(signs, sign(), steps(210)), Ok(json!("1")));
    let timeout = Options::new().timeout(std::time::Duration::from_millis(5));
    for (source, unit) in [
        ("$formatNumber(1, $ & '0')", "0,"),
        ("$fromMillis(0, $)", "[Y]"),
        ("$toMillis('2018', $)", "[Y]"),
    ] {
        let got = evaluate(source, json!(unit.repeat(1_000_000)), timeout.clone());
        assert_eq!(got, Err("D1012".into()), "{source}");
    }
}

#[test]
fn the_result_size_cap_counts_shared_values() {
    let code = |source: &str, options: &Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), options)
            .err()
            .map(|e| e.code().to_owned())
    };
    // 2^30 copies of a 1,000-item array, built from 30 objects of two fields.
    let nest = "$d := function($x, $n) { $n = 0 ? $x : $d({'l': $x, 'r': $x}, $n - 1) }";
    let huge = format!("({nest}; $d([1..1000], 30))");
    assert_eq!(code(&huge, &Options::new()).as_deref(), Some("U1001"));

    let caps = Options::new()
        .max_result_size(1 << 20)
        .max_string_length(1 << 20)
        .max_array_length(1 << 20);
    for huge in [
        format!("({nest}; [$d([1..1000], 30)])"),
        format!("({nest}; $string($d([1..1000], 30)))"),
        format!("({nest}; $d([1..1000], 30) & '')"),
        format!("({nest}; $d([1..1000], 30) ~> |$| {{'b': 2}}|)"),
        format!("({nest}; $count($d([1..1000], 30).**))"),
        "($a := [1..2000]; $count({'a': $map([1..2000], function() { $a })}.*))".into(),
    ] {
        assert_eq!(code(&huge, &caps).as_deref(), Some("U1001"), "{huge}");
    }
    // A field over arrays, `$lookup` and `$spread` stop at the size limit while they append, not
    // at the step limit after appending far more: `$t` holds one object 2^20 times.
    let double = "$d := function($x, $n) { $n = 0 ? $x : $d([[$x], [$x]], $n - 1) }";
    let few = Options::new().max_array_length(10_000).max_steps(1_000);
    for huge in ["$t.f", "$lookup($t, 'f')", "$spread($t)"] {
        let huge = format!("({double}; $t := $d([{{'f': 1}}], 20); {huge})");
        assert_eq!(code(&huge, &few).as_deref(), Some("U1001"), "{huge}");
    }
    // A huge value that is not part of the result is fine, and an error that shows one leaves
    // it out.
    let inner = format!("({nest}; $d([1..1000], 30) ~> $type)");
    assert_eq!(code(&inner, &caps), None);
    let shown = format!("({nest}; $d([1..1000], 30) + 1)");
    assert_eq!(code(&shown, &caps).as_deref(), Some("T2001"));

    // The size is that of the compact JSON text: `"abcdefgh"` is 10 bytes.
    let small = Options::new().max_result_size(10);
    for ok in [r#""abcdefgh""#, "[1, 2, 3, 4]", "{'a': [1]}", "[1, $x, 3]"] {
        assert_eq!(code(ok, &small), None, "{ok}");
    }
    for huge in [
        r#""abcdefghi""#,
        "[1, 2, 3, 4, 5]",
        "{'abc': [1]}",
        "[12, null, 3]",
    ] {
        assert_eq!(code(huge, &small).as_deref(), Some("U1001"), "{huge}");
    }
}

#[test]
fn the_result_size_cap_limits_host_function_arguments() {
    use jlens_core::HostFunction;
    let bindings = Bindings::new()
        .function(
            "count",
            HostFunction::new(2, |args, _| Ok(Some(json!(args.len())))),
        )
        .function(
            "context",
            HostFunction::new(0, |_, call| Ok(Some(json!(call.input().is_some())))),
        );
    let small = Options::new().max_result_size(10);
    let code = |source: &str| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &bindings, &small)
            .err()
            .map(|e| e.code().to_owned())
    };
    assert_eq!(code("$count([1, 2], [3, 4])"), None);
    assert_eq!(code("$count([1, 2], [3, 4, 5])").as_deref(), Some("U1001"));
    assert_eq!(code("($s := 'abcdefgh'; $s.$context())"), None);
    assert_eq!(
        code("($s := 'abcdefghi'; $s.$context())").as_deref(),
        Some("U1001")
    );
}

#[test]
fn documents_are_reusable_and_unchanged_by_evaluation() {
    let text = r#"{"items": [{"code": "a", "n": 1}, {"code": "b", "n": 2}], "k": 1, "k": 2}"#;
    let parsed = Document::parse(text).unwrap();
    let converted = Document::new(&serde_json::from_str(text).unwrap());
    assert_eq!(parsed.to_json(), converted.to_json());
    // A repeated key keeps the last value, as JSON.parse does.
    assert_eq!(parsed.to_json()["k"], json!(2));
    assert!(Document::parse("{} trailing").is_err());

    let before = parsed.to_json();
    let bindings = Bindings::new();
    let options = Options::default();
    for source in [
        "$ ~> |items|{'n': n * 10}, ['code']|",
        "items#$i.{'i': $i, 'code': code}",
        "items@$it.$it.code",
        "$merge([items[0], {'extra': true}])",
    ] {
        let expr = Expression::compile(source).unwrap();
        let first = expr
            .evaluate_document(&parsed, &bindings, &options)
            .unwrap();
        let again = expr
            .evaluate_document(&parsed, &bindings, &options)
            .unwrap();
        assert_eq!(first, again, "{source}");
        assert_eq!(
            first,
            expr.evaluate(Some(&before), &bindings).unwrap(),
            "{source}"
        );
        assert_eq!(parsed.to_json(), before, "{source} modified the document");
    }
}

#[test]
fn documents_serialized_from_rust_match_serde_json() {
    use jlens_core::Document;
    use serde::Serialize;
    use serde::ser::{SerializeMap, Serializer};
    use std::collections::BTreeMap;

    #[derive(Serialize)]
    enum Shape {
        Empty,
        Circle(f64),
        Point(i32, i32),
        Rect { w: u8, h: u8 },
    }
    #[derive(Serialize)]
    struct Id(u32);
    #[derive(Serialize)]
    struct Unit;
    #[derive(Serialize)]
    struct All<'a> {
        name: &'a str,
        letter: char,
        small: f32,
        nan: f64,
        big: u64,
        wide: i128,
        id: Id,
        unit: Unit,
        nothing: Option<u8>,
        pair: (bool, &'a str),
        shapes: Vec<Shape>,
        by_number: BTreeMap<i32, &'a str>,
        by_flag: BTreeMap<bool, u8>,
        by_shape: BTreeMap<&'a str, Shape>,
        json: Value,
    }
    /// A map that repeats a key, and one keyed by floats.
    struct Entries<K>(Vec<(K, u8)>);
    impl<K: Serialize> Serialize for Entries<K> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut map = s.serialize_map(None)?;
            for (k, v) in &self.0 {
                map.serialize_entry(k, v)?;
            }
            map.end()
        }
    }

    let same = |value: &dyn erased::Erased| {
        let json = value.to_value();
        let document = value.serialized();
        match (json, document) {
            (Ok(json), Ok(document)) => {
                assert_eq!(document.to_json(), Document::new(&json).to_json())
            }
            (Err(_), Err(_)) => {}
            (json, document) => panic!("{json:?} against {document:?}"),
        }
    };
    let all = All {
        name: "pen",
        letter: '𝄞',
        small: 0.1,
        nan: f64::NAN,
        big: u64::MAX,
        wide: -(1 << 60),
        id: Id(7),
        unit: Unit,
        nothing: None,
        pair: (true, "x"),
        shapes: vec![
            Shape::Empty,
            Shape::Circle(1.5),
            Shape::Point(1, -2),
            Shape::Rect { w: 2, h: 3 },
        ],
        by_number: BTreeMap::from([(-1, "a"), (10, "b")]),
        by_flag: BTreeMap::from([(false, 0), (true, 1)]),
        by_shape: BTreeMap::from([("c", Shape::Circle(2.0))]),
        json: json!({"z": 1, "a": [null, {"k": "v"}]}),
    };
    same(&all);
    same(&Entries(vec![("k", 1), ("j", 2), ("k", 3)]));
    same(&Entries(vec![(1.5, 1), (1e21, 2), (-0.0, 3)]));
    // The key that an option holds, which `to_value` takes since `serde_json` 1.0.158 and refused
    // before: either way, a document says the same.
    same(&Entries(vec![(Some("k"), 1), (Some("j"), 2)]));
    same(&Entries(vec![(Some(Some(7)), 1)]));
    same(&Entries(vec![(Some(Id(7)), 1)]));
    // Errors: a number out of range, keys that JSON has no string for.
    same(&(1u128 << 64));
    same(&Entries(vec![(f64::NAN, 1)]));
    same(&Entries(vec![((), 1)]));
    same(&Entries(vec![(None::<u8>, 1)]));
    same(&Entries(vec![(Some(()), 1)]));
    same(&Entries(vec![(Some(vec![1]), 1)]));
    same(&Entries(vec![(vec![1], 1)]));
    // Past 1,000 levels, the document fails where `serde_json` does not.
    let mut deep = json!(1);
    for _ in 0..1001 {
        deep = json!([deep]);
    }
    assert!(Document::from_serialize(&deep).is_err());
    // A tuple or struct variant is two levels (`{"V": [...]}`, `{"V": {...}}`), and bytes an
    // array: they count so.
    #[derive(serde::Serialize)]
    enum Nest {
        Leaf,
        Tuple(Box<Nest>, u8),
        Struct { inner: Box<Nest> },
    }
    let nest = |levels: usize, wrap: fn(Box<Nest>) -> Nest| {
        (0..levels).fold(Nest::Leaf, |inner, _| wrap(Box::new(inner)))
    };
    for wrap in [
        (|inner| Nest::Tuple(inner, 0)) as fn(Box<Nest>) -> Nest,
        |inner| Nest::Struct { inner },
    ] {
        assert!(Document::from_serialize(&nest(500, wrap)).is_ok());
        assert!(Document::from_serialize(&nest(501, wrap)).is_err());
    }
    /// Arrays nested `.0` levels deep around bytes.
    struct Bytes(usize);
    impl serde::Serialize for Bytes {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeSeq;
            if self.0 == 0 {
                return s.serialize_bytes(&[1, 2]);
            }
            let mut seq = s.serialize_seq(Some(1))?;
            seq.serialize_element(&Bytes(self.0 - 1))?;
            seq.end()
        }
    }
    assert!(Document::from_serialize(&Bytes(999)).is_ok());
    assert!(Document::from_serialize(&Bytes(1000)).is_err());
    // A `RawValue`'s levels count from where it is (0.40 #32).
    struct Raw<'r>(usize, &'r serde_json::value::RawValue);
    impl serde::Serialize for Raw<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeSeq;
            if self.0 == 0 {
                return self.1.serialize(s);
            }
            let mut seq = s.serialize_seq(Some(1))?;
            seq.serialize_element(&Raw(self.0 - 1, self.1))?;
            seq.end()
        }
    }
    let raw = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    let raw = serde_json::value::RawValue::from_string(raw).unwrap();
    same(&Raw(2, &raw));
    assert!(Document::from_serialize(&Raw(900, &raw)).is_ok());
    assert!(Document::from_serialize(&Raw(901, &raw)).is_err());

    mod erased {
        use jlens_core::Document;
        pub trait Erased {
            fn to_value(&self) -> serde_json::Result<serde_json::Value>;
            fn serialized(&self) -> serde_json::Result<Document>;
        }
        impl<T: serde::Serialize> Erased for T {
            fn to_value(&self) -> serde_json::Result<serde_json::Value> {
                serde_json::to_value(self)
            }
            fn serialized(&self) -> serde_json::Result<Document> {
                Document::from_serialize(self)
            }
        }
    }
}

#[test]
fn variables_bind_to_documents() {
    use jlens_core::{Document, HostFunction};
    let doc = Document::parse(r#"{"items": [{"n": 1}, {"n": 2}], "a/b": {"~": true}}"#).unwrap();
    // JSON Pointers, as `serde_json` reads them.
    let part = |pointer: &str| doc.pointer(pointer).map(|d| d.to_json());
    assert_eq!(part(""), Some(doc.to_json()));
    assert_eq!(part("/items/1"), Some(json!({"n": 2})));
    assert_eq!(part("/items/1/n"), Some(json!(2)));
    assert_eq!(part("/a~1b/~0"), Some(json!(true)));
    for missing in [
        "items",
        "/item",
        "/items/2",
        "/items/01",
        "/items/+1",
        "/items/-",
        "/items/1/n/0",
    ] {
        assert_eq!(part(missing), None, "{missing}");
    }

    let options = Options::default();
    let second = doc.pointer("/items/1").unwrap();
    let first = doc.pointer("/items/0").unwrap();
    let bindings = Bindings::new()
        .var("self", 10)
        .function("other", HostFunction::new(0, |_, _| Ok(Some(json!(0)))));
    let eval = |source: &str, variables: &[(&str, &Document)]| {
        Expression::compile(source)
            .unwrap()
            .evaluate_document_with(&doc, variables, &bindings, &options)
            .unwrap()
    };
    assert_eq!(
        eval("$self.n + $count(items)", &[("self", &second)]),
        Some(json!(4))
    );
    // A document takes the place of a variable or a function of `bindings`, and a later pair
    // the place of an earlier one.
    assert_eq!(eval("$self", &[]), Some(json!(10)));
    assert_eq!(eval("$other.n", &[("other", &first)]), Some(json!(1)));
    assert_eq!(
        eval("$self.n", &[("self", &first), ("self", &second)]),
        Some(json!(2))
    );
    // A transform copies a bound document before it changes it.
    assert_eq!(
        eval("$self ~> |$|{'n': 5}|", &[("self", &second)]),
        Some(json!({"n": 5}))
    );
    assert_eq!(second.to_json(), json!({"n": 2}));
    assert_eq!(part("/items/1"), Some(json!({"n": 2})));
}

/// Against a document, a variable of the bindings is converted as far as the expression reads
/// it, and an expression cannot tell: what it gives is what `evaluate_with` gives.
#[test]
fn variables_against_a_document_give_what_they_give_elsewhere() {
    use jlens_core::{Document, Error, HostFunction};
    let unit = json!({
        "z": 1,
        "hp": 40,
        "tags": ["a", "b"],
        "stats": [{"str": 3, "dex": 1}, [{"str": 5}], 7],
        "none": {},
        "deep": {"a": {"b": null, "c": 2}},
    });
    let values = Bindings::new()
        .var("self", unit.clone())
        .var("other", 5)
        .var("list", json!([{"a": 1, "b": 2}, {"a": 3}]));
    let echo = HostFunction::new(1, |args, _| Ok(Some(json!({"host": args}))));
    let hidden = |name: &str, value: Value| values.clone().var(name, value);
    let host = |name: &str| values.clone().function(name, echo.clone());
    let cases = [
        // Fields, items, and what needs no field.
        ("$self.hp", values.clone()),
        ("$self.missing", values.clone()),
        ("$self.stats.str", values.clone()),
        ("$self.deep.a.b", values.clone()),
        ("$list[a = 3].a", values.clone()),
        ("$list[1]", values.clone()),
        ("$count($self.stats)", values.clone()),
        ("$exists($self.none)", values.clone()),
        ("$type($self.deep)", values.clone()),
        ("$self.none ? 1 : 2", values.clone()),
        ("$boolean($self.deep)", values.clone()),
        ("$self.none ?? 1", values.clone()),
        // What reads the variable whole, in the order of its fields.
        ("$self", values.clone()),
        ("$keys($self)", values.clone()),
        ("$string($self.deep)", values.clone()),
        ("$self.*", values.clone()),
        ("$self.**.b", values.clone()),
        ("{'a': $self.deep}", values.clone()),
        ("$merge([$self, {'hp': 1}]).hp", values.clone()),
        // Functions reach what they close over, however they are called.
        (
            "($f := function($k){ $self.hp + $k }; $f($other))",
            values.clone(),
        ),
        (
            "$map([1, 2], function($v){ $self.deep.a.c + $v })",
            values.clone(),
        ),
        ("($g := $string; $g($self.deep))", values.clone()),
        // A variable that only some branch reads, and one that an inner block hides.
        ("$other > 9 ? $self.hp : 0", values.clone()),
        ("($self := {'hp': 1}; $self.hp)", values.clone()),
        (
            "($f := function(){ $other }; $other := 1; $f())",
            values.clone(),
        ),
        ("($other > 9 ? $self := 1 : 0; $self.hp)", values.clone()),
        (
            "($f := function(){ $other > 9 ? $self := 1 : $self.hp }; $f())",
            values.clone(),
        ),
        // A transform and the variable it copies.
        ("$self ~> |deep.a|{'c': 3}|", values.clone()),
        // Errors, with the value they show.
        ("$self.tags + 1", values.clone()),
        ("$self.deep.a.c.d()", values.clone()),
        ("$sum($self.deep)", values.clone()),
        // `$eval` can read any variable.
        ("$eval('$self.hp + $other')", values.clone()),
        ("($e := $eval; $e('$self.hp'))", values.clone()),
        // A binding that hides a built-in the expression names.
        ("$string.a", hidden("string", json!({"a": 1}))),
        ("$count($self)", host("count")),
        ("($f := $count; $f($self))", host("count")),
        ("$self.hp ~> $string", host("string")),
        ("$count($self)", hidden("count", json!(1))),
        ("count()", hidden("count", json!(true))),
        ("$self ~> |deep|{'x': 1}|", hidden("clone", json!(1))),
    ];
    let input = json!({"hp": 1, "other": 2});
    let outcome = |result: Result<Option<Value>, Error>| {
        result.map_err(|e| (e.code().to_owned(), e.to_string()))
    };
    let options = Options::default();
    for (source, bindings) in &cases {
        let expr = Expression::compile(source).unwrap();
        let elsewhere = expr.evaluate_with(Some(&input), bindings, &options);
        let document = expr.evaluate_document(&Document::new(&input), bindings, &options);
        assert_eq!(outcome(document), outcome(elsewhere), "{source}");
        // Twice, as the first evaluation runs the analysis.
        let none = expr.evaluate_with(None, bindings, &options);
        for _ in 0..2 {
            let document = expr.evaluate_document(&Document::undefined(), bindings, &options);
            assert_eq!(outcome(document), outcome(none.clone()), "{source}");
        }
    }

    // A name of `variables` takes the place of a binding that hides nothing, or hides a built-in.
    let number = Document::new(&json!({"a": 1}));
    let evaluate = |source: &str, name: &str| {
        Expression::compile(source)
            .unwrap()
            .evaluate_document_with(
                &Document::undefined(),
                &[(name, &number)],
                &values,
                &options,
            )
            .map_err(|e| e.code().to_owned())
    };
    assert_eq!(evaluate("$self.a", "self"), Ok(Some(json!(1))));
    assert_eq!(evaluate("$string.a", "string"), Ok(Some(json!(1))));
    assert_eq!(
        evaluate("$string($self.hp)", "string"),
        Err("T1006".to_owned())
    );
}

#[test]
fn an_undefined_document_stands_for_no_input() {
    let options = Options::default();
    let undefined = Document::undefined();
    let eval = |source: &str| {
        Expression::compile(source)
            .unwrap()
            .evaluate_document(&undefined, &Bindings::new(), &options)
            .unwrap()
    };
    assert_eq!(eval("$"), None);
    assert_eq!(eval("a"), None);
    assert_eq!(eval("$exists($$)"), Some(json!(false)));
    assert_eq!(eval("1 + 2"), Some(json!(3)));
    assert_eq!(undefined.to_json(), json!(null));
    assert_eq!(
        undefined.pointer("").map(|d| d.to_json()),
        Some(json!(null))
    );
    assert!(undefined.pointer("/a").is_none());
    // As a variable.
    let expr = Expression::compile("$exists($x)").unwrap();
    let result = expr.evaluate_document_with(
        &Document::new(&json!({})),
        &[("x", &undefined)],
        &Bindings::new(),
        &options,
    );
    assert_eq!(result.unwrap(), Some(json!(false)));
}

#[test]
fn compiled_expressions_can_be_shared_between_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Expression>();
    let expr = std::sync::Arc::new(Expression::compile("$sum(items)").unwrap());
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let expr = expr.clone();
            std::thread::spawn(move || {
                expr.evaluate(Some(&json!({"items": [i, 1]})), &Bindings::new())
                    .unwrap()
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results,
        [json!(1), json!(2), json!(3), json!(4)].map(Some).to_vec()
    );
}

#[test]
fn transforms_cannot_create_circular_objects() {
    // Found by the property tests: this used to overflow the stack when converting the result.
    for source in [
        "$ ~> |items|{'p': $}|",
        "$ ~> |$|{'self': $}|",
        "$ ~> |items|{'wrapped': {'again': [$]}}|",
    ] {
        let expr = Expression::compile(source).unwrap();
        let err = expr
            .evaluate(Some(&json!({"items": [{"a": 1}]})), &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), "U1001", "{source}");
    }
    // Copying a value that merely looks the same is fine.
    let expr = Expression::compile("$ ~> |items|{'copy': $clone($)}|").unwrap();
    assert_eq!(
        expr.evaluate(Some(&json!({"items": [{"a": 1}]})), &Bindings::new())
            .unwrap(),
        Some(json!({"items": [{"a": 1, "copy": {"a": 1}}]}))
    );
}

/// A transform changes a copy: its input, a value it was given twice and the values bound to
/// variables stay as they were, and the copy has the values of jsonata-js, which copies by
/// serializing and parsing (results checked against jsonata-js 2.2.2).
#[test]
fn transforms_change_a_copy_alone() {
    let input = json!({"items": [{"a": 1, "b": {"c": 2}}, {"a": 0.1, "b": {"c": 3}}], "n": 0.30000000000000004});
    let document = Document::new(&input);
    for (source, expected) in [
        (
            "($t := $ ~> |items|{'x': 1}|; [$t, $])",
            json!([
                {"items": [{"a": 1, "b": {"c": 2}, "x": 1}, {"a": 0.1, "b": {"c": 3}, "x": 1}], "n": 0.3},
                input,
            ]),
        ),
        (
            "($o := {'a': 1}; $t := $o ~> |$|{'a': 2}|; [$o, $t])",
            json!([{"a": 1}, {"a": 2}]),
        ),
        (
            "($o := {'a': 1}; {'x': $o, 'y': $o} ~> |x|{'a': 2}|)",
            json!({"x": {"a": 2}, "y": {"a": 1}}),
        ),
        (
            "$ ~> |items|{'n': $ ~> |b|{'d': 4}|}|",
            json!({"items": [
                {"a": 1, "b": {"c": 2}, "n": {"a": 1, "b": {"c": 2, "d": 4}}},
                {"a": 0.1, "b": {"c": 3}, "n": {"a": 0.1, "b": {"c": 3, "d": 4}}},
            ], "n": 0.3}),
        ),
        (
            "($t := |items.b|{'c': c + 10}|; $ ~> $t ~> $t)",
            json!({"items": [{"a": 1, "b": {"c": 22}}, {"a": 0.1, "b": {"c": 23}}], "n": 0.3}),
        ),
        (
            "$ ~> |items|{}, ['b']|",
            json!({"items": [{"a": 1}, {"a": 0.1}], "n": 0.3}),
        ),
        (
            "($f := function(){1}; {'f': $f, 'g': [$f, 1], 'n': 0.1 + 0.2, 'z': -0} ~> |$|{}|)",
            json!({"f": "", "g": ["", 1], "n": 0.3, "z": 0}),
        ),
        // A `$clone` the expression binds is not the transform's (jsonata-js#871), not even at
        // the top level, where jsonata-js 2.3.0 still takes it and changes the input.
        (
            "($clone := function($x){$x}; $ ~> |items|{}, ['b', 'a']|)",
            json!({"items": [{}, {}], "n": 0.3}),
        ),
        (
            "[$clone := function($x){$x}, $ ~> |items|{}, ['b', 'a']|, $][2]",
            input.clone(),
        ),
    ] {
        let expr = Expression::compile(source).unwrap();
        let result = expr.evaluate(Some(&input), &Bindings::new()).unwrap();
        assert_eq!(result, Some(expected.clone()), "{source}");
        let result = expr
            .evaluate_document(&document, &Bindings::new(), &Options::default())
            .unwrap();
        assert_eq!(result, Some(expected), "{source} against a document");
        assert_eq!(document.to_json(), input, "{source}: the document changed");
    }
}

/// As jsonata-js 2.3.0, since pull requests #870, #871 and #873: a transform's location matches
/// only values of its copy, a transform copies with the host's `$clone` or the built-in, and
/// `**` gives no functions.
#[test]
fn transforms_match_only_their_copy() {
    let input = json!({"foo": {"a": 1}, "items": [{"a": 1}]});
    for (source, position) in [
        ("$ ~> | $$.foo | {'x': 1} |", 6),
        ("($v := {'k': {}}; $ ~> | $v.k | {'x': 1} |)", 24),
        ("{'a': 1} ~> | $sum | {'x': 1} |", 13),
        ("($f := function(){1}; {'a': 1} ~> | $f | {'x': 1} |)", 35),
        ("{'a': 1} ~> | [[1]] | {'x': 1} |", 13),
        ("{'a': {}} ~> | {'q': 1} | {'x': 1} |", 14),
        // Every match is checked before any changes.
        (
            "($t := {'a': {}}; [$t ~> | [a, $$.foo] | {'x': 1} |, $t])",
            26,
        ),
    ] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(Some(&input), &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), "D1014", "{source}");
        assert_eq!(err.position(), Some(position), "{source}");
    }
    for (source, expected) in [
        (
            "$ ~> | $ | {'x': 1} |",
            json!({"foo": {"a": 1}, "items": [{"a": 1}], "x": 1}),
        ),
        (
            "$ ~> | items | {'x': 1} |",
            json!({"foo": {"a": 1}, "items": [{"a": 1, "x": 1}]}),
        ),
        (
            "{'a': [[1], [2]]} ~> | a | {'x': 1} |",
            json!({"a": [[1], [2]]}),
        ),
        // A filter only selects among the values of the copy.
        (
            "{'a': [{'b': 1}, {'b': 2}]} ~> | a[b > 1] | {'x': 1} |",
            json!({"a": [{"b": 1}, {"b": 2, "x": 1}]}),
        ),
        (
            "{'a': [[{'b': 1}], [{'b': 2}]]} ~> | a[0] | {'x': 1} |",
            json!({"a": [[{"b": 1, "x": 1}], [{"b": 2}]]}),
        ),
        (
            "($clone := function($v){ 'x' }; $ ~> | foo | {'y': 1} |).foo",
            json!({"a": 1, "y": 1}),
        ),
        (
            "($clone := 5; $ ~> | foo | {'y': 1} |).foo",
            json!({"a": 1, "y": 1}),
        ),
        ("$count({'a': {'f': $sum, 'b': 2}}.**)", json!(3)),
        ("[$sum, function(){1}, /a/, 1].**", json!(1)),
    ] {
        let result = Expression::compile(source)
            .unwrap()
            .evaluate(Some(&input), &Bindings::new())
            .unwrap();
        assert_eq!(result, Some(expected), "{source}");
    }
    assert_eq!(eval("$sum.**", json!(null)), None);
    // The host's `$clone`, as a function or as a variable that is none.
    let marked = Bindings::new().function(
        "clone",
        HostFunction::new(1, |args, _| {
            let mut copy = args[0].clone().unwrap_or_default();
            copy["copied"] = json!(true);
            Ok(Some(copy))
        }),
    );
    let expr =
        Expression::compile("($clone := function($v){ $v }; $ ~> | foo | {'y': 1} |)").unwrap();
    let result = expr.evaluate(Some(&json!({"foo": {}})), &marked).unwrap();
    assert_eq!(result, Some(json!({"foo": {"y": 1}, "copied": true})));
    let err = expr
        .evaluate(Some(&input), &Bindings::new().var("clone", 5))
        .unwrap_err();
    assert_eq!(err.code(), "T2013");
    // Bound at the top level, in the frame of the host's variables, `$clone` replaces the host's
    // there, but not as the transform's.
    let err = Expression::compile("[$clone := function($v){ $v }, $ ~> | foo | {'y': 1} |]")
        .unwrap()
        .evaluate(Some(&input), &Bindings::new().var("clone", 5))
        .unwrap_err();
    assert_eq!(err.code(), "T2013");
    // Nor can a name the expression or the host makes replace it: one with a NUL, which the lexer
    // keeps in a name, or the one the root frame keeps it under (0.36 #23).
    let input = json!({"foo": {}});
    for name in ["\0clone", " clone"] {
        let result = Expression::compile("$ ~> | foo | {'y': 1} |")
            .unwrap()
            .evaluate(Some(&input), &Bindings::new().var(name, 5))
            .unwrap();
        assert_eq!(result, Some(json!({"foo": {"y": 1}})), "{name:?}");
    }
    let result = Expression::compile("[$\0clone := 5, $ ~> | foo | {'y': 1} |][1]")
        .unwrap()
        .evaluate(Some(&input), &Bindings::new())
        .unwrap();
    assert_eq!(result, Some(json!({"foo": {"y": 1}})));
}

/// The cases of jsonata-js's advisory GHSA-3x2j-862j-x779, fixed in 2.3.0: a function as a
/// transform's update value is `T2011`, with no value, and `__proto__` is a key like any other.
#[test]
fn a_transform_updates_with_an_object_alone() {
    for (source, position) in [
        (
            r#"($f := function(){1}; {} ~> | $ | $f, "_jsonata_lambda" |)"#,
            36,
        ),
        (r#"{} ~> | $ | $lookup, "_jsonata_function" |"#, 19),
    ] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(Some(&json!({})), &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), "T2011", "{source}");
        assert_eq!(err.position(), Some(position), "{source}");
        assert_eq!(err.detail("value"), None, "{source}");
    }
    assert_eq!(
        eval(
            r#"{} ~> | $ | {"__proto__": {"injected": true}} |"#,
            json!({})
        ),
        Some(json!({"__proto__": {"injected": true}}))
    );
    assert_eq!(
        eval(
            r#"[{} ~> | $ | {"__proto__": {"injected": true}} |, {}].injected"#,
            json!({})
        ),
        None
    );
}

/// Five small differences from jsonata-js 2.3.0, each checked there (0.38 #16).
#[test]
fn small_differences_from_jsonata_js() {
    let is_nan = |expr: &str| eval(&format!("($x := {expr}; $x != $x)"), json!(null));
    // `Math.max` and `Math.min` give NaN when an item is NaN; `f64::max` dropped it.
    for expr in [
        "$max([1, 0 / 0])",
        "$max([0 / 0, 1])",
        "$min([1, 0 / 0])",
        "$min([0 / 0, 1])",
        "$max(xs)",
    ] {
        let source = expr.replace("xs", "[1, 2, 3].($ = 2 ? 0 / 0 : $)");
        assert_eq!(is_nan(&source), Some(json!(true)), "{expr}");
    }
    assert_eq!(eval("$max([1, 3, 2])", json!(null)), Some(json!(3)));
    assert_eq!(eval("$min(n)", json!({"n": [3, -1, 2]})), Some(json!(-1)));
    // A NaN limit replaces nothing: `count < limit` is false.
    for expr in [
        "$replace('aaa', 'a', 'b', 0 / 0)",
        "$replace('aaa', /a/, 'b', 0 / 0)",
        "$replace('aaa', /a/, function($m) {'b'}, 0 / 0)",
    ] {
        assert_eq!(eval(expr, json!(null)), Some(json!("aaa")), "{expr}");
    }
    assert_eq!(
        eval("$replace('aaa', 'a', 'b', 1.5)", json!(null)),
        Some(json!("bba"))
    );
    // `Number` rounds a radix literal of any length to the nearest double, and trims white
    // space and line terminators (U+FEFF is one, U+0085 is not).
    for (expr, expected) in [
        (
            "$number('0x10000000000000000')",
            json!(18_446_744_073_709_551_616.0),
        ),
        (
            "$number('0x1FFFFFFFFFFFFFFFFF')",
            json!(590_295_810_358_705_651_712.0),
        ),
        (
            "$number('0o7777777777777777777777777')",
            json!(3.777_893_186_295_716e22),
        ),
        (
            "$number('0b' & $pad('', 70, '1'))",
            json!(1.180_591_620_717_411_3e21),
        ),
        // Ties to even: 2^53 + 1 rounds down, 2^53 + 3 up.
        (
            "$number('0x20000000000001')",
            json!(9_007_199_254_740_992.0),
        ),
        (
            "$number('0x20000000000003')",
            json!(9_007_199_254_740_996.0),
        ),
        // 2^69 + 2^16 is a tie, kept even; a set bit past the 64th breaks it upwards.
        (
            "$number('0x200000000000010000')",
            json!(590_295_810_358_705_651_712.0),
        ),
        (
            "$number('0x200000000000010001')",
            json!(590_295_810_358_705_782_784.0),
        ),
        ("$number('0x000000000000000000001F')", json!(31)),
        ("$number('0x10 ')", json!(16)),
        ("$number(' 0b11')", json!(3)),
        ("$number('0o17\\t')", json!(15)),
        ("$number('0x10\\u00a0\\u2028\\ufeff')", json!(16)),
    ] {
        assert_eq!(eval(expr, json!(null)), Some(expected), "{expr}");
    }
    for expr in ["$number('0x10\\u0085')", "$number('0x1g')"] {
        assert_eq!(is_nan(expr), Some(json!(true)), "{expr}");
    }
    // A literal that overflows fails with D1001, as any number that overflows (0.38 #29): 256
    // `f`s round up to 2^1024, more digits are past it.
    for expr in [
        "$number('0x' & $pad('', 256, 'f'))",
        "$number('0x' & $pad('', 300, 'F'))",
        "$number('0b1' & $pad('', 1024, '0'))",
        "$formatNumber($number('0x' & $pad('', 256, 'f')), '#')",
    ] {
        assert_eq!(eval_err(expr, json!(null)), "D1001", "{expr}");
    }
    // 53 ones, a rounding bit of 0 and a set bit below it: `f64::MAX`.
    assert_eq!(
        eval(
            "$number('0x' & $pad('', 13, 'f') & 'b' & $pad('', 242, 'f'))",
            json!(null)
        ),
        Some(json!(f64::MAX))
    );
    // `Date.parse` rejects a time past 24:00, an offset of 24 hours or more, and a numeric
    // offset or fractional seconds without a time; and a day number beyond JavaScript's range
    // is an invalid date.
    for expr in [
        "$toMillis('2020-01-01T24:01:00Z')",
        "$toMillis('2020-01-01T24:00:01Z')",
        "$toMillis('2020-01-01T24:00:00.001Z')",
        "$toMillis('2020-01-01T24:00:00.0001Z')",
        "$toMillis('2020-01-01T24:00:00.0000000001Z')",
        "$toMillis('2020-01-01T10:00:00+25:00')",
        "$toMillis('2020-01-01T10:00:00+24:00')",
        "$toMillis('2020-01-01+01:00')",
        "$toMillis('2020-01-01-05:00')",
        "$toMillis('2020-01+01:00')",
        "$toMillis('2020-01-01.5')",
        "$toMillis('2024-99999999999999999999', '[Y0001]-[d1]')",
        "$toMillis('2024-999999999', '[Y0001]-[d1]')",
    ] {
        assert_eq!(is_nan(expr), Some(json!(true)), "{expr}");
    }
    for (expr, millis) in [
        ("$toMillis('2020-01-01T24:00:00Z')", 1_577_923_200_000_u64),
        ("$toMillis('2020-01-01T24:00:00.0000Z')", 1_577_923_200_000),
        ("$toMillis('2020-01-01T10:00:00.0009Z')", 1_577_872_800_000),
        ("$toMillis('2020-01-01T10:00:00+2359')", 1_577_786_460_000),
        ("$toMillis('2020-01-01Z')", 1_577_836_800_000),
        ("$toMillis('2021-400', '[Y]-[d]')", 1_612_396_800_000),
    ] {
        assert_eq!(eval(expr, json!(null)), Some(json!(millis)), "{expr}");
    }
    // `S0401` and `S0402` are at the end of `<` plus the UTF-16 offset in the signature.
    for (source, code, position) in [
        ("function($x)<ééé<n>>{$x}", "S0401", 17),
        ("function($x)<ééé(n<n>)>{$x}", "S0402", 17),
        ("function($x)<😀<n>>{$x}", "S0401", 16),
        ("'é' & function($x)<n<s>>{$x}", "S0401", 21),
    ] {
        let err = Expression::compile(source).unwrap_err();
        assert_eq!(err.code(), code, "{source}");
        assert_eq!(err.position(), Some(position), "{source}");
    }
}

#[test]
fn missing_arguments_behave_as_in_javascript() {
    // Found by `cargo xtask differential`. jsonata-js computes `Math.pow(1, undefined)`, which is
    // NaN.
    for source in [
        "$power(1, nothing)",
        "$power(-1, nothing)",
        "$power(2, nothing)",
    ] {
        let err = Expression::compile(source)
            .unwrap()
            .evaluate(Some(&json!({})), &Bindings::new())
            .unwrap_err();
        assert_eq!(err.code(), "D3061", "{source}");
    }
}

#[test]
fn match_offsets_count_utf16_units_from_where_the_last_match_ended() {
    let backwards = "function($s){ {'start': 3, 'match': 'b', 'next': function(){ \
                     {'start': 2, 'match': 'a', 'next': function(){ () }} }} }";
    for (source, expected) in [
        ("$match('𝄞a𝄞b', /[ab]/).index", json!([2, 5])),
        ("$replace('𝄞a𝄞b𝄞', /[ab]/, 'x')", json!("𝄞x𝄞x𝄞")),
        ("$split('𝄞a𝄞b𝄞', /[ab]/)", json!(["𝄞", "𝄞", "𝄞"])),
        // `next` asked twice gives the same match.
        (
            "($m := /b/('𝄞b𝄞b'); [$m.next().start, $m.next().start, $m.next().end])",
            json!([5, 5, 6]),
        ),
        // A search from an offset, one inside a pair and one past the text.
        ("/b/('𝄞b𝄞b', 3).start", json!(5)),
        ("/b/('𝄞b𝄞b', 1).start", json!(2)),
        // A matcher of the expression's own may go backwards.
        (
            &format!("$replace('𝄞abc', {backwards}, 'x')"),
            json!("𝄞axabxbc"),
        ),
    ] {
        assert_eq!(eval(source, json!(null)), Some(expected), "{source}");
    }
    assert_eq!(eval("/b/('𝄞b𝄞b', 100)", json!(null)), None);
}

/// The range operator counts from −2^53 to 2^53 − 1, where each number and the next are exact
/// (0.38 #4): `[1e20..1e20]` gave `[9223372036854776000]`, and jsonata-js counts until the memory
/// runs out. A range that is empty or too long is as in jsonata-js wherever its ends are, which
/// failed as an end that is not an integer (0.41 #12). The size limit is checked before the range
/// is built.
#[test]
fn ranges_are_counted_where_numbers_are_exact() {
    let code = |source: &str, options: &Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), options)
            .err()
            .map(|e| e.code().to_owned())
    };
    let none = Options::new();
    for (source, expected) in [
        ("[1e20..1e20]", "T2003"),
        ("[9007199254740992..9007199254740992]", "T2003"),
        ("[9007199254740991..9007199254740992]", "T2004"),
        ("[-9007199254740994..-9007199254740992]", "T2003"),
        // As in jsonata-js: the ends are integers, and then the length is checked.
        ("[-1e20..1]", "D2014"),
        ("[1..9007199254740992]", "D2014"),
        ("[1e21..'x']", "T2004"),
        ("['x'..1e21]", "T2003"),
        ("[1.5..1e21]", "T2003"),
    ] {
        assert_eq!(code(source, &none).as_deref(), Some(expected), "{source}");
    }
    for source in ["[1e21..5]", "[1..-1e20]", "[1e20..missing]"] {
        assert_eq!(eval(source, json!(null)), Some(json!([])), "{source}");
    }
    assert_eq!(
        eval("[9007199254740989..9007199254740991]", json!(null)),
        Some(json!([
            9007199254740989_u64,
            9007199254740990_u64,
            9007199254740991_u64
        ]))
    );
    assert_eq!(
        eval("[-9007199254740992..-9007199254740990]", json!(null)),
        Some(json!([
            -9007199254740992.0,
            -9007199254740991_i64,
            -9007199254740990_i64
        ]))
    );
    // Past 1e7 items, `D2014` as in jsonata-js; within it, the size limit.
    assert_eq!(code("[1..10000001]", &none).as_deref(), Some("D2014"));
    let ten = Options::new().max_array_length(10);
    assert_eq!(code("[1..10]", &ten), None);
    assert_eq!(code("[1..11]", &ten).as_deref(), Some("U1001"));
    assert_eq!(code("[1..10000001]", &ten).as_deref(), Some("D2014"));
}

/// `@$` names no variable, so it binds none, and the path goes on from the items of its step as
/// in jsonata-js (0.41 #12): it went on from what holds them, as after `@$v`.
#[test]
fn a_focus_without_a_name_binds_nothing() {
    let input = json!({"b": [1, 2], "d": 5, "a": {"b": {"c": 3}}});
    for (source, expected) in [
        ("b@$", json!([1, 2])),
        ("b@$[$ = 1]", json!(1)),
        ("b@$#$i.[$, $i]", json!([[1, 0], [2, 1]])),
        ("b@$.%.d", json!([5, 5])),
        ("b@$^(>$)", json!([2, 1])),
        ("b@$v.b@$", json!([1, 2, 1, 2])),
        ("a.b@$.c", json!(3)),
        // One that has a name.
        ("b@$v.d", json!([5, 5])),
    ] {
        assert_eq!(eval(source, input.clone()), Some(expected), "{source}");
    }
}

/// An order-by keeps the keys of a term once a comparison reaches it (0.38 #4): a thousand
/// terms over a hundred thousand items took 10^8 slots up front, gigabytes, where distinct
/// keys reach the first term only.
#[test]
fn an_order_by_keeps_the_keys_of_the_terms_it_reaches() {
    let terms = vec!["-$"; 1000].join(", ");
    assert_eq!(
        eval(&format!("[1..100000]^({terms})[[0, -1]]"), json!(null)),
        Some(json!([100000, 1]))
    );
    // Ties reach the next terms, whose keys are kept too.
    assert_eq!(
        eval(
            "[{'a': 1, 'b': 2}, {'a': 0, 'b': 1}, {'a': 1, 'b': 1}]^(a, >b, c).b",
            json!(null)
        ),
        Some(json!([1, 2, 1]))
    );
}

/// A signature is matched in time polynomial in its parameters and the arguments, without
/// recursion per parameter (0.38 #4): twenty `n+` against forty arguments took 7·10^10 steps of
/// backtracking, and a hundred thousand `n?` overflowed the stack.
#[test]
fn signatures_match_in_polynomial_time() {
    let plus = "n+".repeat(20);
    let numbers = (1..=40)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(
        eval(
            &format!("function($a, $b)<{plus}>{{[$a, $b]}}({numbers})"),
            json!(null)
        ),
        Some(json!([1, 2]))
    );
    let err = Expression::compile(&format!("function($a)<{plus}>{{$a}}({numbers}, 'x')"))
        .unwrap()
        .evaluate(None, &Bindings::new())
        .unwrap_err();
    assert_eq!(err.code(), "T0410");
    assert_eq!(err.detail("index"), Some(&json!(41)));

    let optional = "n?".repeat(100_000);
    assert_eq!(
        eval(&format!("function($a)<{optional}>{{$a}}(1)"), json!(null)),
        Some(json!(1))
    );
    let err = Expression::compile(&format!("function($a)<{optional}>{{$a}}(1, 'x')"))
        .unwrap()
        .evaluate(None, &Bindings::new())
        .unwrap_err();
    assert_eq!(err.code(), "T0410");
    assert_eq!(err.detail("index"), Some(&json!(2)));
}

#[test]
fn a_signature_reads_what_follows_a_type_as_jsonata_js_does() {
    // jsonata-js writes a parameter as a regular expression, `[sm]?`, and since 2.3.3 reads
    // back the set and the two characters after it: a `]` in a choice ends the set, and `??`,
    // `-?` and `+?` take as few arguments as they can. Until 0.41 #12 jlens refused every
    // argument for a choice that holds a `]`, and took as many as it could.
    for (signature, args, expected) in [
        ("(sn)+", "'a', 1", Ok(json!({"x": "a", "y": 1}))),
        ("(s]?)", "", Ok(json!({}))),
        ("(s]?)", "'a'", Ok(json!({"x": "a"}))),
        ("(s]?)", "1", Err(("T0410", 1))),
        ("(s]?)", "$nothing", Err(("T0410", 1))),
        ("(s]+n)", "'a', 'b'", Ok(json!({"x": "a", "y": "b"}))),
        ("(s]+n)", "'a', 1", Err(("T0410", 2))),
        ("(s]n)", "'a'", Ok(json!({"x": "a"}))),
        ("(s]n)", "'a', 1", Err(("T0410", 2))),
        ("(])", "'a'", Err(("T0410", 1))),
        ("a?x?", "1", Ok(json!({"x": [1]}))),
        // The argument is the second parameter's, which wraps it in no array.
        ("a??x?", "1", Ok(json!({"x": 1}))),
        ("a??x?", "1, 2", Ok(json!({"x": [1], "y": 2}))),
        ("s+?s+", "'a', 'b', 'c'", Ok(json!({"x": "a", "y": "b"}))),
        ("s-s?", "'a'", Ok(json!({"x": "a"}))),
        ("s-?s?", "'a'", Ok(json!({"x": "ctx", "y": "a"}))),
        ("s--s?", "'a'", Ok(json!({"x": "ctx", "y": "a"}))),
        ("n-", "", Err(("T0411", 1))),
        // Any context stands for an argument that is optional before its `-`.
        ("n?-", "", Ok(json!({"x": "ctx"}))),
        ("(s]?)-", "", Err(("T0411", 1))),
    ] {
        let source = format!("(function($x, $y)<{signature}>{{{{'x': $x, 'y': $y}}}}({args}))");
        let result = Expression::compile(&source)
            .unwrap()
            .evaluate(Some(&json!("ctx")), &Bindings::new());
        match expected {
            Ok(value) => assert_eq!(result.unwrap(), Some(value), "{source}"),
            Err((code, index)) => {
                let err = result.unwrap_err();
                assert_eq!(err.code(), code, "{source}");
                assert_eq!(err.detail("index"), Some(&json!(index)), "{source}");
            }
        }
    }
}

#[test]
fn a_block_around_a_tail_call_that_binds_has_a_frame() {
    // The trampoline evaluates a tail call's arguments in the frame its thunk was made in: the
    // block around it needs a frame of its own, or `$x := 2` binds in the lambda's and `$g`
    // reads 2 (0.38 #29). jsonata-js gives 1 for each.
    for source in [
        "(function() { ($x := 1; $g := function() { $x }; ($g($x := 2))) })()",
        "(function() { ($x := 1; $g := function() { $x }; (true ? $g($x := 2))) })()",
        "(function() { ($x := 1; $g := function() { $x }; ($g($eval('$x := 2')))) })()",
    ] {
        assert_eq!(eval(source, json!(null)), Some(json!(1)), "{source}");
    }
    // In a block where the call is not the last expression, the binding holds after it.
    assert_eq!(
        eval(
            "(function() { ($x := 1; $g := function() { $x }; ($g($x := 2); $x)) })()",
            json!(null)
        ),
        Some(json!(2))
    );
}

#[test]
fn a_missing_pattern_is_checked_before_the_limit() {
    // jsonata-js 2.3.0 (pull request #831) gives nothing for a missing pattern or separator
    // whatever the limit, where 2.2.2 read the limit first: an error for a negative one, `[]`
    // or the string for 0. Found again by `cargo xtask differential` after the move to 2.3.0,
    // with the context taken as the string: `$split(nothing, 0)` on "text".
    for source in [
        "$split('abc', nothing, -2.5)",
        "$replace('abc', nothing, 'x', -1)",
        "$split('abc', nothing, 1)",
        "$replace('abc', nothing, 'x', 1)",
        "$split('abc', nothing, 0)",
        "$replace('abc', nothing, nothing, 0)",
        "$split(nothing, 0)",
        "$split(nothing, -1)",
    ] {
        assert_eq!(eval(source, json!("text")), None, "{source}");
    }
    // An empty pattern is still D3010 before the limit is read.
    let err = Expression::compile("$replace('abc', '', 'x', -1)")
        .unwrap()
        .evaluate(Some(&json!(null)), &Bindings::new())
        .unwrap_err();
    assert_eq!(err.code(), "D3010");
}

#[test]
fn a_missing_replacement_removes_what_the_pattern_finds() {
    // Found by `cargo xtask differential`: jsonata-js writes "undefined" for a string pattern
    // (`"aundefined"`) and fails with a `TypeError` for a regex; jlens removes the matches of
    // either (compatibility.md).
    for (source, expected) in [
        ("$replace('abab', 'b', nothing)", json!("aa")),
        ("$replace('abab', 'b', nothing, 1)", json!("aab")),
        ("$replace('abab', /b/, nothing)", json!("aa")),
        ("$replace('abab', /b/, nothing, 1)", json!("aab")),
        (
            "$replace('abab', function($s){ /b/($s) }, nothing)",
            json!("aa"),
        ),
        ("$replace('abab', 'c', nothing)", json!("abab")),
        // The input as the string, the pattern and the missing replacement after it.
        ("$replace('ab', nothing)", json!("")),
    ] {
        assert_eq!(eval(source, json!("ab")), Some(expected), "{source}");
    }
}

/// A matcher function whose match starts past the string, as jsonata-js reads it: the rest of
/// the string is empty, where adding the match's length to `usize::MAX` wrapped to its start,
/// and gave `"helloXhello"` (0.38 #14).
#[test]
fn a_match_past_the_string_leaves_nothing_after_it() {
    for (start, expected) in [("1e30", "helloX"), ("5", "helloX"), ("2", "heXlo")] {
        let source = format!(
            "$replace('hello', function($s) {{ {{'match': 'a', 'start': {start}, 'end': {start},              'groups': [], 'next': function() {{ $undef }}}} }}, 'X')"
        );
        assert_eq!(
            eval(&source, json!(null)),
            Some(json!(expected)),
            "{source}"
        );
    }
}

/// Past the items compared one by one, each kind of value keeps what `=` tells apart: functions
/// by identity, numbers by value, whatever the order of an object's fields.
#[test]
fn distinct_past_a_few_items_compares_as_equality_does() {
    for (source, expected) in [
        ("$distinct($append([1..40], [1..40]))[-1]", json!(40)),
        (
            "($f := function($x){ $x }; $g := function($x){ $x };
              $count($distinct([1..40, $f, $g, $f, $g])))",
            json!(42),
        ),
        (
            "$count($distinct($map([1..40], function($i){
              $i % 2 = 0 ? {'a': $i % 20, 'b': 1} : {'b': 1, 'a': $i % 20} })))",
            json!(20),
        ),
        (
            "$count($distinct($map([1..40], function($i){ 0 * ($i % 2 - 0.5) })))",
            json!(1),
        ),
    ] {
        assert_eq!(eval(source, json!(null)), Some(expected), "{source}");
    }
}

#[test]
fn a_builtin_is_one_value_per_evaluation() {
    assert_eq!(eval("$sum = $sum", json!(null)), Some(json!(true)));
    assert_eq!(
        eval("($f := $sum; (function() { $f = $sum })())", json!(null)),
        Some(json!(true))
    );
    assert_eq!(eval("$sum = $count", json!(null)), Some(json!(false)));
}

#[test]
fn the_clock_is_read_once_per_evaluation() {
    // Without `Options::now` and `seed`, the timestamp and the seed come from one clock read,
    // the first time the evaluation needs it.
    let result = eval(
        "[$now() = $now(), $millis() = $millis(), $toMillis($now()) = $millis(), $random() != $random()]",
        Value::Null,
    );
    assert_eq!(result, Some(json!([true, true, true, true])));
}

#[test]
fn the_input_is_found_as_a_variable_unless_it_is_hidden() {
    let input = json!({"a": 1});
    assert_eq!(eval("[1].$$.a", input.clone()), Some(json!(1)));
    assert_eq!(eval("($$ := 5; $$)", input.clone()), Some(json!(5)));
    assert_eq!(
        eval("($f := function(){ $$.a }; {'a': 2}.$f())", input.clone()),
        Some(json!(1))
    );
    // A binding named `$` does not hide the input, as before.
    let bindings = Bindings::new().var("$", 7);
    let result = Expression::compile("$$")
        .unwrap()
        .evaluate(Some(&input), &bindings)
        .unwrap();
    assert_eq!(result, Some(input));
    let result = Expression::compile("$$")
        .unwrap()
        .evaluate(None, &bindings)
        .unwrap();
    assert_eq!(result, None);
}

/// Small differences from jsonata-js 2.3.0, a second pass, each checked there (0.38 #27).
#[test]
fn small_differences_from_jsonata_js_second_pass() {
    let none = json!(null);
    // A built-in declared with no parameter in JavaScript, such as `zip()`, takes one in a
    // partial application, as jsonata-js reads the parameters from the function's text.
    for (expr, expected) in [
        ("$zip([1,2], ?)([3,4])", json!([[1], [2]])),
        ("$zip(?, [1,2])([3,4])", json!([[3], [4]])),
        ("$zip(?)([3,4])", json!([[3], [4]])),
        ("$zip([1], ?, ?)([2], [3])", json!([[1]])),
        ("$random(?)(5) < 1", json!(true)),
    ] {
        assert_eq!(eval(expr, none.clone()), Some(expected), "{expr}");
    }
    // A bare `%` in a predicate is the step's parent, as `(%)` is; it reached the grandparent
    // (jsonata-js leaves it unresolved: compatibility.md).
    let input = json!({"a": {"b": [1, 2]}, "e": {"f": {}}});
    for (expr, expected) in [
        ("a[%]", Some(json!({"b": [1, 2]}))),
        ("a[(%)]", Some(json!({"b": [1, 2]}))),
        ("a[%].b", Some(json!([1, 2]))),
        ("a.b[%]", Some(json!([1, 2]))),
        ("a.b[%].%", Some(json!([{"b": [1, 2]}, {"b": [1, 2]}]))),
        ("e.f[%]", Some(json!({}))),
        ("b[%]", None),
    ] {
        assert_eq!(eval(expr, input.clone()), expected, "{expr}");
    }
    for source in ["$[%]", "$[(%)]"] {
        let err = Expression::compile(source).unwrap_err();
        assert_eq!(err.code(), "S0217", "{source}");
    }
    // `$replace` keeps `start + length` as jsonata-js does, and `substring` reads a negative
    // or NaN offset as 0.
    let matcher = |start: &str| {
        format!(
            "$replace('hello', function($s){{{{'match': 'e', 'start': {start}, 'end': 0, \
             'groups': [], 'next': function(){{$u}}}}}}, 'X')"
        )
    };
    for (start, expected) in [
        ("-2", "Xhello"),
        ("0/0", "Xhello"),
        ("-9", "Xhello"),
        ("1.5", "hXllo"),
        ("3", "helXo"),
        ("1e300", "helloX"),
    ] {
        let expr = matcher(start);
        assert_eq!(eval(&expr, none.clone()), Some(json!(expected)), "{expr}");
    }
    // A regex called from past the string's end finds nothing, as `RegExp.prototype.exec`.
    for (expr, expected) in [
        ("(/a*/)('a', 5)", None),
        ("(/a*/)('a', 2)", None),
        (
            "(/a*/)('a', 1)",
            Some(json!({"match": "", "start": 1, "end": 1, "groups": []})),
        ),
        (
            "(/a*/)('a', 1.9)",
            Some(json!({"match": "", "start": 1, "end": 1, "groups": []})),
        ),
        (
            "(/a*/)('a', -1)",
            Some(json!({"match": "a", "start": 0, "end": 1, "groups": []})),
        ),
        (
            "(/b/)('😀b', 2)",
            Some(json!({"match": "b", "start": 2, "end": 3, "groups": []})),
        ),
        ("(/b/)('😀b', 4)", None),
    ] {
        assert_eq!(eval(expr, none.clone()), expected, "{expr}");
    }
}

/// Small differences from jsonata-js 2.3.0, a third pass, each checked there (0.39 #6).
#[test]
fn small_differences_from_jsonata_js_third_pass() {
    let none = json!(null);
    let cases = |cases: &[(&str, serde_json::Value)]| {
        for (expr, expected) in cases {
            assert_eq!(eval(expr, json!(null)), Some(expected.clone()), "{expr}");
        }
    };
    // A year's width past 32 bits stays itself: `Math.pow(10, -4294967294)` is 0, so the year
    // is NaN; `powi` wrapped the width to 2 and gave "70".
    cases(&[
        ("$fromMillis(0, '[Y,1--4294967294]')", json!("NaN")),
        ("$fromMillis(1e12, '[Y,1--4294967294]')", json!("NaN")),
        ("$fromMillis(0, '[Y,1--400]')", json!("NaN")),
        ("$fromMillis(0, '[Y,1--2]')", json!("0")),
        ("$fromMillis(0, '[Y,1--1]')", json!("1970")),
        ("$fromMillis(0, '[Y,1-2]')", json!("70")),
    ]);
    // `parseInt` and `split(/\s+/)` skip JavaScript's white space: U+FEFF is in it, U+0085 is
    // not. In `$parseInteger`, in a time zone, and in a picture's marker.
    cases(&[
        ("$parseInteger('\\ufeff12', '#0')", json!(12)),
        ("$parseInteger('\\u00a012', '#0')", json!(12)),
        ("$fromMillis(0, '[H]', '\\ufeff+0100')", json!("1")),
        ("$fromMillis(0, '[Y,\\ufeff2]')", json!("70")),
        ("$fromMillis(0, '[Y,2-\\ufeff4]')", json!("1970")),
        ("$fromMillis(0, '[Y,\\u00852]')", json!("1970")),
    ]);
    assert_eq!(
        eval(
            "($x := $parseInteger('\\u008512', '#0'); $x != $x)",
            none.clone()
        ),
        Some(json!(true))
    );
    assert_eq!(
        eval_err("$fromMillis(0, '[H]', '\\u0085+0100')", none.clone()),
        "D3150"
    );
    // A matcher's result without `start`: `str.substring(position, undefined)` takes the rest
    // of the string, and the next position is NaN, read as 0.
    let matcher = |fields: &str, next: &str| {
        format!(r#"function($s){{ {{{fields}, "groups": [], "next": {next}}} }}"#)
    };
    let last = matcher(r#""match": "c", "start": 2"#, "function(){ undefined }");
    let two = matcher(r#""match": "b""#, &last);
    let one = matcher(r#""match": "b", "end": 2"#, "function(){ undefined }");
    for (expr, expected) in [
        (format!("$replace('abcd', {two}, 'x')"), json!("abcdxabxd")),
        (
            format!("$replace('abcd', {two}, 'x', 1)"),
            json!("abcdxabcd"),
        ),
        (format!("$replace('abc', {one}, 'x')"), json!("abcxabc")),
        (
            format!("$split('abcd', {two})"),
            json!(["abcd", "ab", "abcd"]),
        ),
        (format!("$split('abcd', {two}, 1)"), json!(["abcd"])),
        (format!("$split('abc', {one})"), json!(["abc", "c"])),
    ] {
        assert_eq!(eval(&expr, none.clone()), Some(expected), "{expr}");
    }
    // A `start` of null is 0, as `substring` reads it.
    let null_start = matcher(r#""match": "b", "start": null"#, "function(){ undefined }");
    assert_eq!(
        eval(&format!("$replace('abc', {null_start}, 'x')"), none.clone()),
        Some(json!("xbc"))
    );
    // The regex of `Number` finds an octal literal anywhere and a binary one at the end, at
    // any of the places its prefix occurs; `Number` then reads the whole string, NaN here.
    for expr in [
        "$number('0o90o7')",
        "$number('0b20b1')",
        "$number('0b10o7')",
        "$number('0o70b1')",
    ] {
        assert_eq!(
            eval(&format!("($x := {expr}; $x != $x)"), none.clone()),
            Some(json!(true)),
            "{expr}"
        );
    }
    for expr in ["$number('a0o8')", "$number('0b12')"] {
        assert_eq!(eval_err(expr, none.clone()), "D3030", "{expr}");
    }
}

/// The least width of a marker counts digits, so it leaves a year written in roman numerals,
/// letters or words as it is: `[YI,2]` wrote the last two digits of the year, "LXX". And
/// `parseInt`, which reads a number, a time zone and a width, reads hexadecimal digits after
/// `0x`. Each result is jsonata-js 2.3.3's (0.41 #12).
#[test]
fn a_year_not_in_digits_is_whole_and_parse_int_reads_hexadecimal() {
    let year = 1_700_000_000_000i64;
    for (picture, expected) in [
        ("[YI,2]", "MMXXIII"),
        ("[Yi,2-*]", "mmxxiii"),
        ("[YWw,2]", "Two Thousand and Twenty-Three"),
        ("[YA,3]", "BYU"),
        ("[Ywo,2]", "two thousand and twenty-third"),
        // The greatest width cuts it, as it cuts one in digits.
        ("[YI,2-2]", "XXIII"),
        ("[YI,*-2]", "XXIII"),
        ("[Y,2]", "23"),
        ("[Y0001,2]", "2023"),
        ("[MI,3]", "XI"),
        // A width, as a time zone below, is read by `parseInt`.
        ("[M,0x3]", "011"),
        ("[Y,2-0x3]", "023"),
    ] {
        let source = format!("$fromMillis({year}, '{picture}')");
        assert_eq!(
            eval(&source, json!(null)),
            Some(json!(expected)),
            "{source}"
        );
    }
    for (source, expected) in [
        // A year read back is the one written.
        ("$toMillis('MCMLXX', '[YI,2]')", json!(0)),
        (
            "$toMillis('MCMLXX02', '[YI,2][M01]')",
            json!(2_678_400_000u64),
        ),
        // No minutes follow the hours but where `[Z0]` and `[Z01]` write them.
        (
            "$type($toMillis('2020 +01:30', '[Y] [Z0]'))",
            json!("number"),
        ),
        (
            "$exists($toMillis('2020 +01:30', '[Y] [ZI]'))",
            json!(false),
        ),
        ("$parseInteger('0x1F', '0')", json!(31)),
        ("$parseInteger(' -0X1fz', '0')", json!(-31)),
        ("$parseInteger('0,x1,F', '0,0')", json!(31)),
        ("$parseInteger('0x1Fth', '0;o')", json!(31)),
        (
            "$parseInteger('0x20000000000003', '0')",
            json!(9_007_199_254_740_996.0),
        ),
        ("$parseInteger('00x1F', '0')", json!(0)),
        ("$parseInteger('0b11', '0')", json!(0)),
        ("$fromMillis(0, '[H01]:[m01]', '0x10')", json!("00:16")),
        ("$fromMillis(0, '[H01]:[m01]', '-0x10')", json!("23:44")),
    ] {
        assert_eq!(eval(source, json!(null)), Some(expected), "{source}");
    }
    for (source, code) in [
        // `parseInt` gives NaN, which jsonata-js writes (compatibility.md).
        ("$fromMillis(0, '[H01]', '0x')", "D3150"),
        ("$fromMillis(0, '[Y,0x65]')", "D3142"),
    ] {
        assert_eq!(eval_err(source, json!(null)), code, "{source}");
    }
    assert_eq!(
        eval("($x := $parseInteger('0x', '0'); $x != $x)", json!(null)),
        Some(json!(true))
    );
}

/// The letters of an integer add powers of 26, which jsonata-js has from `Math.pow`, rounded once
/// each: products of products gave another last digit from 18 letters on (0.41 #13).
#[test]
fn an_integer_of_many_letters_is_that_of_jsonata_js() {
    for (letters, expected) in [
        ("xebcidsvaaoplgfjhu", 2.743_347_011_728_911e25),
        ("qzmzmlzrmebxcvhpbpd", 5.312_425_769_534_301e26),
        ("fifcazxjaynwlnbghgim", 4.871_056_388_151_229e27),
        ("hhxbqmawohoyztxtxzywe", 1.662_674_684_587_495_5e29),
    ] {
        let source = format!("$parseInteger('{letters}', 'a')");
        assert_eq!(
            eval(&source, json!(null)),
            Some(json!(expected)),
            "{source}"
        );
    }
}

/// Small differences from jsonata-js 2.3.1, a fourth pass, each checked there (0.39 #18).
#[test]
fn small_differences_from_jsonata_js_fourth_pass() {
    let none = json!(null);
    // No key looks up nothing; jsonata-js looks up "undefined" (compatibility.md), and jlens
    // looked up "" before.
    let keys = r#"{"": 1, "undefined": 2}"#;
    for expr in [
        format!("$lookup({keys}, nothing)"),
        format!("$lookup([{keys}, {keys}], nothing)"),
        format!("$lookup({keys}, $x)"),
    ] {
        assert_eq!(eval(&expr, none.clone()), None, "{expr}");
    }
    assert_eq!(
        eval(&format!("$lookup({keys}, '')"), none.clone()),
        Some(json!(1))
    );
    // A transform, a regex and a match's `next` apply partially, as jsonata-js wraps any
    // function in a lambda; they failed with `T1008`.
    let transform = r#"$t := |$|{"b": 2}|"#;
    let regex_match = |m: i64| json!({"match": "a", "start": m, "end": m + 1, "groups": []});
    for (expr, expected) in [
        (
            format!(r#"({transform}; $f := $t(?); $f({{"a": 1}}))"#),
            Some(json!({"a": 1, "b": 2})),
        ),
        (
            format!(r#"({transform}; $t(?)([{{"a": 1}}, {{"a": 2}}]))"#),
            Some(json!([{"a": 1, "b": 2}, {"a": 2, "b": 2}])),
        ),
        (format!("({transform}; $t(?)())"), None),
        (
            format!(r#"({transform}; $t({{"a": 1}}, ?)({{"a": 3}}))"#),
            Some(json!({"a": 1, "b": 2})),
        ),
        (
            format!(r#"({transform}; $map([{{"a": 1}}], $t(?)))"#),
            Some(json!({"a": 1, "b": 2})),
        ),
        ("/a/(?)('xa')".into(), Some(regex_match(1))),
        ("/a/(?)(5)".into(), None),
        ("/a/(?, 2)('aaa')".into(), Some(regex_match(2))),
        ("/a/('aaa', ?)(1)".into(), Some(regex_match(1))),
        ("/a/(?)(?)('ab')".into(), Some(regex_match(0))),
        (
            "$map(['a', 'b', 'ba'], /a/(?))".into(),
            Some(json!([regex_match(0), regex_match(1)])),
        ),
        (
            "($m := /a/('xaya'); $n := $m.next(?); $n())".into(),
            Some(regex_match(3)),
        ),
        (
            "($m := /a/('xaya'); $n := $m.next(?); $n(5))".into(),
            Some(regex_match(3)),
        ),
        ("($m := /a/('xaya'); $m.next(?)().next())".into(), None),
    ] {
        assert_eq!(eval(&expr, none.clone()), expected, "{expr}");
    }
    // Past the transform's signature, `$clone`'s refuses a value that is not an object.
    assert_eq!(
        eval_err(&format!("({transform}; $t(?)(5))"), none.clone()),
        "T0410"
    );
    // An empty subtype matches no item: only an empty array passes.
    let lambda = "function($x)<a<>>{ $x }";
    assert_eq!(
        eval(&format!("({lambda})([])"), none.clone()),
        Some(json!([]))
    );
    for arg in ["[1]", "[[1]]", "['a', 1]", "1", "[{}]"] {
        let expr = format!("({lambda})({arg})");
        assert_eq!(eval_err(&expr, none.clone()), "T0412", "{expr}");
    }
}
