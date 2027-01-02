# Operators

## Arithmetic

| Operator | Meaning |
|---|---|
| `+` | Addition |
| `-` | Subtraction, and negation in prefix form (`-x`) |
| `*` | Multiplication |
| `/` | Division |
| `%` | Remainder, with the sign of the left operand |

Both operands must be numbers (error `T2001` for the left one, `T2002` for the right one), and so
must the operand of a negation (`D1002`). A result too large for a number, such as `1e308 * 10` or
`1 / 0`, is an error (`D1001`).

```jsonata-example
5 + 2 * 3
=> 11
```

```jsonata-example
5 / 2
=> 2.5
```

```jsonata-example
-7 % 3
=> -1
```

```jsonata-example
input: invoice.json
Account.Order[0].Product[0].(Price * Quantity)
=> 68.9
```

```jsonata-example
"5" + 1
=> error T2001
```

If one operand is nothing, the result is nothing. The other one is still checked:

```jsonata-example
missing + 1
=> undefined
```

```jsonata-example
missing + "1"
=> error T2002
```

`0 / 0`, and the remainder of a division by zero, give JavaScript's `NaN`: it is written as `null`,
and arithmetic on it is an error (`T2001`, `T2002`), as it is no number.

```jsonata-example
[0 / 0, 1 % 0]
=> [null, null]
```

Numbers are 64-bit floats, as in JavaScript, and results are printed the way JavaScript prints
them:

```jsonata-example
0.1 + 0.2
=> 0.30000000000000004
```

## Comparison

| Operator | Meaning |
|---|---|
| `=` | Equal: same type and value; arrays and objects are compared deeply |
| `!=` | Not equal |
| `<`, `<=`, `>`, `>=` | Order of numbers, or of strings (by UTF-16 code unit, as in JavaScript: `"Z"` comes before `"a"`, and `"é"` after both) |
| `in` | The left value is one of the values on the right; an array or an object never is |

`=` and `!=` never fail: values of different types are simply not equal. The ordering operators
need two numbers or two strings (errors `T2009`, `T2010`).

```jsonata-example
1 + 1 = 2
=> true
```

```jsonata-example
"1" = 1
=> false
```

```jsonata-example
{"a": [1, 2]} = {"a": [1, 2]}
=> true
```

```jsonata-example
"apple" < "banana"
=> true
```

With nothing on either side, `=`, `in` and also `!=` give `false`, and the ordering operators give
nothing:

```jsonata-example
{"equal": missing = 1, "different": missing != 1, "greater": missing > 1}
=> {"equal": false, "different": false}
```

