"""The Python package: the cases of the WebAssembly suite (crates/jlens-wasm/tests/suite.mjs)
that apply to it, and the conversions of Python values."""

import codecs
import collections
import copy
import datetime
import enum
import gc
import json
import os
import pathlib
import platform
import subprocess
import sys
import threading
import time
import weakref
from concurrent.futures import ThreadPoolExecutor

import pytest

import jlens
from jlens import Document, Expression, JlensError

ORDER = {
    "customer": {"name": "Acme Stores"},
    "items": [
        {"sku": "A1", "price": 10, "quantity": 2},
        {"sku": "B2", "price": 2.5, "quantity": 4},
    ],
}


def raises(code, call, *args, **kwargs):
    with pytest.raises(JlensError) as info:
        call(*args, **kwargs)
    assert info.value.code == code
    return info.value


def deep_list(levels):
    value = 1
    for _ in range(levels):
        value = [value]
    return value


def deep_dict(levels):
    value = {}
    for _ in range(levels):
        value = {"a": value}
    return value


def test_version():
    assert isinstance(jlens.__version__, str)
    assert jlens.__version__.count(".") == 2


def test_evaluate():
    expr = Expression("$sum(items.(price * quantity))")
    assert expr.evaluate(ORDER) == 30
    assert expr.source == "$sum(items.(price * quantity))"
    assert repr(expr) == "Expression('$sum(items.(price * quantity))')"
    assert Expression("items[price > 5].sku").evaluate(ORDER) == "A1"
    assert Expression("{'n': $count(items)}").evaluate(ORDER) == {"n": 2}


def test_undefined_and_null():
    assert Expression("nothing").evaluate(ORDER) is None
    assert Expression("null").evaluate() is None
    assert Expression("nothing").evaluate_json(json.dumps(ORDER)) is None
    assert Expression("null").evaluate_json() == "null"
    # No input: `$` is undefined.
    assert Expression("$exists($)").evaluate() is False
    assert Expression("$exists($)").evaluate(None) is False


def test_input_values():
    everything = Expression("$")
    value = {"s": "é𝄞", "i": 7, "f": 1.5, "t": True, "n": None, "l": [1, [2]], "d": {"k": {}}}
    assert everything.evaluate(value) == value
    assert everything.evaluate((1, (2, 3))) == [1, [2, 3]]
    assert everything.evaluate(collections.OrderedDict(b=1, a=2)) == {"b": 1, "a": 2}
    assert list(everything.evaluate({"b": 1, "a": 2})) == ["b", "a"]
    # Not finite numbers become null, as in JSON.
    assert everything.evaluate([float("nan"), float("inf")]) == [None, None]
    # An int beyond 64 bits becomes the nearest float.
    assert Expression("$ + 0").evaluate(2**70) == float(2**70)
    # A lone surrogate, which UTF-8 cannot hold, becomes U+FFFD; two side by side are two, not a
    # pair, in a value, a key and a Document (0.38 #25: they became "\U00010000").
    assert everything.evaluate("a\ud800") == "a�"
    assert everything.evaluate("\ud800\udc00") == "��"
    assert Expression("$keys($)").evaluate({"\ud800\udc00": 1}) == "��"
    assert everything.evaluate_document(Document("\ud800\udc00")) == "��"
    assert everything.evaluate("\U00010000\udfff") == "\U00010000�"
    # A key with U+FFFD reads its dict whole, where the key with a lone surrogate is U+FFFD: a
    # lookup of "�" alone missed "\ud800" (0.39 #24).
    surrogate = {"\ud800": 1, "a": {"\udc00": 2}}
    assert Expression("`�`").evaluate(surrogate) == 1
    assert Expression("[`�`, $keys($)]").evaluate(surrogate) == [1, "�", "a"]
    assert Expression("a.`�`").evaluate(surrogate) == 2
    # Subclasses of str, int and float are read as their base type.
    class Text(str):
        pass

    class Level(enum.IntEnum):
        HIGH = 3

    assert everything.evaluate([Text("x"), Level.HIGH, True]) == ["x", 3, True]


def test_no_python_code_while_a_level_is_read():
    # A level is read with its list or dict locked (a critical section of free-threaded Python),
    # so no method of the values it holds is called: an int beyond 64 bits becomes the float of
    # its value, as `int.__float__` gives it, not of what its class's `__float__` returns.
    calls = []

    class Big(int):
        def __float__(self):
            calls.append(self)
            container.clear()
            return 1.5

    for container in ([Big(2**70), 1], {"a": Big(2**70), "b": 1}):
        assert Expression("$").evaluate(container) == (
            [float(2**70), 1] if isinstance(container, list) else {"a": float(2**70), "b": 1}
        )
    assert Expression("$[0]").evaluate([Big(2**70)]) == float(2**70)
    assert Expression("a").evaluate({"a": Big(2**70)}) == float(2**70)

    # A str with a lone surrogate is encoded by `str.encode`, not by its class's `encode`.
    class Text(str):
        def encode(self, *args):
            calls.append(self)
            container.clear()
            return b""

    for container in ([Text("a\ud800"), Text("😀")], {Text("k\udc00"): Text("\ud800")}):
        assert Expression("$").evaluate(container) == (
            ["a�", "😀"] if isinstance(container, list) else {"k�": "�"}
        )
    assert calls == []

    # Nor an error handler a program registers as "surrogatepass": `"utf-8"` encodes with
    # CPython's own (0.38 #33: `"utf-32"` called it, which emptied the dict or gave "").
    def handler(error):
        calls.append(error)
        container.clear()
        raise RuntimeError("boom")

    original = codecs.lookup_error("surrogatepass")
    codecs.register_error("surrogatepass", handler)
    try:
        for container in ([Text("a\ud800"), "\udc00\ud800"], {"k\udc00": "\ud800", "b": 1}):
            assert Expression("$").evaluate(container) == (
                ["a�", "��"] if isinstance(container, list) else {"k�": "�", "b": 1}
            )
    finally:
        codecs.register_error("surrogatepass", original)
    assert calls == []


def test_result_numbers():
    everything = Expression("$")
    assert type(Expression("2.0").evaluate()) is int
    assert type(Expression("1.5").evaluate()) is float
    assert type(Expression("1e20").evaluate()) is int
    assert type(Expression("1e21").evaluate()) is float
    assert everything.evaluate(2**53) == 2**53
    assert type(Expression("-0").evaluate()) is int
    # Integers beyond 64 bits.
    assert Expression("[9e18, 1e19, -1e19]").evaluate() == [9 * 10**18, 10**19, -(10**19)]


def test_results_share_their_keys():
    expression = Expression("[1..3].{'id': $, 'name': 'n' & $}")
    document = Document.from_json("null")
    for result in (expression.evaluate(), expression.evaluate_document(document)):
        assert result == [{"id": n, "name": f"n{n}"} for n in (1, 2, 3)]
        first, last = (list(item) for item in (result[0], result[2]))
        assert all(a is b for a, b in zip(first, last))


def test_unsupported_values_fail_where_they_are_read():
    error = raises("U1004", Expression("a").evaluate, {"a": {1, 2}})
    assert "Object of type set is not JSON serializable" in str(error)
    error = raises("U1004", Expression("a").evaluate, {"a": {1: 2}})
    assert "keys must be str" in str(error)
    raises("U1004", Expression("$").evaluate, datetime.date(2024, 1, 2))
    # A level the expression does not reach is not read.
    assert Expression("b").evaluate({"a": {"set": {1, 2}}, "b": 3}) == 3
    # A path step reads its field alone: the other fields of the dict are read when it is
    # needed whole.
    assert Expression("b").evaluate({"a": {1, 2}, "b": 3, 4: 5}) == 3
    raises("U1004", Expression("$keys($)").evaluate, {"a": {1, 2}, "b": 3})
    raises("U1004", Expression("[b, $]").evaluate, {"b": 3, 4: 5})


def test_fields_read_alone_then_whole():
    order = {"o": {"p": {"x": 1}, "q": 2, "r": [3]}}
    keys = Expression("($p := o.p; [$join($keys(o)), o.p = $p, $count(o.r)])")
    assert keys.evaluate(order) == ["pqr", True, 1]
    assert Expression("[o.q, o, o.missing, o.q]").evaluate(order) == [2, order["o"], 2]


def test_items_read_alone_then_whole():
    # An index reads the items it picks: the item that cannot be read is not reached.
    for items in ([{"code": 1}, {1, 2}, 3], ({"code": 1}, {1, 2}, 3)):
        order = {"items": items}
        assert Expression("items[0].code").evaluate(order) == 1
        assert Expression("($i := -1; items[$i])").evaluate(order) == 3
        assert Expression("[items[5], items[-5], $count(items)]").evaluate(order) == [3]
        raises("U1004", Expression("items[1]").evaluate, order)
        raises("U1004", Expression("$sum(items.code)").evaluate, order)
    # An item read alone is the value the array holds when it is read whole.
    order = {"items": [{"code": 1}, [2], 3]}
    same = Expression("($a := items[0]; $b := items[1]; {'a': $a = items[0], 'all': items, 'b': $b})")
    assert same.evaluate(order) == {"a": True, "all": order["items"], "b": [2]}
    # A cycle through an item read alone.
    looped = []
    looped.append(looped)
    raises("U1004", Expression("$[0]").evaluate, looped)
    # A list made shorter after its length was read: the item past its end is undefined.
    items = [1, 2]
    shorten = Expression("($n := $count(items); $pop(); [$n, items[1]])")
    shorten.register_function("pop", lambda: items.pop())
    assert shorten.evaluate({"items": items}) == [2]


def test_fields_found_whatever_str_their_keys_are():
    class Key(str):
        pass

    name = "".join(["na", "me"])  # not interned
    inputs = [{"name": 1}, json.loads('{"name": 1}'), {name: 1}, {Key("name"): 1}]
    # The first expression names its keys; the second reads its input whole, so it names none.
    for expression in (Expression("name"), Expression("{'n': name, 'k': $keys($)}.n")):
        assert [expression.evaluate(i) for i in inputs] == [1, 1, 1, 1]
        assert expression.evaluate({"other": 1}) is None


def test_cycles_fail_cleanly():
    cyclic = {"a": 1}
    cyclic["self"] = cyclic
    error = raises("U1004", Expression("$").evaluate, cyclic)
    assert "Circular reference detected" in str(error)
    looped = []
    looped.append(looped)
    raises("U1004", Expression("$count(**)").evaluate, looped)
    # A cycle through several levels.
    outer = {"n": 1}
    outer["child"] = {"items": [{"parent": outer}]}
    raises("U1004", Expression("$string($)").evaluate, outer)
    raises("U1004", Expression("child.items.parent").evaluate, outer)
    assert Expression("$count(child.items)").evaluate(outer) == 1
    # A cycle is found when the level that holds it is read: below the levels read, it is not.
    assert Expression("a").evaluate({"a": 1, "b": cyclic}) == 1
    # The same value twice is not a cycle.
    shared = [1, 2]
    assert Expression("$").evaluate({"x": shared, "y": shared}) == {"x": shared, "y": shared}


