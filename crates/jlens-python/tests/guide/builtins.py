from jlens import Expression, JlensError

# ANCHOR: builtins
FUNCTIONS = {"round", "sum", "string"}
VARIABLES = {"rate"}

expr = Expression("($f := $millis; $round($sum(items.price) * $rate, 2) & $f())")
assert [name for name in expr.builtins() if name not in FUNCTIONS] == ["millis"]
assert expr.reads()["bindings"].keys() <= VARIABLES


# `$eval` evaluates a string, which may name any built-in: an application that allows it
# refuses them at evaluation too, with a host function in each one's place.
def refused():
    raise ValueError("$now is not allowed")


try:
    Expression("$eval('$now()')").evaluate(None, {"now": refused})
except JlensError as error:
    assert error.code == "D3121"  # an error of the string's
# ANCHOR_END: builtins
else:
    raise AssertionError("no error")
