from jlens import Expression, JlensError

# ANCHOR: builtins
FUNCTIONS = {"round", "sum", "string"}
VARIABLES = {"rate"}


def refused(text):
    """The names an expression may not use, and those it does not bind."""
    expr = Expression(text)
    reads = expr.reads()
    variables = reads["bindings"].keys() - VARIABLES - set(reads.get("locals", []))
    return set(expr.builtins()) - FUNCTIONS | variables


assert refused("$round($sum(items.price) * $rate, 2)") == set()
assert refused("($f := $millis; $string(id) & $f())") == {"millis"}
assert refused("$sum(items.$price(sku)) * $rate") == {"price"}
# `$o` is the expression's own, though a path with no orders ends before it is bound.
assert refused("orders.items@$o{$o.id: $sum($o.price)}") == set()
assert refused("(orders.items@$o.sku; $o.id)") == {"o"}


# `$eval` evaluates a string, which may name any built-in: an application that allows it
# refuses them at evaluation too, with a host function in each one's place.
def not_allowed():
    raise ValueError("$now is not allowed")


try:
    Expression("$eval('$now()')").evaluate(None, {"now": not_allowed})
except JlensError as error:
    assert error.code == "D3121"  # an error of the string's
# ANCHOR_END: builtins
else:
    raise AssertionError("no error")