def test_deep_results_are_audited_on_a_small_stack():
    # Near the deepest result the core writes (1,000 levels): the audit was converted and
    # dropped by recursion, which overflowed a small stack, at every level (0.39 #20). Windows
    # takes the size as the stack's first commit, not its reserve: the check holds elsewhere.
    # The results are freed on this thread: on musl, CPython 3.14+ assumes a stack of 4 MB and
    # frees 990 nested dicts by recursion, which overflows 256 KiB on ARM64 without jlens.
    deep = Expression('($f := function($n) { $n = 0 ? 0 : {"a": $f($n - 1)} }; $f(990))')
    depths, kept = [], []

    def depth(value):
        levels = 0
        while isinstance(value, dict):
            value, levels = value["a"], levels + 1
        return levels

    def run():
        for level in ["off", "decisions", "full"]:
            for max_depth in [4, 1000]:
                audited = deep.evaluate_with_audit(level=level, limits={"max_depth": max_depth})
                depths.append((depth(audited["result"]), depth(audited["audit"]["header"]["result"])))
                kept.append(audited)

    previous = threading.stack_size(256 << 10)
    try:
        thread = threading.Thread(target=run)
        thread.start()
        thread.join()
    finally:
        threading.stack_size(previous)
    assert depths == [(990, 990)] * 6


def test_deep_values_cross_on_a_small_stack():
    # A document, a variable, `evaluate_json`'s result, the audit's input on an early return,
    # and a function's arguments and result nest up to 1,000 levels: each was dropped by
    # recursion (0.39 #40). Built and freed on this thread, as in the test above.
    deep = deep_list(990)
    text = "[" * 990 + "1" + "]" * 990
    seen, kept = [], []

    def call(f, value):
        back = f(value)
        kept.append(back)
        return [back]

    def run():
        document = Document(deep)
        kept.append(Expression("$count($)").evaluate_document(document))
        del document
        seen.append(len(Expression("$").evaluate_json(text) or ""))
        with pytest.raises(ValueError):
            Expression("$").evaluate_with_audit(deep, level="nowhere")
        echo = Expression("$count($call(function($v) { $v }, $x))")
        seen.append(echo.evaluate(None, {"x": deep, "call": call}))

    previous = threading.stack_size(256 << 10)
    try:
        thread = threading.Thread(target=run)
        thread.start()
        thread.join()
    finally:
        threading.stack_size(previous)
    assert seen == [990 * 2 + 1, 1]


def test_deep_values_refused_on_a_small_stack():
    # A deep value where a list of reads or a read is expected was dropped by recursion when it
    # was refused: not a list, or an item `serde_json::from_value` failed on (0.40 #32). Built
    # and freed on this thread, as in the tests above.
    deep = deep_dict(990)
    errors = []

    def run():
        for call in [
            lambda: jlens.union_reads(deep),
            lambda: jlens.union_reads([deep]),
            lambda: jlens.union_read(deep),
            lambda: jlens.union_read([deep_list(990)]),
            lambda: Document.from_json("1", read=deep_list(990)),
        ]:
            try:
                call()
            except (TypeError, ValueError) as e:
                errors.append(type(e))
        # The message of `D1002` writes the operand (0.40 #57).
        try:
            Expression("($count(**); -$)").evaluate(deep)
        except JlensError as e:
            errors.append((e.code, len(str(e)) > 990))

    previous = threading.stack_size(256 << 10)
    try:
        thread = threading.Thread(target=run)
        thread.start()
        thread.join()
    finally:
        threading.stack_size(previous)
    refused = [TypeError, ValueError, TypeError, ValueError, ValueError]
    assert errors == [*refused, ("D1002", True)]


def test_deep_values_fail_cleanly():
    deep = deep_list(100_000)
    for source in ["$", "$string($)", "$count(**)"]:
        raises("U1001", Expression(source).evaluate, deep)
    assert Expression("$count($)").evaluate(deep) == 1
    with pytest.raises(ValueError):
        Document(deep)
    with pytest.raises(ValueError):
        Expression("$").evaluate(None, {"deep": deep})
    assert Expression("$").evaluate(deep_list(900)) == deep_list(900)
    # Read one level at a time, input nested past 1,000 levels fails as in the other bindings,
    # and the levels read are dropped without recursion (0.38 #8).
    bottom = Expression("($f := function($v) { $type($v) = 'array' ? $f($v[0]) : $v }; $f($))")
    assert bottom.evaluate(deep_list(1000)) == 1
    raises("U1004", bottom.evaluate, deep_list(1001))
    error = raises("U1004", bottom.evaluate, deep_list(100_000))
    assert "1000 levels" in str(error)
    # A field looked up, or a length, past 1,000 levels fails as the level read whole does,
    # a missing field included (0.40 #31).
    field = Expression("($f := function($v) { $exists($v.a) ? $f($v.a) : $v.missing }; $f($))")
    keys = Expression("($f := function($v) { $exists($v.a) ? $f($v.a) : $keys($v) }; $f($))")
    count = Expression("($f := function($v) { $type($v[0]) = 'array' ? $f($v[0]) : $count($v) }; $f($))")
    whole = Expression("($f := function($v) { $type($v[0]) = 'array' ? $f($v[0]) : $string($v) }; $f($))")

    def fails(expression, value):
        try:
            expression.evaluate(value)
        except JlensError as e:
            assert e.code == "U1004"
            return True
        return False

    for levels in [998, 999, 1000, 1001, 1002]:
        deep = deep_dict(levels)
        assert fails(field, deep) == fails(keys, deep), levels
        deep = deep_list(levels)
        assert fails(count, deep) == fails(whole, deep), levels
    assert fails(field, deep_dict(1001)) and fails(count, deep_list(1001))
    assert not fails(field, deep_dict(998)) and not fails(count, deep_list(998))
    # Closures chained by a tail-recursive function are dropped without recursion, and the
    # audit of a deep recursion nests at most 250 levels (0.38 #14).
    closures = "$f := function($n, $g) { $n = 0 ? $g : $f($n - 1, function() { $g() }) }"
    assert Expression(f"({closures}; $count([$f(100000, function() {{ 1 }})]))").evaluate() == 1
    recursion = Expression("($f := function($n) { $n ? $f($n - 1) + 1 : 0 }; $f(10000))")
    audited = recursion.evaluate_with_audit()
    assert (audited["result"], audited["audit"]["truncated"]) == (10000, True)
    levels, level = 0, [audited["audit"]["root"]]
    while level:
        levels += 1
        level = [child for node in level for child in node.get("children", [])]
    assert levels == 250


def test_input_is_not_modified():
    value = {"a": [1, 2], "b": {"c": 3}}
    before = copy.deepcopy(value)
    Expression("$ ~> |$|{'a': 'changed', 'z': 1}|").evaluate(value)
    Expression("$ ~> |b|{'c': 4}|").evaluate(value)
    assert value == before


def test_evaluate_json():
    expr = Expression("items.sku")
    assert expr.evaluate_json(json.dumps(ORDER)) == '["A1","B2"]'
    assert Expression("$x").evaluate_json(None, {"x": [1]}) == "[1]"
    with pytest.raises(ValueError):
        expr.evaluate_json("{")
    # A binding that hides a built-in, which the cut takes for the built-in (0.38 #8).
    shadowed = Expression("$count(a)")
    assert shadowed.evaluate_json('{"a": {"b": 42}}', {"count": lambda x: x["b"]}) == "42"


def test_bindings():
    expr = Expression("$limit + $count(items)")
    assert expr.evaluate(ORDER, {"limit": 10}) == 12
    assert expr.evaluate(ORDER, bindings={"limit": 1}) == 3
    assert Expression("$x").evaluate(None, {"x": None}) is None
    assert Expression("$x.y").evaluate(None, {"x": {"y": (1, 2)}}) == [1, 2]
    with pytest.raises(TypeError):
        expr.evaluate(ORDER, [("limit", 1)])
    with pytest.raises(TypeError):
        expr.evaluate(ORDER, {"limit": {1, 2}})
    with pytest.raises(TypeError):
        expr.evaluate(ORDER, {1: 2})
    cyclic = []
    cyclic.append(cyclic)
    with pytest.raises(ValueError, match="Circular reference detected"):
        expr.evaluate(ORDER, {"limit": cyclic})


def test_syntax_errors():
    error = raises("S0203", Expression, "items[")
    assert isinstance(error, Exception)
    assert error.position == 6
    error = raises("S0101", Expression, '"abc')
    assert error.value is None


def test_evaluation_errors():
    error = raises("T2001", Expression("customer.name + 1").evaluate, ORDER)
    assert error.value == "Acme Stores"
    assert error.token == "+"
    assert str(error) == 'The left side of the "+" operator must evaluate to a number'


def test_offsets_count_code_points():
    # 𝄞 is one code point and two UTF-16 code units: the offsets equal those of the ASCII
    # expression with one character in its place.
    for source, ascii in [('"𝄞b" + 1', '"ab" + 1'), ("'é𝄞' & $x(", "'ab' & $x(")]:
        try:
            Expression(source).evaluate()
        except JlensError as error:
            got = (error.position, error.start, error.end)
        try:
            Expression(ascii).evaluate()
        except JlensError as error:
            want = (error.position, error.start, error.end)
        assert got == want
    error = raises("T2001", Expression('"𝄞b" + 1').evaluate)
    source = '"𝄞b" + 1'
    assert source[error.start : error.end] == source
    assert source[error.position - 1] == "+"


def test_guardrails():
    loop = Expression("($f := function($n){ $f($n + 1) }; $f(0))")
    raises("D1012", loop.evaluate, timeout=0.02)
    backtrack = Expression("$contains($, /^(a+)+$/)")
    started = time.monotonic()
    raises("D1012", backtrack.evaluate, "a" * 30 + "!", timeout=0.05)
    assert time.monotonic() - started < 2
    deep = Expression("($f := function($n){ $n = 0 ? 0 : 1 + $f($n - 1) }; $f(100))")
    raises("D1011", deep.evaluate, max_depth=100)
    assert deep.evaluate() == 100
    raises("D1011", Expression("($f := function($n){ $n = 0 ? 0 : 1 + $f($n - 1) }; $f(1000000))").evaluate)


def test_size_limits():
    long = Expression("$pad('', 100, 'x')")
    raises("U1001", long.evaluate, max_string_length=50)
    assert len(long.evaluate(max_string_length=100)) == 100
    raises("U1001", Expression("[1..100]").evaluate, max_array_length=50)
    shared = Expression("($x := {'s': $pad('', 40, 'x')}; {'l': $x, 'r': $x})")
    raises("U1001", shared.evaluate, max_result_size=80)
    raises("U1001", shared.evaluate_json, max_result_size=80)
    assert len(shared.evaluate(max_result_size=200)["r"]["s"]) == 40


def test_the_backtrack_stack_limit():
    backtracks = Expression("$contains($pad('', 2000, 'ab'), /^(a|b)*$/)")
    raises("U1001", backtracks.evaluate, max_backtrack_stack=1000)
    raises("U1001", backtracks.evaluate_json, max_backtrack_stack=1000)
    assert backtracks.evaluate(max_backtrack_stack=100_000) is True
    assert backtracks.evaluate_json(max_backtrack_stack=100_000) == "true"
    with pytest.raises(ValueError):
        backtracks.evaluate(max_backtrack_stack=-1)


def test_clock_and_seed():
    clock = Expression("$now()")
    when = datetime.datetime(2024, 1, 2, 3, 4, 5, tzinfo=datetime.timezone.utc)
    iso = "2024-01-02T03:04:05.000Z"
    millis = int(when.timestamp() * 1000)
    assert clock.evaluate(now=millis) == iso
    assert clock.evaluate(now=when) == iso
    assert clock.evaluate(now=iso) == iso
    # Within 8.64e15 ms of 1970, as a JavaScript date, and as in Java (0.38 #25).
    millis_clock = Expression("$millis()")
    for limit in (8_640_000_000_000_000, -8_640_000_000_000_000):
        assert millis_clock.evaluate(now=limit) == limit
        with pytest.raises(ValueError):
            millis_clock.evaluate(now=limit + (1 if limit > 0 else -1))
    random = Expression("[1..5].$random()")
    assert random.evaluate(seed=7) == random.evaluate(seed=7)
    assert random.evaluate(seed=7) != random.evaluate(seed=8)