A condition takes nothing as false, but [`$not`](functions/boolean.md#not) does not make it true:
`$not(missing > 1)` is nothing too. Test a value that may be missing with
[`$exists`](functions/boolean.md#exists).

```jsonata-example
"world" in ["hello", "world"]
=> true
```

```jsonata-example
"hello" in "hello"
=> true
```

```jsonata-example
[[1, 2] in [[1, 2], [3]], [1, 2] = [1, 2]]
=> [false, true]
```

```jsonata-example
input: address.json
"01962 001234" in Phone.number
=> true
```

## Boolean

`and` and `or` convert their operands to Booleans as [`$boolean`](functions/boolean.md#boolean)
does, and stop as soon as the result is known: the right side of `false and x` is never
evaluated. Negation is a function, [`$not`](functions/boolean.md#not).

```jsonata-example
input: library.json
library.books["Aho" in authors and price < 50].title
=> "Compilers: Principles, Techniques, and Tools"
```

The other book by Aho has no `price`: `price < 50` gives nothing, which `and` takes as false.

```jsonata-example
0 or "yes"
=> true
```

```jsonata-example
$not(true and false)
=> true
```

## Strings

`&` joins strings. It is the only operator that converts its operands: non-strings become
strings as by [`$string`](functions/string.md#string), and nothing becomes the empty string.

```jsonata-example
input: address.json
FirstName & " " & Surname
=> "Fred Smith"
```

```jsonata-example
5 & 0 & true & missing
=> "50true"
```

### Template strings

A template string is literal text with expressions in braces, written `«...»`, or `<<...>>`
where guillemets are hard to type (JSONata 2.3). Each expression's value joins the text as `&`
joins it: a string as it is, other values as by `$string`, nothing as the empty string.

```jsonata-example
input: address.json
«{FirstName} {Surname} has {$count(Phone)} phones»
=> "Fred Smith has 4 phones"
```

The text is kept as written, whitespace and quotes included. A backslash escapes what it escapes
in a string literal, and `{`, `}`, `<`, `>`, `«` and `»` too. A `}` in the text must be
escaped (`S0108`), and the first `>>` closes a `<<...>>` template, so text that ends with `>`
escapes it:

```jsonata-example
input: address.json
<<<b>{Surname}</b\>>>
=> "<b>Smith</b>"
```

Between the braces goes any expression, another template among them; a block of several needs
its own parentheses, `{($x := 2; $x * 3)}`, and `{}` adds nothing. In a path, a template is a
string built for each item, never a field name:

```jsonata-example
input: address.json
Phone[type = "office"].«{type}: {number}»
=> ["office: 01962 001234", "office: 01962 001235"]
```

`<<` opens a template only where an operand starts. After an operand it is the less-than
operator, so `"a"<<<b>>` compares `"a"` with the template `<<b>>`.

## Conditionals

`condition ? then : else` evaluates `then` when the condition is true, and `else` otherwise.
The condition is converted to a Boolean. Without an `else` part, a false condition produces
nothing.

```jsonata-example
input: invoice.json
Account.Order.Product.(Price > 100 ? "premium" : "standard")
=> ["standard", "standard", "standard", "premium"]
```

```jsonata-example
false ? "yes"
=> undefined
```

## Defaults

| Operator | Result |
|---|---|
| `a ?: b` | `a` if it is true as a Boolean, else `b`. A fallback for missing *or* falsy values (`null`, `false`, `0`, `""`) |
| `a ?? b` | `a` if it exists (is not nothing), else `b`. A fallback only for missing values |

```jsonata-example
input: address.json
Other.Misc ?: "n/a"
=> "n/a"
```

```jsonata-example
input: address.json
Other.Misc ?? "n/a"
=> null
```

```jsonata-example
0 ?? 1
=> 0
```

All that follows `?:` or `??` is their right side, a comparison or an `and` too. To go on with the
value, put the two sides in parentheses ([Precedence](#precedence)):

```jsonata-example
input: {"discount": 5}
[discount ?? 0 > 10, (discount ?? 0) > 10]
=> [5, false]
```

## Chaining: `~>`

`value ~> $f(args)` calls `$f(value, args)`. Chains read left to right instead of inside out:

```jsonata-example
input: invoice.json
Account.Order.Product.(Price * Quantity) ~> $sum() ~> $round(1)
=> 336.4
```

```jsonata-example
"  Hello  World  " ~> $trim() ~> $uppercase()
=> "HELLO WORLD"
```

A filter or a group-by binds more tightly than `~>`. After a call on its right it is never
evaluated, in jsonata-js too; to filter the result, put the chain in parentheses:

```jsonata-example
[3, 1, 2] ~> $sort()[0]
=> [1, 2, 3]
```

```jsonata-example
([3, 1, 2] ~> $sort())[0]
=> 1
```

With functions on both sides, `~>` composes them into a new function; see
[Function composition](programming.md#function-composition). A
[regular expression](regex.md) on the right tests a string, which is useful in filters.

## Other operators

| Operator | Meaning | See |
|---|---|---|
| `:=` | Binds a variable | [Variables](programming.md#variables) |
| `..` | Integer range, in array constructors | [Ranges](construction.md#ranges) |
| `\|location\|update, delete\|` | Transform a copy of an object | [Transforms](programming.md#transforms) |
| `.`, `[...]`, `^(...)`, `#`, `@`, `%`, `*`, `**` | Path stages | [Paths](paths.md) |

## Precedence

From the tightest binding to the loosest:

| Operators | Associativity |
|---|---|
| Function call `f(...)`, filter `[...]`, `#`, `@` | left |
| `.` | left |
| Grouping `{...}` after a path | left |
| `*`, `/`, `%` | left |
| `+`, `-`, `&` | left |
| `=`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `~>`, `^(...)` | left |
| `?:`, `??`, by their left side alone (below) | right |
| `and` | left |
| `or` | left |
| `? :` | right |
| `:=` | right |

`?:` and `??` bind to what is on their left as the row above them does: `a and b ?? c` is
`a and (b ?? c)`, and `a = b ?? c` is `(a = b) ?? c`. But their right side is all that follows, up to
the end of the expression, or of the parentheses, the array or the argument that they are in, whatever
the operators there: `a ?? b = c` is `a ?? (b = c)`, and `a ?? b and c` is `a ?? (b and c)`.

```jsonata-example
1 ?? true and false
=> 1
```

```jsonata-example
(1 ?? true) and false
=> false
```

Unary minus binds more tightly than grouping and the rows below it, and less tightly than `.` and the
row above it: `-a.b` negates `a.b`, `-a[0]` negates `a[0]`, and `-a{"k": $}` groups `-a`.

```jsonata-example
input: {"price": {"net": 3}, "costs": [4, 5]}
[-price.net, -costs[0], -2 * 3, -price.net{"net": $}]
=> [-3, -4, -6, {"net": -3}]
```

Parentheses override precedence:

```jsonata-example
(5 + 3) * 4
=> 32
```

```jsonata-example
1 < 2 and 2 < 3 or false
=> true
```