def test_invalid_options():
    expr = Expression("1")
    with pytest.raises(TypeError):
        expr.evaluate(timeot=1)
    with pytest.raises(ValueError):
        expr.evaluate(timeout=-1)
    with pytest.raises(TypeError):
        expr.evaluate(max_depth="10")
    with pytest.raises(ValueError):
        expr.evaluate(max_depth=-1)
    with pytest.raises(TypeError):
        expr.evaluate(seed=1.5)
    with pytest.raises(ValueError):
        expr.evaluate(now="not a date")
    with pytest.raises(TypeError):
        expr.evaluate(now=[1])
    assert expr.evaluate(timeout=None, max_depth=None) == 1

    # An int is taken by its value: its class's `__float__` is not called, and what it raised
    # was lost. One too large is an invalid value, not one of another type (0.40 #63).
    class Number(int):
        def __float__(self):
            raise KeyboardInterrupt

    assert expr.evaluate(timeout=Number(5), now=Number(0)) == 1
    for options in ({"timeout": 10**400}, {"now": 10**400}, {"now": -(10**400)}):
        with pytest.raises(ValueError):
            expr.evaluate(**options)
    with pytest.raises(ValueError, match="max_steps must be from 0 to "):
        expr.evaluate(max_steps=2**64)
    with pytest.raises(ValueError, match="limit max_nodes must be from 0 to "):
        expr.evaluate_with_audit(limits={"max_nodes": 2**64})


def test_options_of_every_evaluate_method():
    expr = Expression("[1..5].$random()")
    document = Document(None)
    values = expr.evaluate(seed=7)
    assert expr.evaluate_json(seed=7) == json.dumps(values, separators=(",", ":"))
    assert expr.evaluate_document(document, seed=7) == values
    assert expr.evaluate_with_audit(seed=7, level="off")["result"] == values
    deep = Expression("($f := function($n){ $n = 0 ? 0 : 1 + $f($n - 1) }; $f(100))")
    for call in (
        deep.evaluate,
        deep.evaluate_json,
        lambda **options: deep.evaluate_document(document, **options),
    ):
        assert call(max_depth=None) in (100, "100")
        raises("D1011", call, max_depth=100)
        with pytest.raises(TypeError):
            call(timeot=1)
        with pytest.raises(TypeError):
            call(max_depth="10")
    assert deep.evaluate_with_audit(max_depth=100)["error"]["code"] == "D1011"
    with pytest.raises(TypeError):
        expr.evaluate_with_audit(timeot=1)
    with pytest.raises(TypeError):
        expr.evaluate(None, None, 1)


def test_step_limit_takes_the_steps_rust_counts():
    # The table of exact counts of jlens-core (ADR 0018): each expression succeeds with its
    # count and fails with U1006 with one step less, whatever reads the input, and an audit
    # reports that many.
    path = pathlib.Path(__file__).parents[2] / "jlens-core" / "tests" / "steps.json"
    table = json.loads(path.read_text(encoding="utf-8"))
    document = Document(table["input"])
    text = json.dumps(table["input"])

    def check(expr, steps, bindings=None):
        expr.evaluate(table["input"], bindings, max_steps=steps)
        for call in (
            lambda **options: expr.evaluate(table["input"], bindings, **options),
            lambda **options: expr.evaluate_json(text, bindings, **options),
            lambda **options: expr.evaluate_document(document, bindings, **options),
        ):
            error = raises("U1006", call, max_steps=steps - 1)
            assert error.value == steps - 1, expr.source
        audited = expr.evaluate_with_audit(table["input"], bindings)
        assert audited["audit"]["header"]["steps"] == steps, f"{expr.source}: audited"

    checked = 0
    for group in table["groups"]:
        for source, steps in group["counts"]:
            check(Expression(source), steps)
            checked += 1
    assert checked > 20, "the whole table"
    # A host function's calls back spend the budget too: the call, its name and its
    # arguments, then each call back, a step and the body's 3 nodes.
    check(Expression("$twice(function($x){ $x + 1 }, 1)"), 12, {"twice": lambda f, x: f(f(x))})
    loop = Expression("$sum([1..1000].($ * 2))")
    assert loop.evaluate_with_audit(max_steps=100)["error"]["code"] == "U1006"
    with pytest.raises(ValueError):
        loop.evaluate(max_steps=-1)
    with pytest.raises(TypeError):
        loop.evaluate(max_steps=1.5)


def test_document():
    document = Document(ORDER)
    expr = Expression("$sum(items.price)")
    assert expr.evaluate_document(document) == 12.5
    assert expr.evaluate_document(document, {"x": 1}, max_depth=50) == 12.5
    assert Expression("$").evaluate_document(document) == ORDER
    assert Expression("$").evaluate_document(Document.from_json('{"a": [1]}')) == {"a": [1]}
    assert Expression("$").evaluate_document(Document(None)) is None
    with pytest.raises(ValueError):
        Document.from_json("{")
    with pytest.raises(TypeError):
        Document({"a": object()})
    cyclic = {}
    cyclic["a"] = cyclic
    with pytest.raises(ValueError, match="Circular reference detected"):
        Document(cyclic)
    raises("T2001", Expression("customer.name + 1").evaluate_document, document)


def test_document_scalars():
    # Built once the evaluation has returned, unlike arrays and objects (roadmap 0.26 #7).
    document = Document(ORDER)
    for source in ["customer.name", "1", "2.0", "1.5", "1e20", "1e21", "2e19", "-0", "true",
                   "false", "null", "nothing", "$sum", "items[0].sku", "'é' & customer.name"]:
        expr = Expression(source)
        result = expr.evaluate_document(document)
        assert result == expr.evaluate(ORDER), source
        assert type(result) is type(expr.evaluate(ORDER)), source
    raises("U1001", Expression("customer.name").evaluate_document, document, max_result_size=5)
    assert Expression("customer.name").evaluate_document(document, max_result_size=13) == "Acme Stores"


def test_document_memory_size():
    text = json.dumps(ORDER)
    document = Document.from_json(text)
    held = document.memory_size()
    conversion = held - len(text.encode())
    assert conversion > len(text)
    assert document.memory_size() == held
    expr = Expression("$sum(items.price)")
    cut = Document.from_json(text, expr.reads()["input"])
    assert cut.memory_size() < held
    # A Python value is kept as JSON, which holds more than its text.
    assert Document(ORDER).memory_size() > held
    # A thread that evaluates it keeps a conversion of its own while it lives.
    evaluated, finish = threading.Event(), threading.Event()

    def other():
        assert expr.evaluate_document(document) == 12.5
        evaluated.set()
        finish.wait()

    thread = threading.Thread(target=other)
    thread.start()
    evaluated.wait()
    assert document.memory_size() == held + conversion
    finish.set()
    thread.join()


def test_native_memory():
    document = Document({"items": [{"id": i, "name": f"item {i}"} for i in range(20_000)]})
    # Its size first: the first call converts the document on this thread.
    size = document.memory_size()
    memory = jlens.native_memory()
    assert isinstance(memory, jlens.NativeMemory)
    assert memory.current >= size
    assert memory.peak >= memory.current


def test_native_memory_follows_what_is_held():
    # In a process of its own, so that no other test's memory is counted. mimalloc 2 counted an
    # arena whole when it reserved it where the system overcommits (Linux, macOS), 64 MiB or
    # more, and 32 MiB at a time on Windows; mimalloc 3.7 counts what it hands out (0.41 #5).
    code = (
        "import jlens\n"
        "d = jlens.Document({'items': [{'id': i} for i in range(1000)]})\n"
        "m = jlens.native_memory()\n"
        "assert m.current >= d.memory_size()\n"
        "print(m.current, m.peak)\n"
    )
    env = {k: v for k, v in os.environ.items() if not k.startswith("MIMALLOC_")}
    out = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True, text=True, check=True)
    current, peak = map(int, out.stdout.split())
    assert peak < 32 * 1024 * 1024, (current, peak)


@pytest.mark.skipif(sys.platform != "linux", reason="Linux's large pages")
def test_large_pages_are_the_applications_choice():
    # mimalloc 3.7 asks for them for all its memory, which made pools of threads hold several
    # times what they need; the package asks when the environment says so (0.41 #5).
    code = (
        "def asked():\n"
        "    size = total = 0\n"
        "    for line in open('/proc/self/smaps', encoding='latin-1'):\n"
        "        words = line.split()\n"
        "        if words[0] == 'Size:':\n"
        "            size = int(words[1])\n"
        "        elif words[0] == 'VmFlags:' and 'hg' in words:\n"
        "            total += size\n"
        "    return total * 1024\n"
        "before = asked()\n"
        "import jlens\n"
        "d = jlens.Document({'items': [{'id': i} for i in range(1000)]})\n"
        "print(asked() - before)\n"
    )

    def asked(**options):
        env = {k: v for k, v in os.environ.items() if not k.startswith("MIMALLOC_")} | options
        out = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True, text=True, check=True)
        return int(out.stdout)

    # The least that mimalloc reserves at a time.
    arena = 32 * 1024 * 1024
    assert asked() < arena
    setting = pathlib.Path("/sys/kernel/mm/transparent_hugepage/enabled")
    if setting.exists() and "[never]" not in setting.read_text():
        assert asked(MIMALLOC_ALLOW_THP="1") >= arena


def test_documents_are_released():
    expr = Expression("$count(items)")
    for _ in range(100):
        assert expr.evaluate_document(Document(ORDER)) == 2
    gc.collect()


def test_threads():
    document = Document({"items": list(range(1000))})
    expr = Expression("$sum(items)")
    text = json.dumps({"items": list(range(1000))})

    def work(i):
        return (
            expr.evaluate_document(document),
            expr.evaluate_json(text),
            expr.evaluate({"items": list(range(i))}),
        )

    with ThreadPoolExecutor(8) as pool:
        results = list(pool.map(work, range(64)))
    for i, (from_document, from_json, from_values) in enumerate(results):
        assert from_document == 499500
        assert from_json == "499500"
        assert from_values == sum(range(i))


LOADED_ON_A_THREAD_THAT_ENDS = """
import threading

def load():
    import jlens
    assert jlens.Expression("1 + 1").evaluate(None) == 2

thread = threading.Thread(target=load)
thread.start()
thread.join()
import jlens
expr = jlens.Expression("$sum(items)")
results = []
for i in range(8):
    thread = threading.Thread(target=lambda: results.append(expr.evaluate({"items": [1, 2]})))
    thread.start()
    thread.join()
assert results == [3] * 8, results
"""


def test_loaded_on_a_thread_that_ends():
    # mimalloc 3.3.2 crashed here on glibc, at a later thread's first allocation (roadmap 0.25
    # #11).
    # In a new interpreter, since this one has the package loaded already.
    run = subprocess.run([sys.executable, "-c", LOADED_ON_A_THREAD_THAT_ENDS], capture_output=True)
    assert run.returncode == 0, run.stderr.decode(errors="replace")


MANY_SHORT_LIVED_THREADS = """
import platform
import threading
import jlens

# A host function on another thread needs a large enough stack on musl (the Python guide).
if platform.libc_ver()[0] == "musl":
    threading.stack_size(8 << 20)
expr =jlens.Expression("$sum(items.$twice($))")
expr.register_function("twice", lambda n: n * 2, "<n:n>")
plain = jlens.Expression("$sum(items)")
document = jlens.Document({"items": [1, 2]})
results = []

def work(i):
    if i % 3 == 0:
        results.append(expr.evaluate({"items": [1, 2]}))
    elif i % 3 == 1:
        results.append(plain.evaluate_document(document) * 2)
    else:
        results.append(int(plain.evaluate_json('{"items": [1, 2]}')) * 2)

# One after another, then each starting while the ones before it end.
for i in range(300):
    thread = threading.Thread(target=work, args=(i,))
    thread.start()
    thread.join()
window = []
for i in range(300):
    thread = threading.Thread(target=work, args=(i,))
    thread.start()
    window.append(thread)
    if len(window) == 8:
        window.pop(0).join()
for thread in window:
    thread.join()
assert results == [6] * 600, results
"""


def test_many_short_lived_threads():
    # Each thread's first allocation in the package is its first use of the allocator. In the
    # Java package, mimalloc 3.3.2 now and then ended the process there on Windows, among 300
    # such threads (roadmap 0.40 #39); the fault never showed here, where the same mimalloc
    # was built, so this guards the allocator the package builds. In a new interpreter.
    run = subprocess.run([sys.executable, "-c", MANY_SHORT_LIVED_THREADS], capture_output=True)
    assert run.returncode == 0, run.stderr.decode(errors="replace")


def test_evaluation_lets_other_threads_run():
    # evaluate_json, evaluate_document and evaluate_with_audit detach from the interpreter: a
    # Python thread makes progress meanwhile.
    loop = Expression("($f := function($n){ $f($n + 1) }; $f(0))")

    def code(evaluate):
        with pytest.raises(JlensError) as info:
            evaluate(timeout=0.3)
        return info.value.code

    for evaluate in (
        lambda: code(loop.evaluate_json),
        lambda: code(lambda **options: loop.evaluate_document(Document(None), **options)),
        lambda: loop.evaluate_with_audit(level="off", timeout=0.3)["error"]["code"],
    ):
        ticks = []
        stop = threading.Event()

        def tick():
            while not stop.is_set():
                ticks.append(1)
                time.sleep(0.001)

        thread = threading.Thread(target=tick)
        thread.start()
        try:
            assert evaluate() == "D1012"
        finally:
            stop.set()
            thread.join()
        assert len(ticks) > 5


@pytest.mark.skipif(
    not hasattr(sys, "_is_gil_enabled") or sys._is_gil_enabled(),
    reason="free-threaded Python only",
)
def test_free_threaded_input_changed_by_another_thread():
    # The input must not change during an evaluation, but a change never crashes.
    data = {"items": [{"v": i} for i in range(100)]}
    stop = threading.Event()

    def mutate():
        while not stop.is_set():
            data["items"].append({"v": 0})
            data["items"].pop()
            data["x"] = 1
            del data["x"]

    thread = threading.Thread(target=mutate)
    thread.start()
    try:
        for _ in range(200):
            try:
                Expression("$sum(items.v)").evaluate(data)
            except JlensError as error:
                assert error.code == "U1004"
    finally:
        stop.set()
        thread.join()


SALES_ORDER = {
    "number": "SO-12345",
    "customer": {"login": "alice.walker99", "name": "Acme Stores"},
    "items": [
        {"code": "1", "type": "apparel", "unitPrice": 10000.0, "quantity": 2},
        {"code": "2", "type": "electronic", "unitPrice": 25000.0, "quantity": 1},
        {"code": "3", "type": "electronic", "unitPrice": 12000.0, "quantity": 1},
    ],
}

RULE = """(
  $total := $sum(items.(unitPrice * quantity));
  /** @label "Authorized customer" @message "The customer must be approved." */
  customer.login in ["alice.walker99"]
  and
  /** @label "Minimum total" */
  $total > $minimum
)"""


class RateError(Exception):
    code = "ACME01"


def test_host_functions_in_the_bindings():
    def collect(*args):
        return list(args)

    bindings = {
        "add": lambda a, b: a + b,
        "args": collect,
        "types": lambda *args: [type(a).__name__ for a in args],
        "two": lambda v, i: [v, i],
        "pair": lambda: [{"a": 1}, {"a": 2}],
        "nothing": lambda: None,
        "rate": 0.5,
    }

    def ev(source, input=None):
        return Expression(source).evaluate(input, bindings)

    assert ev("$add(1, 2)") == 3
    assert ev("$add(price, $rate)", {"price": 2}) == 2.5
    assert ev("$args(1, 'a', missing, {'k': [1]})", {}) == [1, "a", None, {"k": [1]}]
    assert ev("$types($add, function($x) { $x }, 1)") == ["Function", "Function", "int"]
    assert ev("$pair().a") == [1, 2]
    assert ev("$nothing()") is None
    assert ev("$exists($nothing())") is False
    # The arity, which higher-order functions use, counts the parameters without a default.
    assert ev("$map([5, 6], $args)") == [[5], [6]]
    assert ev("$map([5, 6], $two)") == [[5, 0], [6, 1]]
    assert ev("$add(?, 1)(41)") == 42
    assert ev("$type($add)") == "function"
    assert ev("$sum([1])", {}) == 1
    assert Expression("$sum([1])").evaluate(None, {"sum": lambda *a: "mine"}) == "mine"
    assert Expression("$f()").evaluate_json("{}", {"f": lambda: {"a": 1}}) == '{"a":1}'
    document = Document({"a": 2})
    assert Expression("$f(a)").evaluate_document(document, {"f": lambda x: x * 2}) == 4
    # Methods, classes and built-in functions are callables too.
    assert Expression("$upper('a')").evaluate(None, {"upper": str.upper}) == "A"
    assert Expression("$len('abc')").evaluate(None, {"len": len}) == 3


DEL_EVALUATES = """
from jlens import Expression
expr = Expression("$tax()")
seen = []
class Evaluates:
    def __call__(self):
        return 1
    def __del__(self):
        seen.append(expr.evaluate(None, {"tax": lambda: 0}))
expr.register_function("tax", Evaluates())
expr.register_function("tax", lambda: 3)
print(seen)
"""


def test_register_function():
    expr = Expression("$tax(100) + price.$tax()")
    expr.register_function("tax", lambda amount, rate: amount * (rate or 0.25), "<n-n?:n>")
    assert expr.evaluate({"price": 8}) == 27
    raises("T1006", Expression("$tax('x')").evaluate)
    typed = Expression("$tax('x')")
    typed.register_function("$tax", lambda a: a, "<n:n>")
    error = raises("T0410", typed.evaluate)
    assert (error.position, error.token) == (5, "tax")
    # The bindings take precedence; registering again replaces the function.
    assert expr.evaluate({"price": 8}, {"tax": lambda *a: 1}) == 2
    expr.register_function("tax", lambda *a: 3)
    assert expr.evaluate({"price": 8}) == 6
    # A name loses one `$` at most: `$$f` is `$f`, not `f` (0.40 #10).
    dollars = Expression("$$f(1)")
    dollars.register_function("$$f", lambda a: a + 1)
    assert dollars.evaluate() == 2
    with pytest.raises(JlensError) as info:
        expr.register_function("f", lambda: 1, "<n<s>:n>")
    assert info.value.code.startswith("S04")
    with pytest.raises(TypeError):
        expr.register_function("f", 1)
    # A function replaced is dropped after the lock: its `__del__` may evaluate the expression
    # (0.38 #8). In a new interpreter, as the deadlock held the GIL.
    run = subprocess.run([sys.executable, "-c", DEL_EVALUATES], capture_output=True, timeout=30)
    assert (run.returncode, run.stdout.strip()) == (0, b"[0]"), run.stderr.decode(errors="replace")
    # Usable from other threads, given a large enough stack on musl (see the Python guide).
    musl = platform.libc_ver()[0] == "musl"
    previous = threading.stack_size(8 << 20) if musl else 0
    try:
        with ThreadPoolExecutor(4) as pool:
            assert list(pool.map(lambda p: expr.evaluate({"price": p}), range(8))) == [6] * 8
    finally:
        threading.stack_size(previous)


def test_exceptions_of_host_functions_are_raised_again():
    failing = RateError("The rate service is down")

    def rate():
        raise failing

    expr = Expression("1 + $rate()")
    with pytest.raises(RateError) as info:
        expr.evaluate(None, {"rate": rate})
    assert info.value is failing
    assert (info.value.position, info.value.token) == (10, "rate")
    with pytest.raises(RateError):
        expr.evaluate_json(None, {"rate": rate})
    with pytest.raises(RateError):
        expr.evaluate_document(Document({}), {"rate": rate})

    def interrupt():
        raise KeyboardInterrupt

    # An exception that is not an Exception goes through too.
    with pytest.raises(KeyboardInterrupt):
        expr.evaluate(None, {"rate": interrupt})
    # An exception wrapped by $eval is the error of $eval.
    raises("D3121", Expression("$eval('$rate()')").evaluate, None, {"rate": rate})
    audited = expr.evaluate_with_audit(None, {"rate": rate})
    assert (audited["error"]["code"], audited["error"]["message"]) == (
        "ACME01",
        "The rate service is down",
    )
    audited = expr.evaluate_with_audit(None, {"rate": lambda: {}["x"]})
    assert audited["error"]["code"] == "KeyError"
    # A result that cannot be converted fails like an exception.
    cyclic = {}
    cyclic["self"] = cyclic
    with pytest.raises(ValueError, match="the result of \\$rate"):
        expr.evaluate(None, {"rate": lambda: cyclic})
    with pytest.raises(TypeError):
        expr.evaluate(None, {"rate": lambda: {1, 2}})
    # Expressions evaluated by a host function have their own functions and exceptions.
    inner = Expression("$g()")
    nested = {"f": lambda: inner.evaluate(None, {"g": lambda: 20}) + 1}
    assert Expression("$f() * 2").evaluate(None, nested) == 42
    with pytest.raises(RateError) as info:
        Expression("$f()").evaluate(None, {"f": lambda: inner.evaluate(None, {"g": rate})})
    assert info.value is failing
    assert Expression("$add(1, 2)").evaluate(None, {"add": lambda a, b: a + b}) == 3


def test_asynchronous_host_functions_fail_with_u1002():
    async def fetch():
        return 1

    error = raises("U1002", Expression("$fetch()").evaluate, None, {"fetch": fetch})
    assert error.token == "fetch"
    assert "$fetch" in str(error)


def test_awaitables_are_told_by_their_type():
    import asyncio

    # A coroutine is closed, so that Python does not warn that it was never awaited.
    made = []

    async def fetch():
        return 1

    def start():
        made.append(fetch())
        return made[-1]

    raises("U1002", Expression("$start()").evaluate, None, {"start": start})
    assert made[0].cr_frame is None
    # Another awaitable fails too, left as it is.
    loop = asyncio.new_event_loop()
    try:
        future = loop.create_future()
        raises("U1002", Expression("$f()").evaluate, None, {"f": lambda: future})
        assert not future.done()
    finally:
        loop.close()

    # An `__await__` of the instance does not make it awaitable, nor is its `close` called.
    class Record(dict):
        pass

    closed = []
    record = Record(a=1)
    record.__await__ = None
    record.close = lambda: closed.append(1)
    assert Expression("$r()").evaluate(None, {"r": lambda: record}) == {"a": 1}
    assert closed == []
    # Nor is a class with `__await__` awaitable: it has no JSON form.
    with pytest.raises(TypeError):
        Expression("$f()").evaluate(None, {"f": lambda: asyncio.Future})


def test_exceptions_that_are_not_exception_end_the_evaluation():
    calls = []

    def stop():
        raise KeyboardInterrupt

    def leave():
        raise SystemExit(3)

    def swallow(f):
        calls.append(1)
        try:
            return f()
        except BaseException:
            return "caught"

    bindings = {"stop": stop, "leave": leave, "swallow": swallow}
    # Raised by every method, even where the error became another (`$eval`) or was caught.
    for source in (
        "$stop()",
        "$eval('$stop()')",
        "$swallow(function() { $stop() })",
        "$map([1, 2, 3], function() { $swallow(function() { $stop() }) })",
    ):
        expression = Expression(source)
        for evaluate in (
            lambda: expression.evaluate({"a": 1}, bindings),
            lambda: expression.evaluate_json('{"a": 1}', bindings),
            lambda: expression.evaluate_document(Document({"a": 1}), bindings),
            lambda: expression.evaluate_with_audit({"a": 1}, bindings),
        ):
            with pytest.raises(KeyboardInterrupt):
                evaluate()
    # No Python function is called after it: one `$swallow` per expression and method.
    assert len(calls) == 2 * 4
    # `evaluate_with_audit` raises it, rather than reporting it as its `error`.
    with pytest.raises(SystemExit) as info:
        Expression("$leave()").evaluate_with_audit(None, bindings)
    assert info.value.code == 3
    # An `Exception` is still reported.
    audited = Expression("$f()").evaluate_with_audit(None, {"f": lambda: 1 / 0})
    assert audited["error"]["code"] == "ZeroDivisionError"


def test_exceptions_that_are_not_exception_keep_their_location():
    def stop():
        raise KeyboardInterrupt

    expression = Expression("1 + $stop()")
    bindings = {"stop": stop}
    for evaluate in (
        lambda: expression.evaluate({"a": 1}, bindings),
        lambda: expression.evaluate_json('{"a": 1}', bindings),
        lambda: expression.evaluate_document(Document({"a": 1}), bindings),
        lambda: expression.evaluate_with_audit({"a": 1}, bindings),
    ):
        with pytest.raises(KeyboardInterrupt) as info:
            evaluate()
        assert (info.value.position, info.value.token) == (10, "stop")


class Key:
    """A key of a dict whose hash is that of `"a"`: looking `"a"` up calls its `__eq__`."""

    def __init__(self, error):
        self.error = error

    def __hash__(self):
        return hash("a")

    def __eq__(self, other):
        raise self.error


def test_exceptions_that_are_not_exception_are_never_swallowed():
    class Code(Exception):
        @property
        def code(self):
            raise KeyboardInterrupt

    class Text(Exception):
        def __str__(self):
            raise SystemExit(4)

    def raiser(exception):
        def f():
            raise exception

        return f

    # Raised while an `Exception`'s code or text is read: raised in its place, not reported.
    for exception, fatal in ((Code(), KeyboardInterrupt), (Text(), SystemExit)):
        expression = Expression("$f()")
        bindings = {"f": raiser(exception)}
        for evaluate in (
            lambda: expression.evaluate(None, bindings),
            lambda: expression.evaluate_json(None, bindings),
            lambda: expression.evaluate_with_audit(None, bindings),
        ):
            with pytest.raises(fatal):
                evaluate()

    # Raised by the `__eq__` of a key whose hash collides with a field's: raised, not `U1004`.
    raises("U1004", Expression("a").evaluate, {Key(ValueError()): 1})
    with pytest.raises(KeyboardInterrupt):
        Expression("a").evaluate({Key(KeyboardInterrupt()): 1})
    # Or by the text of an `Exception` that it raised, read for the message (0.40 #63).
    with pytest.raises(SystemExit):
        Expression("a").evaluate({Key(Text()): 1})
    # Even when a host function catches the error it stood for, as a failed read ends the
    # evaluation all the same.
    def catch(f):
        try:
            return f()
        except JlensError:
            return "caught"

    caught = Expression("$catch(function() { $$.a })")
    raises("U1004", caught.evaluate, {Key(ValueError()): 1}, {"catch": catch})
    with pytest.raises(KeyboardInterrupt):
        caught.evaluate({Key(KeyboardInterrupt()): 1}, {"catch": catch})


def test_no_code_runs_of_an_exception_that_is_not_exception():
    calls = []

    class Tracked(BaseException):
        def __getattribute__(self, name):
            calls.append(name)
            return super().__getattribute__(name)

        def __getattr__(self, name):
            calls.append(name)
            raise AttributeError(name)

        def __setattr__(self, name, value):
            calls.append(name)
            super().__setattr__(name, value)

        def __str__(self):
            calls.append("str")
            return "text"

    class Property(Tracked):
        @property
        def position(self):
            calls.append("position")

    class Attribute(Tracked):
        token = None

    def caught(call, *args):
        try:
            call(*args)
        except BaseException as e:
            assert calls == [], type(e)
            return object.__getattribute__(e, "__dict__")

    expression = Expression("1 + $stop()")
    # It has the location of the call, but for what it or its class gives (0.40 #63).
    for exception, given in (
        (Tracked, {"position": 10, "token": "stop"}),
        (Property, {"token": "stop"}),
        (Attribute, {"position": 10}),
    ):

        def stop():
            raise exception

        bindings = {"stop": stop}
        assert caught(expression.evaluate, None, bindings) == given
        assert caught(expression.evaluate_json, None, bindings) == given
        assert caught(expression.evaluate_document, Document(None), bindings) == given
        assert caught(expression.evaluate_with_audit, None, bindings) == given

    located = KeyboardInterrupt()
    located.position = 3

    def interrupt():
        raise located

    assert caught(expression.evaluate, None, {"stop": interrupt}) == {
        "position": 3,
        "token": "stop",
    }
    assert caught(Expression("a").evaluate, {Key(Tracked()): 1}) == {}


def test_a_type_is_named_without_its_metaclass():
    # Before Python 3.11, and in the abi3 wheel on any Python, a type's name was read through
    # its metaclass, whose exception was lost, `KeyboardInterrupt` included (0.40 #63).
    calls = []

    class Meta(type):
        def __getattribute__(cls, name):
            if name in ("__name__", "__qualname__"):
                calls.append(name)
                raise KeyboardInterrupt
            return super().__getattribute__(name)

    class Odd(metaclass=Meta):
        pass

    class OddError(Exception, metaclass=Meta):
        pass

    class OddExit(BaseException, metaclass=Meta):
        pass

    def raiser(exception):
        def f():
            raise exception

        return f

    with pytest.raises(TypeError, match="Object of type Odd is not JSON serializable"):
        Document(Odd())
    with pytest.raises(TypeError, match="keys must be str, not Odd"):
        Document({Odd(): 1})
    for value in ({"a": Odd()}, {"a": {Odd(): 1}}, {"a": [Odd()]}):
        assert " Odd" in str(raises("U1004", Expression("a").evaluate, value))
    audited = Expression("$f()").evaluate_with_audit(None, {"f": raiser(OddError("text"))})
    assert (audited["error"]["code"], audited["error"]["message"]) == ("OddError", "text")
    with pytest.raises(OddExit):
        Expression("$f()").evaluate_with_audit(None, {"f": raiser(OddExit())})
    failed = raises("U1004", Expression("a").evaluate, {Key(OddError("text")): 1})
    assert "OddError: text" in str(failed)
    with pytest.raises(OddExit):
        Expression("a").evaluate({Key(OddExit()): 1})
    assert calls == []


def test_a_lone_surrogate_in_an_exception_is_one_replacement():
    # It was three in the text, and an exception with one in its `code` lost it (0.40 #63).
    class Odd(Exception):
        code = "E\ud800"

        def __str__(self):
            return "text \udc00\ud800"

    def f():
        raise Odd

    audited = Expression("$f()").evaluate_with_audit(None, {"f": f})
    assert (audited["error"]["code"], audited["error"]["message"]) == (
        "E\ufffd",
        "text \ufffd\ufffd",
    )
    failed = raises("U1004", Expression("a").evaluate, {Key(Odd()): 1})
    assert str(failed).endswith("Odd: text \ufffd\ufffd")


def test_a_lone_surrogate_in_an_option_is_an_invalid_value():
    with pytest.raises(ValueError):
        Expression("$now()").evaluate(now="\ud800")
    with pytest.raises(ValueError):
        Expression("1").evaluate_with_audit(limits={"\ud800": 1})


def test_the_parameters_of_a_host_function_read_by_inspect():
    class Callable:
        def __init__(self, error):
            self.error = error

        @property
        def __signature__(self):
            raise self.error

        def __call__(self, *args):
            return len(args)

    # A signature inspect cannot read counts as none.
    assert Expression("$f(1, 2)").evaluate(None, {"f": Callable(RuntimeError())}) == 2
    expression = Expression("$f(1)")
    expression.register_function("f", Callable(ValueError()))
    assert expression.evaluate() == 1
    # An exception that is not an `Exception` is raised.
    with pytest.raises(KeyboardInterrupt):
        Expression("$f()").evaluate(None, {"f": Callable(KeyboardInterrupt())})
    with pytest.raises(KeyboardInterrupt):
        Expression("$f()").register_function("f", Callable(KeyboardInterrupt()))


def test_an_int_past_the_largest_float_is_an_invalid_value():
    class Big(int):
        pass

    for big in (10**400, -(10**400), Big(10**400)):
        with pytest.raises(ValueError):
            Document(big)
        with pytest.raises(ValueError):
            Expression("$x").evaluate(None, {"x": [big]})
        with pytest.raises(ValueError):
            Expression("$").evaluate_with_audit({"a": big})
        # Read one level at a time, it stops the evaluation as any value without JSON form.
        raises("U1004", Expression("a").evaluate, {"a": big})
    with pytest.raises(ValueError):
        Document.from_json("1e400")


def test_a_key_that_only_equals_a_str():
    class Key:
        def __hash__(self):
            return hash("a")

        def __eq__(self, other):
            return other == "a"

    value = {Key(): 1}
    # A path step looks its field up, and finds it; read whole, the key is not a `str`.
    assert Expression("a").evaluate(value) == 1
    error = raises("U1004", Expression("$keys($)").evaluate, value)
    assert "keys must be str" in str(error)
    with pytest.raises(TypeError):
        Document(value)


def test_host_functions_call_the_functions_they_receive():
    def safe(f):
        try:
            return f()
        except JlensError as error:
            return error.code

    bindings = {
        "apply": lambda f, *args: f(*args),
        "shape": lambda f: [type(f).__name__, f.arity],
        "safe": safe,
        "give": lambda f: f(lambda: 1, [2]),
        "add": lambda a, b: a + b,
    }

    def ev(source, more=None, **options):
        return Expression(source).evaluate(None, {**bindings, **(more or {})}, **options)

    assert ev("$apply(function($x, $y) { $x + $y }, 1, 2)") == 3
    assert ev("$apply($uppercase, 'a')") == "A"
    assert ev("$apply($substring(?, 1), 'abc')") == "bc"
    assert ev("$apply($uppercase ~> $trim, ' a ')") == "A"
    assert ev("$apply($add, 1, 2)") == 3
    assert ev("($n := 5; $apply(function() { $n + 1 }))") == 6
    assert ev("$shape(function($a, $b) { 0 })") == ["Function", 2]
    assert ev("$apply($string)") == "null"
    assert ev("$give(function($f, $a) { {'f': $type($f), 'a': $a} })") == {"a": [2]}
    assert ev("$apply(function() { $uppercase })") is None
    # None stands for undefined.
    assert Expression("$f(function($x) { $exists($x) })").evaluate(None, {"f": lambda f: f(None)}) is False
    twice = Expression("$twice(function($n) { $n * 3 }, 2)")
    twice.register_function("twice", lambda f, x: f(f(x)), "<fx:x>")
    assert twice.evaluate() == 18
    # Errors are raised with their codes; the host function may catch them or let them through.
    assert ev("$safe(function() { $error('no') })") == "D3137"
    error = raises("D3137", ev, "$apply(function() { $error('no') })")
    assert str(error) == "no"
    audited = Expression("$apply(function() { 1 + 'a' })").evaluate_with_audit(None, bindings)
    assert (audited["error"]["code"], audited["error"]["position"]) == ("T2002", 23)
    failing = RateError("down")

    def rate():
        raise failing

    with pytest.raises(RateError) as info:
        ev("$apply($rate)", {"rate": rate})
    assert info.value is failing
    raises("D1011", ev, "($f := function($n) { $apply($f, $n + 1) }; $f(0))", max_depth=50)
    # Called after the host function returned, it raises U1005.
    kept = []

    def keep(f):
        kept.append(f)
        return f(1)

    assert ev("$keep(function($x) { $x + 1 })", {"keep": keep}) == 2
    error = raises("U1005", kept[0], 1)
    assert error.token == "keep"
    # Before it reads its arguments, which could not be converted.
    cyclic = []
    cyclic.append(cyclic)
    for argument in ({1, 2}, cyclic, 10**400):
        raises("U1005", kept[0], argument)

    # Called from another thread while the host function runs: U1005 too.
    def other_thread(f):
        with ThreadPoolExecutor(1) as pool:
            return pool.submit(safe, f).result()

    assert ev("$other(function() { 1 })", {"other": other_thread}) == "U1005"
    # Called again while it runs, through another host function: an error, not a crash.
    stash = []

    def outer(f):
        stash.append(f)
        return f()

    reentry = {"outer": outer, "inner": lambda: stash[0]()}
    raises("U1001", ev, "$outer(function() { $inner() })", reentry)
    # Called during an evaluation that lets other threads run.
    expr = Expression("$apply(function($x) { $x * 2 }, a)")
    assert expr.evaluate_json('{"a": 4}', bindings) == "8"
    assert expr.evaluate_document(Document({"a": 5}), bindings) == 10
    assert ev("$apply($add, 2, 3)") == 5


def test_errors_that_host_functions_catch_are_not_kept():
    # Each was kept until the evaluation ended, with what its traceback holds, and compared with
    # each that came after: 20,000 took 7 s (0.41 #15).
    class Local:
        """What a frame of a traceback holds."""

    locals_ = []

    def local():
        value = Local()
        locals_.append(weakref.ref(value))
        return value

    def rate():
        kept = local()  # noqa: F841
        raise RateError("down")

    def safe(f):
        kept = local()  # noqa: F841
        try:
            return f()
        except (JlensError, RateError):
            return None

    def alive():
        gc.collect()
        return sum(ref() is not None for ref in locals_)

    source = "([1..200].$safe(function() { $ % 2 = 0 ? $rate() : 'a' * 1 }); $alive())"
    left = Expression(source).evaluate(None, {"rate": rate, "safe": safe, "alive": alive})
    assert len(locals_) == 300
    # Two for each of the last eight errors, and for the last exception.
    assert left <= 18


def test_an_error_let_through_has_the_place_of_the_call():
    # The error of a function called with arguments that its signature refuses has no place, and
    # names no function: it had none in what `evaluate` raised (0.41 #15).
    source = "$f($uppercase, 1)"
    expected = {
        "code": "T0410",
        "message": 'Argument 1 of function "f" does not match function signature',
        "position": 3,
        "start": 0,
        "end": 17,
        "token": "f",
        "value": 1,
    }

    def fields(error):
        names = ("code", "position", "start", "end", "token", "value")
        return {"message": str(error), **{name: getattr(error, name) for name in names}}

    raised = []

    def f(g, *args):
        try:
            return g(*args)
        except JlensError as error:
            raised.append((error, fields(error)))
            raise

    expression = Expression(source)
    assert expression.evaluate_with_audit(None, {"f": f})["error"] == expected
    for evaluate in (
        lambda: expression.evaluate(None, {"f": f}),
        lambda: expression.evaluate({"a": 1}, {"f": f}),
        lambda: expression.evaluate_json(None, {"f": f}),
        lambda: expression.evaluate_document(Document({}), {"f": f}),
    ):
        error = raises("T0410", evaluate)
        assert fields(error) == expected
        # The one that the host function let through, without a place until then.
        assert error is raised[-1][0]
        assert raised[-1][1] == {
            **expected,
            "message": "Argument 1 of function undefined does not match function signature",
            "position": None,
            "start": None,
            "end": None,
            "token": None,
        }
    # Through two host functions, it is that of the first, which the second one is told.
    nested = Expression("$f(function() { $f($uppercase, 1) })")
    error = raises("T0410", nested.evaluate, None, {"f": f})
    assert (error.position, error.start, error.end) == (18, 16, 18)
    assert raised[-1] == (error, fields(error))
    # An error with a place keeps it.
    error = raises("D3137", Expression("$f(function() { $error('no') })").evaluate, None, {"f": f})
    assert raised[-1] == (error, fields(error))
    assert (str(error), error.token, error.position) == ("no", "error", 22)

    # What the host function wrote in it stays.
    def rewrite(g, *args):
        try:
            return g(*args)
        except JlensError as error:
            error.args = ("rewritten",)
            error.token = "mine"
            raise

    error = raises("T0410", expression.evaluate, None, {"f": rewrite})
    assert (str(error), error.token, error.position) == ("rewritten", "mine", 3)

    # The error of another expression has the place of the call when it has none in its own.
    def inner(source, value):
        return lambda *args: Expression(source).evaluate(value)

    error = raises("U1004", Expression("1 + $f()").evaluate, None, {"f": inner("$", {1})})
    assert (error.position, error.start, error.end, error.token) == (7, 4, 8, "f")
    source = "[1, $error('no')]"
    error = raises("D3137", Expression("1 + $f()").evaluate, None, {"f": inner(source, 1)})
    assert fields(error) == fields(raises("D3137", Expression(source).evaluate, 1))


@pytest.mark.parametrize("others", [0, 7, 8, 100])
def test_an_error_raised_later_is_the_same_one(others):
    caught = []

    def attempt(f):
        try:
            return f()
        except (JlensError, RateError) as error:
            caught.append(error)
            return None

    def rate():
        raise RateError("down")

    def again():
        raise caught[0]

    bindings = {"attempt": attempt, "rate": rate, "again": again}
    for failing, message, place in (
        ("'a' * 1", None, ("*", 7)),
        ("$rate()", "down", ("rate", 6)),
    ):
        source = (
            f"($attempt(function() {{ {failing} }}); "
            f"[1..{others}].$attempt(function() {{ $error('other') }}); $again())"
        )
        expression = Expression(source)
        caught.clear()
        with pytest.raises((JlensError, RateError)) as info:
            expression.evaluate(None, bindings)
        assert info.value is caught[0]
        assert message is None or str(info.value) == message
        # The last eight errors keep the place they were raised at. One before them is an
        # exception of the host function's that raises it, as any other.
        start = source.index(failing)
        found = (info.value.token, info.value.position)
        if others < 8 or failing == "'a' * 1":
            assert found[0] == place[0]
            assert start < found[1] <= start + len(failing)
        else:
            assert found == ("again", source.index("$again") + len("$again("))
        caught.clear()
        audited = expression.evaluate_with_audit(None, bindings)["error"]
        assert audited["start"] == (start if others < 8 else source.index("$again"))


def test_an_argument_of_a_host_function_takes_little_beside_itself():
    # It was made a `serde_json` value first, 72 bytes for each number (0.41 #15). In a process
    # of its own, as the peak is the process's.
    code = (
        "import jlens\n"
        "numbers = '$n := [1..3000000]'\n"
        "peaks = []\n"
        "for use in ('$count($n)', '$f($n)', '$g(function() { $n })'):\n"
        "    e = jlens.Expression(f'({numbers}; {use})')\n"
        "    assert e.evaluate(None, {'f': len, 'g': lambda f: len(f())}) == 3000000\n"
        "    peaks.append(jlens.native_memory().peak >> 20)\n"
        "print(*peaks)\n"
    )
    out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, check=True)
    alone, argument, result = map(int, out.stdout.split())
    # 25 MiB at most, a pointer for each number; they took 206 more.
    assert argument - alone <= 64 and result - alone <= 64, (alone, argument, result)


def test_the_exception_of_a_read_is_the_cause_of_its_error():
    # The message alone told it (0.41 #15).
    failing = ValueError("no")
    value = {Key(failing): 1}
    error = raises("U1004", Expression("a").evaluate, value)
    assert str(error).endswith("ValueError: no")
    assert error.__cause__ is failing
    causes = []

    def catch(f):
        try:
            return f()
        except JlensError as error:
            causes.append(error.__cause__)

    expression = Expression("$catch(function() { $$.a })")
    error = raises("U1004", expression.evaluate, value, {"catch": catch})
    assert error.__cause__ is failing
    assert causes == [failing]
    # One that jlens refuses has none.
    assert raises("U1004", Expression("a").evaluate, {"a": {1}}).__cause__ is None

    # A level that the evaluation went past, read by `$distinct` in case it told items apart, is
    # not the one that stopped it.
    def unread(error):
        value = collections.OrderedDict({Hashed("x"): 1})
        value.popitem()
        value[Hashed("x", error)] = 1
        return value

    class Hashed(str):
        calls = 0

        def __new__(cls, text, error=None):
            made = super().__new__(cls, text)
            made.error = error
            return made

        def __hash__(self):
            self.calls += 1
            if self.error is not None and self.calls > 1:
                raise self.error
            return str.__hash__(self)

    past, last = ValueError("past"), ValueError("last")
    items = [{"t": 1, "v": {"n": i}} for i in range(40)]
    items.insert(3, {"t": 2, "v": unread(past)})
    distinct = "$count($distinct(items))"
    assert Expression(distinct).evaluate({"items": items}) == 41
    for bindings in (None, {"catch": catch}):
        for value, cause in ((unread(last), last), ({"d": {1}}, None)):
            source = f"{distinct} + $count($keys(c.d ? c : c))"
            error = raises("U1004", Expression(source).evaluate, {"items": items, "c": value}, bindings)
            assert error.__cause__ is cause


def test_an_ordered_dict_is_read_in_its_order():
    # What `move_to_end` changed was read as it had been (0.41 #15).
    class Sub(collections.OrderedDict):
        def items(self):
            raise AssertionError("a method of a subclass was called")

        keys = values = __iter__ = items

    def ordered(kind=collections.OrderedDict):
        value = kind(a=1, b=[2], c={"d": 3})
        value.move_to_end("a")
        value.move_to_end("c", last=False)
        return value

    text = '{"c":{"d":3},"b":[2],"a":1}'
    assert json.dumps(ordered(), separators=(",", ":")) == text
    string = Expression("$string($)")
    for value in (ordered(), ordered(Sub)):
        assert string.evaluate(value) == text
        assert string.evaluate([value]) == f"[{text}]"
        assert string.evaluate_document(Document(value)) == text
        assert string.evaluate_with_audit(value)["result"] == text
        assert Expression("$string($v)").evaluate(None, {"v": value}) == text
        assert Expression("$string($f())").evaluate(None, {"f": lambda: value}) == text
        assert Expression("$f(function($x) { $string($x) })").evaluate(
            None, {"f": lambda f: f(value)}
        ) == text
        assert Expression("$keys($)").evaluate(value) == ["c", "b", "a"]
        assert list(Expression("$").evaluate(value)) == ["c", "b", "a"]
        # Fields read alone, before and after the others.
        assert Expression("[a, $keys($), b, c.d]").evaluate(value) == [1, "c", "b", "a", 2, 3]
    # The bindings themselves, and the limits of an audit.
    bindings = collections.OrderedDict(x=1, y=2)
    bindings.move_to_end("x")
    assert Expression("$x - $y").evaluate(None, bindings) == -1
    limits = collections.OrderedDict(max_items=1)
    assert Expression("1").evaluate_with_audit(None, limits=limits)["result"] == 1
    # Another subclass is read as the `dict` it is.
    counter = collections.Counter("abba")
    assert string.evaluate(counter) == '{"a":2,"b":2}'
    assert string.evaluate(collections.OrderedDict()) == "{}"
    # A cycle, and a key that is not a `str`.
    cycle = collections.OrderedDict()
    cycle["self"] = cycle
    raises("U1004", string.evaluate, cycle)
    with pytest.raises(ValueError):
        Document(cycle)
    raises("U1004", string.evaluate, collections.OrderedDict({1: 2}))
    with pytest.raises(TypeError):
        Document(collections.OrderedDict({1: 2}))

    # The hash of a key whose class has its own is asked for, as Python itself does to follow
    # the order: what it raises is told, or raised when it is not an `Exception`.
    class Name(str):
        error = None

        def __hash__(self):
            if self.error is not None:
                raise self.error
            return str.__hash__(self)

    value = collections.OrderedDict({Name("a"): 1, Name("b"): 2})
    value.move_to_end("a")
    assert string.evaluate(value) == '{"b":2,"a":1}'
    Name.error = ValueError("no hash")
    error = raises("U1004", string.evaluate, value)
    assert error.__cause__ is Name.error
    with pytest.raises(ValueError, match="no hash"):
        Document(value)
    Name.error = KeyboardInterrupt()
    for call in (string.evaluate, Document):
        with pytest.raises(KeyboardInterrupt):
            call(value)


def test_an_audit_is_bounded_and_tells_null_from_undefined():
    # An operand that is undefined was `None`, as one that is null is (0.41 #18).
    for source, undefined, shown in [
        ("a = null", [False, False], "null = null"),
        ("b = null", [True, False], "undefined = null"),
        ("1 = 2", None, "1 = 2"),
    ]:
        audited = Expression(source).evaluate_with_audit({"a": None})
        root = audited["audit"]["root"]
        assert root.get("undefinedOperands") == undefined, source
        assert undefined is None or root["operands"] == [None, None], source
        assert f"({shown})" in audited["explanation_text"]
    # Each value was bounded, and not all of them together.
    rows = [{"id": n, "texts": ["x" * 200] * 10} for n in range(10)]
    compared = Expression("$count($map([1..1000], function($i) { $$.rows = $i }))")
    for limits, most in [(None, 9_000_000), ({"max_captured": 100_000}, 2_000_000)]:
        audited = compared.evaluate_with_audit({"rows": rows}, limits=limits)
        assert (audited["result"], audited["audit"]["truncated"]) == (1000, True)
        assert len(json.dumps(audited["audit"], separators=(",", ":"))) < most


def test_evaluate_with_audit():
    expr = Expression(RULE)
    audit = expr.evaluate_with_audit(SALES_ORDER, {"minimum": 60000})
    assert audit["result"] is False
    assert audit["error"] is None
    assert audit["audit"]["header"]["level"] == "decisions"
    assert audit["audit"]["header"]["result"] is False
    assert audit["audit"]["root"]
    failed = [line["text"] for line in audit["explanation"]["lines"] if line["passed"] is False]
    assert any(text.startswith("Minimum total") for text in failed), failed
    assert audit["explanation_text"].startswith("result: false")
    assert "✘ Minimum total" in audit["explanation_text"]

    full = expr.evaluate_with_audit(
        SALES_ORDER, {"minimum": 1}, level="full", limits={"max_nodes": 5}
    )
    assert full["result"] is True
    assert (full["audit"]["nodeCount"], full["audit"]["truncated"]) == (5, True)
    nodes, stack = 0, [full["audit"]["root"]]
    while stack:
        nodes += 1
        stack.extend(stack.pop().get("children", []))
    assert nodes == 5
    off = expr.evaluate_with_audit(SALES_ORDER, {"minimum": 1}, level="off")
    assert off["audit"].get("root") is None

    # A filter's statistics carry its predicate's @id, its source no comments (0.40 #24).
    tagged = Expression('$exists(items[/** @label "dear" @id "prdd:1" */ (price > 2)])')
    tree = tagged.evaluate_with_audit({"items": [{"price": 1}, {"price": 3}]})["audit"]
    filters, stack = [], [tree["root"]]
    while stack:
        node = stack.pop()
        filters.extend(node.get("filters", []))
        stack.extend(node.get("children", []))
    [f] = filters
    assert (f["label"], f["checkId"], f["source"]) == ("dear", "prdd:1", "(price > 2)")
    assert (f["tested"], f["passed"]) == (2, 1)

    failing = Expression("$x.y + 1").evaluate_with_audit(None, {"x": {"y": "a"}})
    assert failing["error"]["code"] == "T2001"
    assert failing["error"]["value"] == "a"
    assert failing["result"] is None
    limited = Expression("[1..100]").evaluate_with_audit(max_array_length=50)
    assert limited["error"]["code"] == "U1001"
    # A host function's error keeps its message, also with a code of the catalog (0.38 #8).
    inner = Expression("1 + 'a'")
    host = Expression("$sub()").evaluate_with_audit(None, {"sub": lambda: inner.evaluate()})
    message = 'The right side of the "+" operator must evaluate to a number'
    assert (host["error"]["code"], host["error"]["message"]) == ("T2002", message)
    assert host["audit"]["header"]["error"]["message"] == message

    with pytest.raises(ValueError):
        expr.evaluate_with_audit(level="everything")
    with pytest.raises(ValueError):
        expr.evaluate_with_audit(limits={"max_nodez": 1})
    with pytest.raises(TypeError):
        expr.evaluate_with_audit(limits={"max_nodes": "1"})
    with pytest.raises(TypeError):
        expr.evaluate_with_audit(timeot=1)
    cyclic = []
    cyclic.append(cyclic)
    with pytest.raises(ValueError, match="Circular reference detected"):
        expr.evaluate_with_audit(cyclic)


def test_audit_spans_count_code_points():
    source = "'\U0001d11e' = 'x' or /** @label \"B\" */ $b"
    audit = Expression(source).evaluate_with_audit(None, {"b": True})
    spans = []

    def walk(node):
        spans.append((node["source"], node["span"]["start"], node["span"]["end"]))
        for child in node.get("children", []):
            walk(child)

    walk(audit["audit"]["root"])
    comparison = next(span for span in spans if span[0] == "'\U0001d11e' = 'x'")
    assert comparison[1:] == (0, 9)
    assert source[comparison[1] : comparison[2]] == comparison[0]

    # A captured value with a field named `span` is left as it is.
    def outputs(node):
        yield node.get("output")
        for child in node.get("children", []):
            yield from outputs(child)

    span = {"span": {"start": 7, "end": 9}}
    captured = Expression("('\U0001d11e'; $x)").evaluate_with_audit(None, {"x": span}, level="full")
    assert span in list(outputs(captured["audit"]["root"]))


def test_audit_spans_of_a_long_expression_take_no_longer_outside_ascii():
    # Each was counted from the start of the text: those of 8,000 conditions with an accent took
    # ten times what the whole audit takes. Both audits run here, so that their ratio tells.
    def audited(letter):
        source = "[" + ", ".join(f"a{n} = '{letter}'" for n in range(3_000)) + "]"
        expr = Expression(source)
        times = []
        for _ in range(3):
            started = time.perf_counter()
            audit = expr.evaluate_with_audit({"a0": 1})
            times.append(time.perf_counter() - started)
        return source, audit["audit"]["root"]["children"], min(times)

    _, _, plain = audited("e")
    source, nodes, accented = audited("\u00e9")
    assert len(nodes) == 3_000
    for node in nodes:
        span = node["span"]
        assert source[span["start"] : span["end"]] == node["source"]
    assert accented < 4 * plain


def test_builtins():
    assert Expression("($f := $max; $map(items, $string) ~> $f())").builtins() == [
        "map",
        "max",
        "string",
    ]
    assert Expression("sum(a) & $x").builtins() == []


def test_reads_and_union_reads():
    expr = Expression("$sum(items[type = $kind].(unitPrice * quantity))")
    assert expr.reads() == {
        "input": {"items": {"quantity": True, "type": True, "unitPrice": True}},
        "bindings": {"kind": True},
    }
    # A function the analysis does not know may read the context of its call: the whole input.
    priced = Expression("price * $rate(country)")
    assert priced.reads()["input"] is True
    # A Python function does not receive it: given the bindings, the call reads its arguments.
    assert priced.reads({"rate": lambda country: 0.1})["input"] == {"country": True, "price": True}
    # Even when a binding the analysis does not know is used as a value.
    assert Expression("$rate(country) + $kind").reads({"rate": lambda country: 0.1}) == {
        "input": {"country": True},
        "bindings": {"kind": True, "rate": True},
    }
    priced.register_function("rate", lambda country: 0.1)
    assert priced.reads()["input"] == {"country": True, "price": True}
    # A `-` parameter takes the context when the argument is missing; `n` needs no fields of it.
    doubled = Expression("price.$double()")
    doubled.register_function("double", lambda n: n * 2, "<n-:n>")
    assert doubled.reads()["input"] == {"price": {}}
    assert Expression("$eval(rule)").reads()["everyBinding"] is True
    # A variable that only an operator uses is no function that the call may reach (0.41 #3).
    net = "$net := function($p) { $p * 2 }"
    assert Expression(f"({net}; $net(price) * $rate)").reads()["input"] == {"price": True}
    # One put in an object may be, unless the bindings tell the functions.
    put = Expression(f"({net}; $by := {{'net': $net, 'in': $currency}}; ($by.net)(price))")
    put.register_function("other", lambda: 1)
    assert put.reads()["input"] is True
    assert put.reads(None)["input"] is True
    assert put.reads({"currency": "BRL"})["input"] == {"price": True}
    assert put.reads({})["input"] == {"price": True}

    union = jlens.union_reads(
        [Expression("a.b + $x.y").reads(), Expression("$count(c) + $exists(a)").reads()]
    )
    assert union == {"input": {"a": {"b": True}, "c": {}}, "bindings": {"x": {"y": True}}}
    assert jlens.union_reads(({"input": {"a": {"b": True}}, "bindings": {}}, {"input": True})) == {
        "input": True,
        "bindings": {},
    }
    assert jlens.union_reads([]) == {"bindings": {}}
    # The names the expression binds wherever it reads them (0.40 #76), and those of a union.
    inside = Expression("orders.items@$o{$o.id: $sum($o.price) * $rate}").reads()
    outside = Expression("(orders.items@$o.sku; $o.id)").reads()
    assert (inside["bindings"].keys(), inside["locals"]) == ({"o", "rate"}, ["o"])
    assert outside["bindings"].keys() == {"o"} and "locals" not in outside
    assert jlens.union_reads([inside, inside]) == inside
    assert "locals" not in jlens.union_reads([inside, outside])
    # A local whose binding the application left out goes with it.
    kept = {"input": inside["input"], "bindings": {"rate": True}}
    assert jlens.union_reads([{**kept, "locals": ["o"]}]) == kept
    with pytest.raises(TypeError):
        jlens.union_reads({})
    # An array was taken for the members of a `Reads` in their order (0.40 #62).
    for bad in [
        [{"input": False}],
        [{"inputs": True}],
        [{"locals": "o"}],
        [1],
        [[True, {"x": True}, True]],
        [[]],
    ]:
        with pytest.raises(ValueError):
            jlens.union_reads(bad)
    with pytest.raises(TypeError):
        Expression("a").reads([])


def test_union_read_unites_what_expressions_read_of_one_value():
    # One value, the input of one expression and the variable $doc of another.
    read = jlens.union_read(
        [Expression("a.b").reads()["input"], Expression("$count($doc.c)").reads()["bindings"]["doc"]]
    )
    assert read == {"a": {"b": True}, "c": {}}
    assert jlens.union_read(({"a": True}, True)) is True
    assert jlens.union_read([]) == {}
    with pytest.raises(TypeError):
        jlens.union_read({})
    for bad in [[False], [{"a": 1}], [None]]:
        with pytest.raises(ValueError):
            jlens.union_read(bad)


def test_from_json_and_evaluate_json_skip_the_fields_not_read():
    text = '{"a": {"b": 1, "c": 2}, "d": [{"e": 1, "f": 2}], "g": "x"}'
    whole = Expression("$")
    cut = Document.from_json(text, {"a": {"b": True}, "d": {"e": True}})
    assert whole.evaluate_document(cut) == {"a": {"b": 1}, "d": [{"e": 1}]}
    counted = Document.from_json(text, Expression("$count(d)").reads()["input"])
    assert whole.evaluate_document(counted) == {"d": [{}]}
    for read in [True, None]:
        assert whole.evaluate_document(Document.from_json(text, read)) == json.loads(text)
    # Another thread parses the text again, cut the same way.
    with ThreadPoolExecutor(1) as pool:
        assert pool.submit(whole.evaluate_document, cut).result() == {"a": {"b": 1}, "d": [{"e": 1}]}
    with pytest.raises(ValueError):
        Document.from_json(text, {"a": False})
    # Skipped fields are checked as JSON syntax only.
    with pytest.raises(ValueError):
        Document.from_json('{"a": 1, "z": [}', {"a": True})
    assert whole.evaluate_document(Document.from_json('{"a": 1, "z": 1e400}', {"a": True})) == {
        "a": 1
    }
    with pytest.raises(ValueError):
        Document.from_json('{"a": 1, "z": 1e400}')

    # evaluate_json cuts its input by the expression's reads().
    assert Expression("a.b").evaluate_json('{"a": {"b": 1}, "z": 1e400}') == "1"
    with pytest.raises(ValueError):
        Expression("$keys($)").evaluate_json('{"z": 1e400}')
    constant = Expression("1 + 1")
    assert constant.evaluate_json('{"z": 1e400}') == "2"
    with pytest.raises(ValueError):
        constant.evaluate_json("[1,")
    # By its reads with the bindings: a call to one of their functions, or to one registered, reads
    # its arguments, and any other name is a value (0.41 #3).
    text = '{"a": {"b": 1}, "z": 1e400}'
    calls = Expression("$twice(a.b)")
    for _ in range(2):
        assert calls.evaluate_json(text, {"twice": lambda n: n * 2}) == "2"
    with pytest.raises(ValueError):
        calls.evaluate_json(text, {"other": lambda n: n * 2})
    calls.register_function("twice", lambda n: n * 2)
    assert calls.evaluate_json(text) == "2"
    put = Expression("($by := {'id': function($n) { $n }, 'in': $currency}; ($by.id)(a.b))")
    for bindings in [{"currency": "BRL"}, {}, None]:
        assert put.evaluate_json(text, bindings) == "1"


DOCUMENTS_MEMORY_LIMIT = """
import threading
import time
from concurrent.futures import ThreadPoolExecutor
import jlens

def held_comes_to(size):
    # A thread's conversion is given back as its OS thread exits, a moment after `join`.
    deadline = time.monotonic() + 10
    while jlens.documents_memory_held() != size:
        if time.monotonic() > deadline:
            return False
        time.sleep(0.01)
    return True

items = ", ".join(f'{{"id": {i}, "name": "item {i}"}}' for i in range(2000))
text = '{"items": [' + items + ']}'
expr = jlens.Expression("$count(items)")

def code(action):
    try:
        action()
    except jlens.JlensError as e:
        # What tells this limit from the others (0.41 #14).
        assert e.token == "documents", e.token
        return e.code
    return None

def on_another_thread(document):
    found = []
    thread = threading.Thread(target=lambda: found.append(code(lambda: expr.evaluate_document(document))))
    thread.start()
    thread.join()
    return found[0]

assert jlens.documents_memory_held() == 0
first = jlens.Document.from_json(text)
one = jlens.documents_memory_held()
assert one == first.memory_size(), (one, first.memory_size())
conversion = one - len(text)

# Room for a conversion on another thread.
jlens.set_documents_memory_limit(one + conversion + 100)
assert on_another_thread(first) is None
assert held_comes_to(one), "the thread's conversion given back as it ended"

# Another thread's conversion is refused, as this one, which makes no call, keeps its own.
jlens.set_documents_memory_limit(one + 100)
assert on_another_thread(first) == "U1001"
assert jlens.documents_memory_held() == one
assert expr.evaluate_document(first) == 2000

# A second document has no room beside the first one's conversion, which this thread drops, and
# makes again when it evaluates against the first (0.41 #14).
jlens.set_documents_memory_limit(one + conversion)
second = jlens.Document.from_json(text)
for document in (first, second, first):
    assert expr.evaluate_document(document) == 2000
    assert jlens.documents_memory_held() == one + len(text)

# An evaluation keeps the conversion it uses: one within another needs room for both.
nested = jlens.Expression("$count(items) + $inner()")
inner = {"inner": lambda: expr.evaluate_document(second)}
assert code(lambda: nested.evaluate_document(first, inner)) == "U1001"
jlens.set_documents_memory_limit(2 * one)
assert nested.evaluate_document(first, inner) == 4000
assert jlens.documents_memory_held() == 2 * one

# The one used the longest ago goes first: the second's, once the first is used again.
assert expr.evaluate_document(first) == 2000
jlens.set_documents_memory_limit(2 * one + len(text))
third = jlens.Document.from_json(text)
assert jlens.documents_memory_held() == 2 * one + len(text)
del second
assert jlens.documents_memory_held() == 2 * one, "its text, and no conversion"
del third, document

# Another thread keeps a conversion that it does not use, and gives it back at a call.
ready, stop = threading.Event(), threading.Event()

def calls():
    own = jlens.Document.from_json(text)
    ready.set()
    deadline = time.monotonic() + 60
    while not stop.is_set() and time.monotonic() < deadline:
        expr.evaluate({"items": []})
    del own

jlens.set_documents_memory_limit(None)
second = jlens.Document.from_json(text)
other = threading.Thread(target=calls)
other.start()
assert ready.wait(60)
jlens.set_documents_memory_limit(3 * len(text) + 2 * conversion)
# It waits for a moment, in which a loaded machine may not run the other thread.
for _ in range(50):
    refused = code(lambda: nested.evaluate_document(first, inner))
    if refused is None:
        break
stop.set()
other.join()
assert refused is None, refused
del second
jlens.set_documents_memory_limit(None)
assert expr.evaluate_document(first) == 2000
assert held_comes_to(one)

# A document of Python values counts its JSON, then each thread's conversion.
value = jlens.Document({"items": [{"id": i} for i in range(2000)]})
source = jlens.documents_memory_held() - one
assert source > 0
jlens.set_documents_memory_limit(len(text) + source + 100)
assert code(lambda: expr.evaluate_document(value)) == "U1001"
assert jlens.documents_memory_held() == one + source, "nothing dropped where none is enough"
jlens.set_documents_memory_limit(None)
assert expr.evaluate_document(value) == 2000
del value, first
# This thread drops the conversions of the documents gone at its next conversion.
empty = jlens.Document.from_json("[]")
assert jlens.documents_memory_held() == empty.memory_size()

# A new document is charged after this thread drops its conversions of the documents gone, so
# that a thread with no document alive is not refused for them (0.40 #31).
held = jlens.Document.from_json(text)
conversion = held.memory_size() - len(text)
del held, empty
jlens.set_documents_memory_limit(conversion + 1000)
padded = jlens.Document.from_json(" " * conversion + "[]")
assert padded.memory_size() <= conversion + 1000
del padded
jlens.set_documents_memory_limit(None)

# A pool's idle thread keeps its conversion of a document that is gone, which counts until it makes
# a document, or evaluates against one: an evaluation of another input leaves it there, as the guide
# says (0.41.1 #5).
def held_by_others():
    jlens.Document.from_json("0")
    return jlens.documents_memory_held()

pool = ThreadPoolExecutor(1)
document = jlens.Document.from_json(text)
assert pool.submit(expr.evaluate_document, document).result() == 2000
del document
assert held_by_others() >= conversion
assert pool.submit(expr.evaluate, {"items": []}).result() == 0
assert pool.submit(expr.evaluate_json, '{"items": []}').result() == "0"
assert held_by_others() >= conversion
pool.submit(jlens.Document.from_json, "0").result()
assert held_by_others() < conversion
pool.shutdown()
"""


def test_documents_count_against_one_limit():
    # The limit is the process's: in a new interpreter, where no other test holds documents.
    run = subprocess.run([sys.executable, "-c", DOCUMENTS_MEMORY_LIMIT], capture_output=True)
    assert run.returncode == 0, run.stderr.decode(errors="replace")


def test_the_documents_memory_limit_is_a_whole_number():
    # `False` was a limit of 0 bytes, and a negative one an `OverflowError` (0.40 #63).
    try:
        for limit in (True, False, 1.5, "1000", [1]):
            with pytest.raises(TypeError):
                jlens.set_documents_memory_limit(limit)
        for limit in (-1, 2**64):
            with pytest.raises(ValueError):
                jlens.set_documents_memory_limit(limit)
        # None of them set a limit.
        assert Expression("a").evaluate_document(Document({"a": 1})) == 1
    finally:
        jlens.set_documents_memory_limit(None)


def test_the_stubs_all_names_every_public_name():
    # `_jlens.pyi` declares the native module; its `__all__` lists each public name (0.40 #31).
    import ast

    stub = pathlib.Path(jlens.__file__).with_name("_jlens.pyi")
    tree = ast.parse(stub.read_text(encoding="utf-8"))
    declared, listed = set(), None
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.ClassDef)):
            declared.add(node.name)
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            declared.add(node.target.id)
        elif isinstance(node, ast.Assign) and node.targets[0].id == "__all__":
            listed = set(ast.literal_eval(node.value))
    public = {name for name in declared if not name.startswith("_") or name == "__version__"}
    assert listed == public
    assert all(hasattr(jlens._jlens, name) for name in listed)
