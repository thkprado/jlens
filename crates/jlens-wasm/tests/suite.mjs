// Tests of the jlens WebAssembly package, shared by what runs them: Node.js (node.test.mjs), a
// browser's page or worker (browser.js) and JavaScriptCore's shell (safari.test.mjs). Each case
// receives the initialized module and the environment: `load(path)` reads a file of the
// repository, relative to the tests directory, as text, and `realm(source)` gives the value of a
// script run in another realm (a frame, a `vm` context), where the environment can make one.

const order = {
  number: "SO-12345",
  customer: { login: "alice.walker99", name: "Acme Stores" },
  items: [
    { code: "1", color: "blue", type: "apparel", unitPrice: 10000.0, quantity: 2, tax: 1500.0 },
    { code: "2", color: "black", type: "electronic", unitPrice: 25000.0, quantity: 1, tax: 4000.0 },
    { code: "3", color: "white", type: "electronic", unitPrice: 12000.0, quantity: 1, tax: 3000.0 },
  ],
};

const rule = `(
  $total := $sum(items.(unitPrice * quantity));
  /** @label "Authorized customer" @message "The customer must be approved." */
  customer.login in ["alice.walker99"]
  and
  /** @label "Minimum total" */
  $total > $minimum
)`;

function equal(actual, expected, what = "value") {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`${what}: expected ${e}, got ${a}`);
}

function ok(condition, what) {
  if (!condition) throw new Error(what);
}

function throws(fn, check) {
  try {
    fn();
  } catch (err) {
    check(err);
    return;
  }
  throw new Error("expected an exception");
}

/** What `run` gives, or the code of the error of jlens that it throws, or another error as text. */
function outcome(run) {
  try {
    return run();
  } catch (e) {
    return e.name === "JlensError" ? e.code : String(e);
  }
}

/** The JavaScript engine, told by what its errors have. */
const engine = "line" in new Error() ? "JavaScriptCore" : "fileName" in new Error() ? "SpiderMonkey" : "V8";

/**
 * Gives a function that runs `run` with about `kib` KiB of the engine's stack left, or all there is of a
 * smaller one. They are KiB of V8's frames: JavaScriptCore's are up to six times as large.
 */
function engineStack() {
  // The arguments of a call are put on the stack, 8 bytes each. SpiderMonkey keeps elsewhere those of
  // a native function, of one it has not compiled, called less than ten times, and more than 20,000;
  // JavaScriptCore takes them off before a call that is all a function returns.
  const { apply } = Reflect;
  const page = new Array(16000).fill(0);
  const none = () => {};
  const fits = (n) => { try { apply(none, undefined, page.slice(0, n)); return true; } catch { return false; } };
  function left() {
    if (fits(page.length)) {
      try { return page.length + apply(left, undefined, page); } catch { /* No room for the call itself. */ }
    }
    let room = 0;
    for (let step = 1 << 13; step >= 1; step /= 2) if (fits(room + step)) room += step;
    return room;
  }
  const under = (n, run) => {
    let result;
    if (n <= 0) result = run();
    else apply(() => { result = under(n - page.length, run); }, undefined, page.slice(0, n));
    return result;
  };
  for (let i = 0; i < 20; i++) (left(), under(1, none));
  const room = left();
  const larger = { JavaScriptCore: 6, SpiderMonkey: 1.5, V8: 1 }[engine];
  const within = (kib, run) => under(room - kib * 128 * larger, run);
  within.kib = room / 128 / larger;
  return within;
}

/**
 * Whether the engine's stack is about as large as a page's: 830 KiB or more, as `engineStack` counts
 * them. A worker's has 670 in Firefox, 500 in Chrome and 65 in Safari, where what nests as deep as jlens
 * allows does not fit, and fails with `D1011`.
 */
const pageStack = () => engineStack().kib > 800;

export const cases = [
  // First, in a module that the engine has yet to optimize. It does so function by function, as each has run
  // enough: the parser's before those that walk the tree it made, which Safari's engine still ran with the
  // frames of its baseline compiler, its largest. They went past the end of its stack.
  ["a text nested deep compiles or is refused while the engine optimizes the module (0.41 #30)", (j) => {
    const within = engineStack();
    const texts = [["(", "1", ")"], ["[", "", "]"]].map(([open, inner, close]) => open.repeat(990) + inner + close.repeat(990));
    for (let i = 0; i < 60; i++) {
      const kib = [400, 200, 150, 120][i % 4];
      const found = outcome(() => within(kib, () => new j.Expression(texts[i % 2]).free()));
      ok([undefined, "U1001"].includes(found), `text ${i} within ${kib} KiB: ${found}`);
    }
  }],

  ["version", (j) => ok(/^\d+\.\d+\.\d+/.test(j.version()), "a semantic version")],

  ["evaluate with input and bindings", (j) => {
    const expr = new j.Expression("$sum(items[type = $kind].(unitPrice * quantity))");
    equal(expr.evaluate(order, { kind: "electronic" }), 37000);
    equal(expr.source, "$sum(items[type = $kind].(unitPrice * quantity))", "source");
    expr.free();
  }],

  ["undefined result and no input", (j) => {
    equal(new j.Expression("missing").evaluate(order), undefined);
    equal(new j.Expression("1 + 2").evaluate(), 3);
    equal(new j.Expression("$").evaluate(), undefined);
  }],

  ["objects keep their field order; numbers match JavaScript", (j) => {
    const result = new j.Expression('{"z": 1, "a": [2e21, 0.1 + 0.2, 1/3, $power(2, 64)]}').evaluate();
    equal(Object.keys(result), ["z", "a"], "keys");
    equal(result.a, [2e21, 0.1 + 0.2, 1 / 3, 2 ** 64], "numbers");
  }],

  ["results are the values JSON.parse builds", (j) => {
    const source = `[
      {"__proto__": 1, "é\u{1d11e}": "aé\u{1d11e}b", "f": $sum},
      {"__proto__": {"__proto__": [2]}, "é\u{1d11e}": ""},
      -0, [], {}, [[[]]], [1, $sum, "x"], true, false, null,
      $.items.{"code": code, "kéy": [type]}
    ]`;
    const expr = new j.Expression(source);
    const input = { items: [{ code: "1", type: "a" }, { code: "2", type: "\u{1d11e}" }] };
    const results = [expr.evaluate(input), expr.evaluateDocument(new j.Document(input))];
    for (const result of results) {
      equal(result, JSON.parse(expr.evaluateJson(JSON.stringify(input))), "as JSON.parse");
      const [first, second] = result;
      ok(Object.hasOwn(first, "__proto__") && Object.getPrototypeOf(first) === Object.prototype, "own __proto__");
      ok(Object.hasOwn(second.__proto__, "__proto__"), "own __proto__, key seen before");
      equal(Object.keys(first), ["__proto__", "é\u{1d11e}"], "keys");
      ok(Object.is(result[2], 0), "-0 is written 0");
    }
    // Parts of the input returned as they are, read or not.
    const nested = { a: [{ "é": "x\u{1d11e}" }, { b: [1, null, true] }], c: { d: {} } };
    equal(new j.Expression("$").evaluate(nested), nested, "input returned");
    equal(new j.Expression("[a[0], $]").evaluate(nested), [nested.a[0], nested], "read and unread");
  }],

  ["documents", (j) => {
    const doc = new j.Document(order);
    const rules = ["$sum(items.(unitPrice * quantity))", "customer.login", "items[type = $t].code"];
    equal(rules.map((r) => new j.Expression(r).evaluateDocument(doc, { t: "electronic" })), [57000, "alice.walker99", ["2", "3"]]);
    const transform = new j.Expression("$ ~> |items|{'n': 1}, ['tax']|");
    transform.evaluateDocument(doc);
    equal(new j.Expression("items[0]").evaluateDocument(doc), order.items[0], "unchanged");
    equal(new j.Expression("a").evaluateDocument(j.Document.fromJson('{"a": [1, {"b": null}]}')), [1, { b: null }]);
    throws(() => j.Document.fromJson("{oops"), (e) => ok(e instanceof TypeError, "TypeError"));
    throws(() => new j.Document(undefined), (e) => ok(e instanceof TypeError, "undefined"));
    doc.free();
  }],

  ["a document's memory and the module's", (j) => {
    const text = '{"items": [{"price": 2, "name": "pen"}, {"price": 3, "name": "book"}]}';
    const whole = j.Document.fromJson(text);
    const cut = j.Document.fromJson(text, { items: { price: true } });
    ok(whole.memorySize() > text.length, `whole ${whole.memorySize()}`);
    ok(cut.memorySize() < whole.memorySize(), `cut ${cut.memorySize()}`);
    equal(new j.Document(JSON.parse(text)).memorySize() > 0, true, "converted");
    const memory = j.nativeMemory();
    ok(memory.current >= whole.memorySize() && memory.current % 65536 === 0, `current ${memory.current}`);
    equal(memory.peak, memory.current, "a WebAssembly memory never shrinks");
    whole.free();
    cut.free();
  }],

  ["evaluateJson", (j) => {
    const expr = new j.Expression("items[0].{'code': code, 'total': unitPrice * quantity}");
    equal(expr.evaluateJson(JSON.stringify(order)), '{"code":"1","total":20000}');
    equal(expr.evaluateJson("{}"), undefined);
    throws(() => expr.evaluateJson("{not json"), (e) => ok(e instanceof TypeError, "TypeError"));
  }],

  ["fromJson and evaluateJson skip the fields not read", (j) => {
    const text = '{"a": {"b": 1, "c": 2}, "d": [{"e": 1, "f": 2}], "g": "x"}';
    const whole = (doc) => new j.Expression("$").evaluateDocument(doc);
    equal(whole(j.Document.fromJson(text, { a: { b: true }, d: { e: true } })), { a: { b: 1 }, d: [{ e: 1 }] });
    equal(whole(j.Document.fromJson(text, new j.Expression("$count(d)").reads().input)), { d: [{}] }, "count");
    for (const read of [true, null, undefined]) {
      equal(whole(j.Document.fromJson(text, read)), JSON.parse(text), `read ${read}`);
    }
    throws(() => j.Document.fromJson(text, { a: false }), (e) => ok(e instanceof TypeError, "bad read"));
    // Skipped fields are checked as JSON syntax only.
    throws(() => j.Document.fromJson('{"a": 1, "z": [}', { a: true }), (e) => ok(e instanceof TypeError, "syntax"));
    equal(whole(j.Document.fromJson('{"a": 1, "z": 1e400}', { a: true })), { a: 1 }, "skipped number");
    throws(() => j.Document.fromJson('{"a": 1, "z": 1e400}'), (e) => ok(e instanceof TypeError, "number"));

    // evaluateJson cuts its input by the expression's reads().
    equal(new j.Expression("a.b").evaluateJson('{"a": {"b": 1}, "z": 1e400}'), "1", "cut");
    throws(() => new j.Expression("$keys($)").evaluateJson('{"z": 1e400}'), (e) => ok(e instanceof TypeError, "whole"));
    const constant = new j.Expression("1 + 1");
    equal(constant.evaluateJson('{"z": 1e400}'), "2", "input not read");
    throws(() => constant.evaluateJson("[1,"), (e) => ok(e instanceof TypeError, "not read, still parsed"));
    // By its reads with the bindings: a call to one of their functions, or to one registered, reads its
    // arguments, and any other name is a value (0.41 #3).
    const input = '{"a": {"b": 1}, "z": 1e400}';
    const twice = (n) => n * 2;
    const calls = new j.Expression("$twice(a.b)");
    for (let i = 0; i < 2; i++) equal(calls.evaluateJson(input, { twice }), "2", "a function of the bindings");
    throws(() => calls.evaluateJson(input, { other: twice }), (e) => ok(e instanceof TypeError, "one it does not know"));
    calls.registerFunction("twice", twice);
    equal(calls.evaluateJson(input), "2", "a registered function");
    const put = new j.Expression('($by := {"id": function($n) { $n }, "in": $currency}; ($by.id)(a.b))');
    for (const bindings of [{ currency: "BRL" }, {}, undefined]) equal(put.evaluateJson(input, bindings), "1", "a value");
  }],

  ["evaluate reads the input like JSON.stringify, one level at a time", (j) => {
    const value = (source, input) => new j.Expression(source).evaluate(input);
    const input = {
      date: new Date(Date.UTC(2024, 0, 2)),
      boxed: [new Number(1), new String("s"), new Boolean(false)],
      gaps: [undefined, () => 1, Symbol("s"), NaN, -Infinity],
      skipped: { u: undefined, f() {}, s: Symbol("s"), kept: 1 },
      custom: { toJSON(key) { return { key }; } },
      text: "a\u00e9\u{1d11e}b",
      nested: { a: [{ b: "x" }, { b: "y" }] },
    };
    equal(value("date", input), "2024-01-02T00:00:00.000Z", "toJSON");
    equal(value("boxed", input), [1, "s", false], "boxed primitives");
    equal(value("gaps", input), [null, null, null, null, null], "gaps in arrays");
    equal(value("$keys(skipped)", input), "kept", "left out of objects");
    equal(value("custom", input), { key: "custom" }, "toJSON with its key");
    equal(value("$length(text) & text", input), "4" + input.text, "strings");
    equal(value("nested.a.b", input), ["x", "y"], "nested levels");
    equal(value("$", input), JSON.parse(JSON.stringify(input)), "the whole input");
    equal(value("$", new Date(0)), "1970-01-01T00:00:00.000Z", "a Date as the input");
    equal(value("$", () => 1), undefined, "a function as the input");
    // A cycle or a BigInt throws JSON.stringify's TypeError, only when its level is read.
    const tricky = { ok: { a: 1 }, deep: {}, big: { n: 10n } };
    tricky.deep.again = tricky.deep;
    equal(value("ok.a", tricky), 1, "levels not read");
    throws(() => value("deep.again", tricky), (e) => ok(e instanceof TypeError && /circular/.test(e.message), "cycle"));
    throws(() => value("big", tricky), (e) => ok(e instanceof TypeError && /BigInt/.test(e.message), "BigInt"));
    // A toJSON that throws: its own exception.
    const boom = new Error("boom");
    throws(() => value("x", { x: { toJSON() { throw boom; } } }), (e) => ok(e === boom, "the same exception"));
  }],

  ["a boxed primitive is told as JSON.stringify tells it (0.40 #62)", (j, env) => {
    const tagged = (v, tag) => Object.defineProperty(v, Symbol.toStringTag, { value: tag });
    const inherits = (proto) => Object.assign(Object.create(proto), { x: 1 });
    let calls = 0;
    class Money extends Number {
      toJSON() { calls++; return this; }
    }
    const values = {
      "a Number": () => new Number(42),
      "a Number that is not finite": () => new Number(NaN),
      "a String": () => new String("s"),
      "a Boolean": () => new Boolean(false),
      "a BigInt": () => Object(1n),
      "a Symbol": () => Object(Symbol("s")),
      // `instanceof` told none of another realm: they read as objects. A worker has no other realm.
      ...(env.realm && {
        "another realm's Number": () => env.realm("new Number(42)"),
        "another realm's String": () => env.realm("new String('s')"),
        "another realm's Boolean": () => env.realm("new Boolean(true)"),
        "another realm's BigInt": () => env.realm("Object(1n)"),
        "another realm's object": () => env.realm("({ x: [1] })"),
      }),
      // And took these for boxed primitives, whose methods throw.
      "an object that inherits from Number.prototype": () => inherits(Number.prototype),
      "an object that inherits from String.prototype": () => inherits(String.prototype),
      "an object that inherits from Boolean.prototype": () => inherits(Boolean.prototype),
      "an object that inherits from BigInt.prototype": () => inherits(BigInt.prototype),
      "an array that inherits from Number.prototype": () => Object.setPrototypeOf([1], Number.prototype),
      "a Proxy of a Number": () => new Proxy(new Number(42), {}),
      "a Proxy of a String": () => new Proxy(new String("ab"), {}),
      // The conversions JSON.stringify makes: of a Boolean, none.
      "a subclass's Number": () => new (class extends Number {})(7),
      "a Number with a valueOf": () => Object.assign(new Number(1), { valueOf: () => 2 }),
      "a Number whose valueOf gives a BigInt": () => Object.assign(new Number(1), { valueOf: () => 2n }),
      "a String with a toString": () => Object.assign(new String("a"), { toString: () => "b" }),
      "a Boolean with a valueOf": () => Object.assign(new Boolean(true), { valueOf: () => false }),
      "a Number with no prototype": () => Object.setPrototypeOf(new Number(42), null),
      // What the objects say of themselves.
      "a Number with a tag": () => tagged(new Number(42), "X"),
      "an object with a Number's tag": () => tagged({ x: 1 }, "Number"),
      "an array with a Number's tag": () => tagged([1, { x: 1 }], "Number"),
      "an object whose tag throws": () => ({ x: 1, get [Symbol.toStringTag]() { throw new Error("tag"); } }),
      "an object with no prototype": () => Object.assign(Object.create(null), { x: 1 }),
      "a Map": () => new Map([[1, 2]]),
      // `toJSON` is called once, and what it returns is told too.
      "a toJSON that gives a Number": () => ({ toJSON: () => new Number(5) }),
      "a toJSON that gives its own object": () => new Money(9),
      // A function is an object too, whose `toJSON` was not asked for (0.41 #13).
      "a function with a toJSON": () => Object.assign(() => 1, { toJSON: () => ({ from: "function" }) }),
      "a class with a toJSON": () => class { static toJSON() { return "a class"; } },
    };
    if (JSON.rawJSON) {
      for (const text of ["42", '"s"', "null"]) values[`the raw JSON ${text}`] = () => JSON.rawJSON(text);
    }
    const outcome = (f) => {
      try {
        return JSON.stringify(f()) ?? "undefined";
      } catch (e) {
        ok(e instanceof TypeError || e.name === "TypeError", `${e}`);
        return "a TypeError";
      }
    };
    const value = (source, input) => new j.Expression(source).evaluate(input);
    for (const [name, make] of Object.entries(values)) {
      const expected = outcome(() => JSON.parse(JSON.stringify({ a: make() })).a);
      for (const [where, read] of Object.entries({
        "a field": () => value("a", { a: make() }),
        "a field of a level": () => value("$", { a: make() }).a,
        "an item an index picks": () => value("$[1]", [0, make()]),
        "a field of a long array's objects": () => value('$.{"v": x}', Array.from({ length: 20 }, () => ({ x: make() })))[0].v,
        "the input": () => value("$", make()),
        "a level read whole": () => value("$", Array.from({ length: 20 }, () => make()))[0],
        "a variable": () => new j.Expression("$v").evaluate(null, { v: make() }),
      })) {
        // A function in the bindings is one that the expression may call.
        if (where === "a variable" && typeof make() === "function") continue;
        equal(outcome(read), expected, `${name}, ${where}`);
      }
    }
    calls = 0;
    equal(value("a", { a: new Money(9) }), 9);
    equal(calls, 1, "calls to toJSON");
  }],

  ["evaluate reads the items an index picks, alone", (j) => {
    const value = (source, input) => new j.Expression(source).evaluate(input);
    // The indexes of the items read, through a proxy over 100 items.
    let read = [];
    const items = Array.from({ length: 100 }, (_, i) => ({ code: i, tags: [i] }));
    const input = {
      items: new Proxy(items, {
        get(target, key, receiver) {
          if (typeof key === "string" && /^\d+$/.test(key)) read.push(Number(key));
          return Reflect.get(target, key, receiver);
        },
      }),
    };
    const reads = (source) => {
      read = [];
      return [value(source, input), read];
    };
    equal(reads("items[0].code"), [0, [0]], "an index");
    equal(reads("items[-1].tags[0]"), [99, [99]], "a negative index");
    equal(reads("items[100]"), [undefined, []], "out of range");
    equal(reads("($i := 2; items[$i].code)"), [2, [2]], "an index in a variable");
    equal(reads("items[[1, 3]].code"), [[1, 3], [1, 3]], "two indexes");
    const [both, after] = reads("[items[3].code, $sum(items.code)]");
    equal([both, after.length], [[3, 4950], 101], "then the whole array");
    // An item that fails, or holds a cycle, fails when it is read, not the items around it.
    const boom = new Error("boom");
    const failing = Array.from({ length: 20 }, (_, i) => i);
    Object.defineProperty(failing, 5, { get() { throw boom; } });
    equal(value("items[4]", { items: failing }), 4, "a failing item not read");
    throws(() => value("items[5]", { items: failing }), (e) => ok(e === boom, "the item's exception"));
    const cyclic = { items: Array.from({ length: 20 }, () => ({})) };
    cyclic.items[1] = { up: cyclic };
    equal(value("items[0]", cyclic), {}, "a cycle not read");
    throws(() => value("items[1].up", cyclic), (e) => ok(e instanceof TypeError && /circular/.test(e.message), "cycle"));
  }],

  ["evaluate reads the field a path step looks up, alone", (j) => {
    const value = (source, input) => new j.Expression(source).evaluate(input);
    // The keys read, through a proxy over an object of 30 fields.
    let read = [];
    const fields = Object.fromEntries(Array.from({ length: 30 }, (_, i) => [`f${i}`, { n: i }]));
    const wide = new Proxy(fields, {
      get(target, key, receiver) {
        if (typeof key === "string" && key.startsWith("f")) read.push(key);
        return Reflect.get(target, key, receiver);
      },
    });
    equal(value("f3.n", wide), 3, "a field of a wide object");
    equal(read, ["f3"], "only that field read");
    read = [];
    equal(value("f3.n + f4.n", wide), 7, "two fields");
    equal(read, ["f3", "f4"], "each read alone");
    read = [];
    equal(value("$count($keys($))", wide), 30, "then the whole object");
    // Only own enumerable fields, as JSON.stringify reads them.
    const hidden = Object.create({ inherited: 1 });
    Object.defineProperty(hidden, "hidden", { value: 1, enumerable: false });
    equal(value("[inherited, hidden, __proto__, toString]", hidden), [], "fields JSON.stringify skips");
    equal(value("[u, f, s, n]", { u: undefined, f() {}, s: Symbol("s"), n: NaN }), [null], "values it leaves out");
    // A field that fails, or holds a cycle, fails when it is read, not the fields around it.
    const boom = new Error("boom");
    const failing = { ok: 1, get bad() { throw boom; } };
    equal(value("ok", failing), 1, "a failing field not read");
    throws(() => value("bad", failing), (e) => ok(e === boom, "the field's exception"));
    throws(() => value("$keys($)", failing), (e) => ok(e === boom, "the whole object"));
    // Twenty items picked, too many to read alone, read the level, which fails (0.38 #14: the
    // module trapped).
    const items = Array.from({ length: 100 }, (_, i) => i);
    Object.defineProperty(items, 50, { get() { throw boom; } });
    throws(() => value("$[[0..19]]", items), (e) => ok(e === boom, "items picked"));
    const cyclic = { a: { b: 1 } };
    cyclic.a.up = cyclic;
    equal(value("a.b", cyclic), 1, "a cycle not read");
    throws(() => value("a.up.a", cyclic), (e) => ok(e instanceof TypeError && /circular/.test(e.message), "cycle"));
  }],

  ["evaluate reads the fields an expression reads of a long array's objects", (j) => {
    const value = (source, input, bindings) => new j.Expression(source).evaluate(input, bindings);
    const json = (source, input, bindings) => {
      const text = new j.Expression(source).evaluateJson(JSON.stringify(input), bindings);
      return text === undefined ? undefined : JSON.parse(text);
    };
    // The result, or the code of the error.
    const outcome = (f) => {
      try {
        return { result: f() };
      } catch (e) {
        return { code: e.code };
      }
    };
    const items = Array.from({ length: 40 }, (_, i) => ({
      a: i,
      b: `é${i}𝄞`,
      c: { d: i % 3, e: [i, { f: i * 2 }] },
      u: undefined,
      g() {},
      n: i % 7 ? new Number(i) : NaN,
      t: i % 5 ? true : null,
    }));
    items[3] = 3;
    items[4] = null;
    items[5] = [{ a: 50 }, { a: 51 }];
    items[6] = { b: "no a" };
    items[7] = new Date(0);
    items[8] = { toJSON: () => ({ a: 80, b: "from toJSON" }) };
    items[9] = { a: { toJSON: () => 90 }, b: new String("boxed") };
    const input = { items, other: { many: Array.from({ length: 20 }, (_, i) => ({ a: -i })) } };
    for (const source of [
      "items.a", "items.b", "items.c.d", "items.c.e", "items.c.e.f", "items.c.e[1].f",
      "items[a > 30].b", "items[$type(a) = 'number' and a > 30].b", "$count(items)", "$count(items.u)", "items.g", "items.n", "items.t",
      "items[2]", "items[5]", "items[9]", "items.$keys($)", "$string(items[0])",
      "items^(>a).b", "items.{'a': a, 'q': q}", "items.c.{'d': d}", "$map(items, function($i) { $i.a })",
      "items[$type($) = 'object'].c", "other.many.a", "$sum(other.many.a) + $sum(items.a)",
      "items.$sum(c.e[0])", "items[0].(a + c.d)", "$merge(items[[0..2]])", "items.$f(a)",
    ]) {
      const bindings = { f: (a) => a };
      equal(outcome(() => value(source, input, bindings)), outcome(() => json(source, input, bindings)), source);
    }
    // Of each object, only the fields read; a field read that the plan does not list, alone.
    const read = new Set();
    const watched = Array.from({ length: 30 }, (_, i) => new Proxy({ a: i, b: i, c: i }, {
      get(target, key, receiver) {
        if (typeof key === "string" && key.length === 1) read.add(key);
        return Reflect.get(target, key, receiver);
      },
    }));
    equal(value("$sum(items.a)", { items: watched }), 435, "a sum");
    equal([...read], ["a"], "only the field read");
    read.clear();
    // The analysis takes `$exists` for the built-in, which reads none of the item's fields:
    // the host function gets each item whole.
    const exists = (o) => o.b;
    equal(value("$sum(items.$exists($))", { items: watched }, { exists }), 435, "a function the analysis misses");
    equal([...read].sort(), ["a", "b", "c"], "the items read whole");
    // A cycle through a field fails when that field is read, not the fields around it.
    const cyclic = Array.from({ length: 20 }, (_, i) => ({ a: i, c: {} }));
    cyclic[3].c = cyclic;
    equal(value("$sum(items.a)", { items: cyclic }), 190, "a cycle not read");
    throws(() => value("items.c", { items: cyclic }), (e) => ok(e instanceof TypeError && /circular/.test(e.message), "cycle"));
  }],

  ["syntax errors are JlensErrors with UTF-16 offsets", (j) => {
    throws(() => new j.Expression("'𝄞é' & items[0;]"), (e) => {
      ok(e instanceof Error, "an Error");
      equal(e.name, "JlensError", "name");
      equal(e.code, "S0202", "code");
      // '𝄞é' is 4 UTF-16 code units long (6 with the quotes): `;` is at 15.
      equal([e.start, e.end, e.position], [15, 16, 16], "start, end, position");
      equal(e.token, ";", "token");
      ok(e.message.startsWith('Expected "]"'), "message without the code");
    });
  }],

  ["evaluation errors", (j) => {
    throws(() => new j.Expression("customer.name + 1").evaluate(order), (e) => {
      equal([e.name, e.code], ["JlensError", "T2001"]);
      equal(e.value, "Acme Stores", "value");
    });
  }],

  ["guardrails", (j) => {
    const loop = new j.Expression("($f := function($n){ $f($n + 1) }; $f(0))");
    throws(() => loop.evaluate(undefined, null, { timeout: 20 }), (e) => equal(e.code, "D1012"));
    // A catastrophic backtrack stops inside the match (ADR 0009); unbounded, it runs for minutes.
    const backtrack = new j.Expression("$contains($, /^(a+)+$/)");
    const started = Date.now();
    throws(() => backtrack.evaluate("a".repeat(30) + "!", null, { timeout: 50 }), (e) => equal(e.code, "D1012"));
    ok(Date.now() - started < 2000, "the match stops near the timeout");
    const deep = new j.Expression("($f := function($n){ $n = 0 ? 0 : 1 + $f($n - 1) }; $f(100))");
    throws(() => deep.evaluate(undefined, null, { maxDepth: 100 }), (e) => equal(e.code, "D1011"));
    equal(deep.evaluate(), 100);
  }],

  ["the step limit takes the steps Rust counts", async (j, env) => {
    // The table of exact counts of jlens-core (ADR 0018): each expression succeeds with its
    // count, fails with U1006 with one step less, and an audit reports that many.
    const table = JSON.parse(await env.load("../../jlens-core/tests/steps.json"));
    const check = (expr, steps, bindings = null) => {
      const what = expr.source;
      expr.evaluate(table.input, bindings, { maxSteps: steps });
      throws(() => expr.evaluate(table.input, bindings, { maxSteps: steps - 1 }), (e) => {
        equal([e.code, e.value], ["U1006", steps - 1], what);
      });
      equal(expr.evaluateWithAudit(table.input, bindings).audit.header.steps, steps, `${what}: audited`);
    };
    let checked = 0;
    for (const group of table.groups) {
      for (const [source, steps] of group.counts) {
        const expr = new j.Expression(source);
        check(expr, steps);
        expr.free();
        checked++;
      }
    }
    ok(checked > 20, "the whole table");
    // A host function's calls back spend the budget too: the call, its name and its
    // arguments, then each call back, a step and the body's 3 nodes.
    const twice = (f, x) => f(f(x));
    check(new j.Expression("$twice(function($x){ $x + 1 }, 1)"), 12, { twice });
    // The other entry points take the option too.
    const loop = new j.Expression("$sum([1..1000].($ * 2))");
    throws(() => loop.evaluateJson("null", null, { maxSteps: 100 }), (e) => equal(e.code, "U1006"));
    const doc = new j.Document({});
    throws(() => loop.evaluateDocument(doc, null, { maxSteps: 100 }), (e) => equal(e.code, "U1006"));
    doc.free();
    equal(loop.evaluateWithAudit(null, null, { maxSteps: 100 }).error.code, "U1006", "audited");
    throws(() => loop.evaluate(null, null, { maxSteps: -1 }), (e) => ok(e instanceof TypeError, "negative"));
  }],

  ["size limits", (j) => {
    const long = new j.Expression("$pad('', 100, 'x')");
    throws(() => long.evaluate(null, null, { maxStringLength: 50 }), (e) => equal(e.code, "U1001"));
    equal(long.evaluate(null, null, { maxStringLength: 100 }).length, 100);
    const wide = new j.Expression("[1..100]");
    throws(() => wide.evaluate(null, null, { maxArrayLength: 50 }), (e) => equal(e.code, "U1001"));
    // The same object twice: each copy counts toward the result's size.
    const shared = new j.Expression("($x := {'s': $pad('', 40, 'x')}; {'l': $x, 'r': $x})");
    throws(() => shared.evaluate(null, null, { maxResultSize: 80 }), (e) => equal(e.code, "U1001"));
    throws(() => shared.evaluateJson(null, null, { maxResultSize: 80 }), (e) => equal(e.code, "U1001"));
    equal(shared.evaluate(null, null, { maxResultSize: 200 }).r.s.length, 40);
    equal(shared.evaluateWithAudit(null, null, { maxResultSize: 80 }).error.code, "U1001", "audited");
    const backtracks = new j.Expression("$contains($pad('', 2000, 'ab'), /^(a|b)*$/)");
    throws(() => backtracks.evaluate(null, null, { maxBacktrackStack: 1000 }), (e) => equal(e.code, "U1001"));
    equal(backtracks.evaluate(null, null, { maxBacktrackStack: 100000 }), true);
  }],

  ["clock and seed", (j) => {
    const clock = new j.Expression("$now()");
    const now = Date.UTC(2024, 0, 2, 3, 4, 5);
    const iso = "2024-01-02T03:04:05.000Z";
    equal(clock.evaluate(null, null, { now }), iso, "milliseconds");
    equal(clock.evaluate(null, null, { now: new Date(now) }), iso, "Date");
    equal(clock.evaluate(null, null, { now: iso }), iso, "ISO string");
    const random = new j.Expression("[1..5].$random()");
    equal(random.evaluate(null, null, { seed: 7 }), random.evaluate(null, null, { seed: 7 }), "same seed");
    ok(
      JSON.stringify(random.evaluate(null, null, { seed: 7 })) !==
        JSON.stringify(random.evaluate(null, null, { seed: 8 })),
      "different seeds",
    );
  }],

  ["deep recursion and nesting fail cleanly", (j) => {
    // The default depth limit stops the recursion before the engine's stack overflows (an
    // overflow would leave the module unusable).
    const deep = new j.Expression("($f := function($n){ $n = 0 ? 0 : 1 + $f($n - 1) }; $f(1000000))");
    throws(() => deep.evaluate(), (e) => equal(e.code, "D1011"));
    equal(deep.evaluateWithAudit(undefined, null, { level: "full" }).error.code, "D1011", "audited");
    // After a few runs V8 recompiles the hot functions with larger frames (TurboFan). The default
    // depth must hold then too, for the shape with the largest frames (the guide's table); 800
    // overflows by the third run.
    const orderBy = new j.Expression("($f := function($n){ [$n, $n]^($f($n - 1)) }; $f(0))");
    for (let i = 0; i < 20; i++) {
      equal(orderBy.evaluateWithAudit(undefined, null, { level: "full" }).error.code, "D1011", `run ${i}`);
    }
    // A tail call leaves only the native function's calls back on the stack.
    const callback = new j.Expression("($f := function($n){ $map([$n], function($v){ $f($v) }) }; $f(0))");
    throws(() => callback.evaluate(), (e) => equal(e.code, "D1011"));
    const nested = "(".repeat(1001) + "1" + ")".repeat(1001);
    throws(() => new j.Expression(nested), (e) => equal(e.code, "U1001"));
    const ok999 = "(".repeat(999) + "1" + ")".repeat(999);
    // Each level of nesting is a level of evaluation too, beyond the default depth of 500.
    const levels999 = outcome(() => new j.Expression(ok999).evaluate(undefined, null, { maxDepth: 1000 }));
    // A worker's stack may have no room to parse them, or to evaluate them.
    ok(levels999 === 1 || (["U1001", "D1011"].includes(levels999) && !pageStack()), `999 levels: ${levels999}`);
    equal(j.parseRecover(nested).diagnostics[0].code, "U1001", "recovering parse");
    // Values nested more than 1,000 levels deep, in the input or built by a tail-recursive
    // function, fail with U1001 where they are converted, compared or serialized.
    let input = 1;
    for (let i = 0; i < 100000; i++) input = [input];
    for (const source of ["$", "$string($)", "$count(**)", "[$, $] ~> $distinct"]) {
      throws(() => new j.Expression(source).evaluate(input), (e) => equal(e.code, "U1001", source));
    }
    equal(new j.Expression("$count($)").evaluate(input), 1, "a level of the input");
    equal(new j.Expression("$ = $").evaluate(input), true, "the same input");
    const build = "$build := function($n, $acc) { $n = 0 ? $acc : $build($n - 1, {'a': $acc}) }";
    throws(() => new j.Expression(`(${build}; $build(100000, 1))`).evaluate(), (e) => equal(e.code, "U1001"));
    equal(new j.Expression(`(${build}; $count([$build(100000, 1)]))`).evaluate(), 1, "dropped");
    equal(new j.Expression(`(${build}; $build(1000, 1) = $build(1000, 1))`).evaluate(), true, "1,000 levels");
    // A result nearly that deep is audited, its captures as deep, and dropped without recursion,
    // at every level (0.39 #20).
    const deepResult = new j.Expression(`(${build}; $build(990, 1))`);
    for (const level of ["off", "decisions", "full"]) {
      for (const maxDepth of [4, 1000]) {
        const audited = deepResult.evaluateWithAudit(undefined, null, { level, limits: { maxDepth } });
        for (const [name, result] of [["result", audited.result], ["header", audited.audit.header.result]]) {
          let depth = 0;
          for (let v = result; typeof v === "object"; v = v.a) depth++;
          equal(depth, 990, `audited ${name}, ${level}, maxDepth ${maxDepth}`);
        }
      }
    }
    // So is such a value as `evaluateJson`'s result, an error's value, the audit's input on an
    // early return, and a callback's argument and result (0.39 #40).
    equal(deepResult.evaluateJson().length, 990 * 6 + 1, "evaluateJson");
    throws(() => new j.Expression(`(${build}; $build(990, 1) - 1)`).evaluate(), (e) => {
      let depth = 0;
      for (let v = e.value; typeof v === "object"; v = v.a) depth++;
      equal([e.code, depth], ["T2001", 990], "an error's value");
    });
    const deepInput = deepResult.evaluate();
    throws(() => new j.Expression("$").evaluateWithAudit(deepInput, null, { level: "nowhere" }),
      (e) => ok(e instanceof TypeError, "an audit's early return"));
    const call = (f, v) => [f(v)];
    equal(new j.Expression("$count($call(function($v) { $v }, $x))").evaluate(null, { x: deepInput, call }), 1,
      "a callback");
    // Refused where another value is expected, and written in a message: each was dropped, copied
    // or written by recursion (0.40 #57). A schema keeps values of 64 levels at most.
    const refused = (call, name) => throws(call, (e) => ok(e instanceof TypeError, `${name}: ${e}`));
    for (const option of ["level", "limits"]) {
      refused(() => new j.Expression("$").evaluateWithAudit(1, null, { [option]: deepInput }), option);
      refused(() => new j.Expression("$").evaluateWithAudit(1, null, { limits: { maxItems: deepInput } }), option);
    }
    ok(new j.LanguageService({ schema: { default: deepInput }, variables: { x: { default: deepInput } } }), "kept out");
    for (const option of ["functions", "resultType", "contextPath", "other"]) {
      refused(() => new j.LanguageService({ schema: { default: deepInput }, [option]: deepInput }), option);
    }
    for (const sources of [deepInput, { uri: deepInput }, { documents: { a: deepInput }, other: deepInput }]) {
      refused(() => j.schemaReport({}, sources), "sources");
    }
    equal(j.schemaReport({}, { documents: { a: { default: deepInput } } }), {}, "a deep document");
    for (const keyword of ["const", "x-acme"]) {
      refused(() => j.schemaReport({ [keyword]: deepInput }), keyword);
      refused(() => j.inferSchema([1], { a: { [keyword === "const" ? "title" : keyword]: deepInput } }), keyword);
    }
    refused(() => j.usesChanges({}, { input: { a: { enum: [deepInput] } } }), "uses");
    equal(j.valueLiteral(deepInput).length, 990 * 6 + 1, "a deep literal");
    throws(() => new j.Expression(`(${build}; -$build(990, 1))`).evaluate(), (e) => {
      equal(e.code, "D1002");
      ok(e.message.length > 990 * 6, "a deep message");
    });
    // Closures and partial applications chained by a tail-recursive function are dropped
    // without recursion, and an audit tree nests at most 250 levels (0.38 #14): 10,000 closures
    // overflowed the stack.
    const closures = "$f := function($n, $g) { $n = 0 ? $g : $f($n - 1, function() { $g() }) }";
    equal(new j.Expression(`(${closures}; $count([$f(100000, function() { 1 })]))`).evaluate(), 1, "closures");
    const partials = "$p := function($n, $acc) { $n = 0 ? $acc : $p($n - 1, $pad(?, $acc)) }";
    equal(new j.Expression(`(${partials}; $count([$p(100000, 'a')]))`).evaluate(), 1, "partials");
    const recursion = new j.Expression("($f := function($n) { $n ? $f($n - 1) + 1 : 0 }; $f(150))");
    const audited = recursion.evaluateWithAudit(undefined, null, { level: "full" });
    equal([audited.result, audited.audit.truncated], [150, true], "a deep audit");
    let levels = 0;
    for (let level = [audited.audit.root]; level.length; level = level.flatMap((n) => n.children ?? [])) levels++;
    equal(levels, 250, "the audit's levels");
    // JSON text is read up to 1,000 levels deep, past serde_json's 128, and fails beyond them,
    // on WebAssembly's fixed stack too (0.36 #23); a level of more than 16 values comes as text.
    const text = (n) => "[".repeat(n) + "1" + "]".repeat(n);
    equal(new j.Expression("$count($)").evaluateJson(text(1000)), "1", "1,000 levels of text");
    for (const deeper of [text(1001), "[".repeat(100000)]) {
      throws(() => new j.Expression("$").evaluateJson(deeper), (e) => ok(e instanceof TypeError, "deeper text"));
    }
    const wide = JSON.parse(`[${Array(17).fill(text(999)).join(",")}]`);
    equal(new j.Expression("$count($[0])").evaluate(wide), 1, "a level read as text");
    equal(new j.Expression("1 + 1").evaluate(), 2, "still usable");
  }],

  ["host functions in the bindings", (j) => {
    const bindings = {
      add: (a, b) => a + b,
      args: function (a) { return [...arguments].map((x) => (x === undefined ? null : x)); },
      types: function () { return [...arguments].map((x) => typeof x); },
      two: (v, i) => [v, i],
      pair: () => [{ a: 1 }, { a: 2 }],
      nothing: () => undefined,
      self: function () { return this === undefined; },
      rate: 0.5,
    };
    const ev = (src, input) => new j.Expression(src).evaluate(input, bindings);
    equal(ev("$add(1, 2)"), 3);
    equal(ev("$add(price, $rate)", { price: 2 }), 2.5, "with a variable");
    equal(ev("$args(1, 'a', missing, {'k': [1]})", {}), [1, "a", null, { k: [1] }], "arguments as JSON");
    equal(ev("$types($add, function($x) { $x }, 1)"), ["function", "function", "number"], "function arguments");
    equal(ev("$pair().a"), [1, 2], "results are values");
    equal(ev("$nothing()"), undefined, "undefined result");
    equal(ev("$self()"), true, "this");
    // `length` is the arity that higher-order functions use.
    equal(ev("$map([5, 6], $args)"), [[5], [6]], "map, one parameter");
    equal(ev("$map([5, 6], $two)"), [[5, 0], [6, 1]], "map, two parameters");
    equal(ev("$add(?, 1)(41)"), 42, "partial application");
    equal(ev("$type($add)"), "function", "type");
    equal(ev("$sum([1])", {}), 1, "built-ins still work");
    equal(new j.Expression("$sum([1])").evaluate(null, { sum: () => "mine" }), "mine", "shadowing");
    equal(new j.Expression("$f()").evaluateJson("{}", { f: () => ({ a: 1 }) }), '{"a":1}', "evaluateJson");
    equal(new j.Expression("$f(a)").evaluateDocument(new j.Document({ a: 2 }), { f: (x) => x * 2 }), 4, "documents");
  }],

  ["registerFunction", (j) => {
    const expr = new j.Expression("$tax(100) + price.$tax()");
    expr.registerFunction("tax", (amount, rate) => amount * (rate ?? 0.25), "<n-n?:n>");
    equal(expr.evaluate({ price: 8 }), 27, "with a signature");
    throws(() => new j.Expression("$tax('x')").evaluate(), (e) => equal(e.code, "T1006"));
    const typed = new j.Expression("$tax('x')");
    typed.registerFunction("$tax", (a) => a, "<n:n>");
    throws(() => typed.evaluate(), (e) => {
      equal([e.name, e.code, e.position, e.token], ["JlensError", "T0410", 5, "tax"]);
    });
    // The bindings take precedence; registering again replaces the function.
    equal(expr.evaluate({ price: 8 }, { tax: () => 1 }), 2, "bindings first");
    expr.registerFunction("tax", () => 3);
    equal(expr.evaluate({ price: 8 }), 6, "replaced");
    // A name loses one `$` at most: `$$f` is `$f`, not `f` (0.40 #10).
    const dollars = new j.Expression("$$f(1)");
    dollars.registerFunction("$$f", (a) => a + 1);
    equal(dollars.evaluate(), 2, "$$f");
    throws(() => expr.registerFunction("f", () => 1, "<n<s>:n>"), (e) => {
      equal(e.name, "JlensError");
      ok(e.code.startsWith("S04"), e.code);
    });
  }],

  ["exceptions of host functions are rethrown", (j) => {
    class RateError extends Error {}
    const failing = new RateError("The rate service is down");
    failing.code = "ACME01";
    const expr = new j.Expression("1 + $rate()");
    throws(() => expr.evaluate(null, { rate: () => { throw failing; } }), (e) => {
      ok(e === failing, "the same exception");
      equal([e.position, e.token], [10, "rate"], "position and token");
    });
    throws(() => expr.evaluate(null, { rate: () => { throw "plain"; } }), (e) => equal(e, "plain"));
    // An exception wrapped by $eval is the error of $eval.
    throws(() => new j.Expression("$eval('$rate()')").evaluate(null, { rate: () => { throw failing; } }), (e) => {
      equal([e.name, e.code], ["JlensError", "D3121"]);
    });
    const audited = expr.evaluateWithAudit(null, { rate: () => { throw failing; } });
    equal([audited.error.code, audited.error.message], ["ACME01", "The rate service is down"], "audit");
    const typeError = expr.evaluateWithAudit(null, { rate: () => null.x });
    equal(typeError.error.code, "TypeError", "the name as the code");
    // A result that cannot be converted fails like an exception.
    const cyclic = {};
    cyclic.self = cyclic;
    throws(() => expr.evaluate(null, { rate: () => cyclic }), (e) => ok(e instanceof TypeError, "TypeError"));
    // Expressions evaluated by a host function have their own functions and exceptions.
    const inner = new j.Expression("$g()");
    const nested = { f: () => inner.evaluate(null, { g: () => 20 }) + 1 };
    equal(new j.Expression("$f() * 2").evaluate(null, nested), 42, "nested evaluations");
    throws(() => new j.Expression("$f()").evaluate(null, { f: () => inner.evaluate(null, { g: () => { throw failing; } }) }), (e) => {
      ok(e === failing, "rethrown through both evaluations");
    });
    equal(new j.Expression("$add(1, 2)").evaluate(null, { add: (a, b) => a + b }), 3, "still usable");
  }],

  ["an exception while an error is built leaves the package usable (0.39 #23)", (j) => {
    // Building the error of a JSONata function given to a host function calls JavaScript's
    // Error, which can throw: a RangeError near the stack's limit, here a replaced constructor.
    // The registry of host functions stayed borrowed then, and every later evaluation with a
    // host function trapped. (Probing the stack's limit itself also stops Rust code at points
    // that cannot recover, such as the allocator's.)
    const expr = new j.Expression("$h(function() { $error('x') })");
    let built = 0;
    const h = (f) => {
      const Original = globalThis.Error;
      globalThis.Error = function () { built++; throw new Original("no error now"); };
      try { f(); } catch {} finally { globalThis.Error = Original; }
      return 1;
    };
    equal(expr.evaluate(null, { h }), 1, "the failure caught");
    // Proof that the error is built through the global Error, as the case assumes.
    ok(built > 0, "the replaced Error called");
    equal(expr.evaluate(null, { h }), 1, "evaluated again");
    equal(new j.Expression("$f(function($x) { $x * 2 })").evaluate(null, { f: (g) => g(21) }), 42, "a callback after");
  }],

  ["evaluations nested past the engine's stack fail with D1011 and hold nothing (0.40 #53)", (j) => {
    // Overflowing it threw a RangeError through Rust: the functions passed stayed callable over
    // freed memory, the expression stayed borrowed, and the module could trap from then on.
    const add = new j.Expression("$f(function($x) { $x + 1 })");
    const bad = new j.Expression("$f(function($x) { $x + 'bad' })");
    const usable = (what) => {
      equal(add.evaluate(null, { f: (g) => g(1) }), 2, `${what}: evaluates again`);
      equal(new j.Expression("1 + 1").evaluate(), 2, `${what}: another expression`);
    };
    const code = (fn, what, ...others) => {
      let thrown;
      throws(fn, (e) => (thrown = e));
      ok(thrown.name === "JlensError" && ["D1011", ...others].includes(thrown.code), `${what}: ${thrown.name} ${thrown.code}: ${thrown.message}`);
    };
    // Made once: with too little stack left for it, `new Document` fails with a TypeError.
    const empty = new j.Document({});
    // The JavaScript frames between the evaluations: none to speak of, and a few kilobytes.
    const deeper = (n, f) => (n === 0 ? f() : deeper(n - 1, f));
    for (const frames of [0, 20]) {
      for (const expr of [add, bad]) {
        for (const evaluate of [
          (f) => expr.evaluate(null, { f }),
          (f) => expr.evaluateJson("{}", { f }),
          (f) => expr.evaluateDocument(empty, { f }),
        ]) {
          const passed = [];
          const f = (g) => {
            passed.push(g);
            return deeper(frames, () => evaluate(f));
          };
          code(() => evaluate(f), "an expression that evaluates itself");
          ok(passed.length > (pageStack() ? 50 : 10), `nested ${passed.length} times`);
          for (const g of passed) {
            throws(() => g(10), (e) => equal([e.name, e.code, e.token], ["JlensError", "U1005", "f"]));
          }
          usable("after it");
        }
      }
    }
    // A host function that runs out of the stack by itself throws the engine's own error.
    const forever = () => forever() + 1;
    let kept;
    throws(() => add.evaluate(null, { f: (g) => ((kept = g), forever()) }), (e) => ok(/stack|recursion/i.test(e.message), e.message));
    throws(() => kept(1), (e) => equal(e.code, "U1005"));
    usable("after the engine's error");
    // Rules that call each other, each compiled when it is called.
    const rule = (name) => new j.Expression(`$rule('${name}x') + 1`).evaluate(null, { rule });
    // In a worker of Safari's the first to find the stack too short is the parser, or the evaluation: a few
    // KiB more or less, or other frames, change which. From 1,500 KiB on it is always the evaluation.
    code(() => rule("a"), "rules that call rules", ...(engine === "JavaScriptCore" && !pageStack() ? ["U1001"] : []));
    // An expression alone, with a host function that calls what it is given: at the default
    // depth, once V8 optimized the module, its error was that of a busy evaluation.
    const apply = (f, ...args) => f(...args);
    const calls = new j.Expression("($f := function($n) { $apply($f, $n + 1) }; $f(0))");
    // Recursions past the default depth, whose limit is then the engine's stack.
    const sums = new j.Expression("($f := function($n) { 1 + $f($n + 1) }; $f(0))");
    const sorts = new j.Expression("($f := function($n) { [$n, $n]^($f($n + 1)) }; $f(0))");
    for (let i = 0; i < 30; i++) {
      for (const maxDepth of [undefined, 5000]) {
        code(() => calls.evaluate(null, { apply }, { maxDepth }), `callbacks, ${maxDepth}, run ${i}`);
      }
      for (const expr of [sums, sorts]) {
        code(() => expr.evaluate(null, null, { maxDepth: 5000 }), `depth, run ${i}`);
        const { error } = expr.evaluateWithAudit(null, null, { maxDepth: 5000, level: "full" });
        equal(error.code, "D1011", `depth, audited, run ${i}`);
      }
    }
    // One evaluation nested in others has the stack they left.
    const nested = (n) => (n === 0 ? sums.evaluate(null, null, { maxDepth: 480 }) : add.evaluate(null, { f: () => nested(n - 1) }));
    for (const n of [1, 7, 8, 40, 100]) code(() => nested(n), `nested in ${n}`);
    usable("after the recursions");
    // What fails holds no expression: `free` throws for one still borrowed.
    for (const expr of [add, bad, calls, sums, sorts]) expr.free();
  }],

  ["a call that is made again by what it reads stops short of the engine's stack, and holds nothing (0.41.1)", async (j) => {
    // A getter or a `toJSON` of what an application gives is code of its own. The evaluations alone looked at the
    // stack before they read any: the other calls, and an audit of its input, went on to the end of the engine's,
    // now and then where the module's table of references was borrowed, and no evaluation worked from there on.
    const { __wbindgen_externrefs: table } = await (j.init ?? j.default)();
    const used = () => {
      let slots = 0;
      for (let i = 0; i < table.length; i++) if (table.get(i) !== null) slots++;
      return slots;
    };
    const expr = new j.Expression("price * qty");
    const document = new j.Document({});
    const service = new j.LanguageService();
    // One alone, as each keeps what it reads of its input in that table until it is freed.
    const sum = new j.Expression("a + 1");
    let again;
    const json = { toJSON: () => again() };
    const having = (key) => ({ get [key]() { return again(); } });
    const measured = Object.defineProperty(() => 1, "length", { get: () => again() });
    const calls = {
      reads: [() => expr.reads(having("a")), () => expr.reads({ a: json }), () => expr.reads({ f: measured })],
      evaluate: [() => expr.evaluate(json), () => expr.evaluate(having("price")), () => expr.evaluate({}, having("a")), () => expr.evaluate({}, null, having("timeout"))],
      evaluateJson: [() => expr.evaluateJson("{}", having("a")), () => expr.evaluateJson("{}", null, having("timeout"))],
      evaluateDocument: [() => expr.evaluateDocument(document, { f: measured })],
      evaluateWithAudit: [() => expr.evaluateWithAudit(json), () => expr.evaluateWithAudit({}, having("a")), () => expr.evaluateWithAudit({}, null, having("level"))],
      Document: [() => new j.Document(json), () => new j.Document(having("a"))],
      fromJson: [() => j.Document.fromJson("{}", json)],
      LanguageService: [() => new j.LanguageService(having("schema"))],
      uses: [() => service.uses(having("input"))],
      rename: [() => service.rename("a", having("a"))],
      inferSchema: [() => j.inferSchema([json]), () => j.inferSchema([], having("a"))],
      missingOverridePaths: [() => j.missingOverridePaths([json], {}), () => j.missingOverridePaths([], having("a"))],
      schemaReport: [() => j.schemaReport(having("type")), () => j.schemaReport({}, having("documents"))],
      usesChanges: [() => j.usesChanges(having("a"), {}), () => j.usesChanges({}, having("a"))],
      unionReads: [() => j.unionReads([json])],
      unionRead: [() => j.unionRead([json])],
      valueLiteral: [() => j.valueLiteral(json)],
    };
    // The others read no object, nor the function that they register: a new one goes here, or above.
    const others = `version functions nativeMemory parseRecover registerFunction source ast builtins toJSON memorySize
      complete diagnostics hover resultType signatureHelp fields`.split(/\s+/);
    const names = [j.Expression, j.Document, j.LanguageService].flatMap((of) => Object.getOwnPropertyNames(of.prototype));
    names.push(...Object.keys(j).filter((name) => typeof j[name] === "function"));
    equal(names.filter((name) => !/^(_.*|constructor|free|default|init.*|Expression)$/.test(name) && !others.includes(name) && !(name in calls)), [], "not tried");
    equal(sum.evaluate({ a: 1 }), 2);
    const before = used();
    for (const [name, runs] of Object.entries(calls)) {
      for (const [i, call] of runs.entries()) {
        let nested, innermost;
        again = () => {
          nested++;
          try {
            return call();
          } catch (e) {
            innermost ??= e;
            throw e;
          }
        };
        for (let k = 0; k < 4; k++) {
          [nested, innermost] = [0, undefined];
          throws(call, (e) => ok(["JlensError", "TypeError"].includes(e.name), `${name} ${i}: ${e}`));
          // The parser's is U1001: `rename` compiles its text before it reads the names.
          ok(["D1011", "U1001"].includes(innermost?.code), `the innermost error of ${name} ${i}: ${innermost}`);
          ok(nested >= 7, `${name} ${i} is nested ${nested} times`);
          equal(sum.evaluate({ a: 1 }), 2, `an evaluation after ${name} ${i}`);
        }
        ok(used() <= before + 1, `${name} ${i} keeps ${used() - before} slots of the table`);
      }
    }
    for (const object of [expr, document, service, sum]) object.free();
  }],

  ["patterns of hundreds of groups, classes and lookarounds match as RegExp's do (0.40 #70)", (j) => {
    // The stack asked for before a pattern compiled counted every `(` and `[` of it as a level of
    // nesting: 100 of them side by side, escaped or in a class failed with D1011.
    const page = pageStack();
    const code = (i) => String.fromCharCode(65 + (i % 26)) + i;
    const list = (n, f) => Array.from({ length: n }, (_, i) => f(i));
    const around = (open, n, close, body = "a") => open.repeat(n) + body + close.repeat(n);
    const codes = `^(?:${list(130, (i) => `(${code(i)})`).join("|")})$`;
    const pieces = ["(a)?", "\\(?", "\\[?", "[a-c]?", "[()]?", "(?:b|)", "(?=a)", "(?!b)", "(?<=^)", "(?<!b)"];
    const patterns = [
      ...pieces.flatMap((piece) => [120, 2000].map((n) => [piece.repeat(n) + "a"])),
      [list(120, (i) => `(?<n${i}>a)?`).join("")],
      [codes, "", code(129)],
      ...["(", "(?:", "(?=", "(?<=a|", "(?:b|c|"].map((open) => [around(open, 250, ")")]),
      [around("(?!(?!", 125, "))")],
      [around("(?:b?", 250, "c?)*")],
      [around("[", 250, "]"), "v"],
      [around("(?:", 125, ")+", around("[", 125, "]")), "v"],
      // Each level the last of 200 alternatives: 250 of them take some 400 KiB of V8's stack.
      [around(`(?:${list(199, (i) => `${code(i)}|`).join("")}`, page ? 250 : 100, ")"), "", "a", 40],
    ];
    // V8 takes most of a second to compile the long ones, and refuses some.
    const inJavaScript = (pattern, flags, text) => {
      if (pattern.length >= 3000) return true;
      try { return new RegExp(pattern, flags).test(text); } catch (e) { return /too large/.test(e.message) || String(e); }
    };
    // Within nearly as many calls as a page's stack lets nest, 163, and fewer in a worker's.
    for (const [pattern, flags = "", text = "a", most = 160] of patterns) {
      const calls = page ? most : most / 4;
      const name = `/${pattern.slice(0, 24)}…/${flags}, ${pattern.length} long`;
      equal(inJavaScript(pattern, flags, text), true, `${name} in JavaScript`);
      const source = `$contains(text, /${pattern}/${flags})`;
      equal(new j.Expression(source).evaluate({ text }), true, name);
      const nested = `($f := function($n) { $n = 0 ? (${source} ? 0 : 1000) : 1 + $f($n - 1) }; $f(${calls}))`;
      equal(new j.Expression(nested).evaluate({ text }), calls, `${name}, in calls`);
      equal(new j.LanguageService().diagnostics(source), [], `${name}, checked`);
    }
    // The names of a schema's `patternProperties`, checked with such a pattern.
    const schema = { type: "object", patternProperties: { [codes]: { type: "number" } }, additionalProperties: false };
    const service = new j.LanguageService({ schema });
    equal(service.diagnostics(`[${code(129)}, ${code(130)}]`).map((d) => [d.code, d.span.start]), [["W0201", 7]], "names checked");
  }],

  ["a nested pattern short of the engine's stack fails with D1011 and holds nothing (0.40 #70)", (j) => {
    const within = engineStack();
    const around = (open, n, close) => open.repeat(n) + "a" + close.repeat(n);
    const patterns = [
      [around("(", 250, ")")], [around("(?:b?", 250, "c?)+")], [around("(?=", 250, ")")], [around("(?<=a|", 250, ")")],
      [around("[", 250, "]"), "v"], [around("(?:b|c|d|e|f|g|h|i|", 250, ")")],
    ];
    // A worker of Safari's has no room for these patterns at all: each call fails there.
    const room = within.kib > 100;
    const fits = (result, what) => ok(result === true || (!room && result === "D1011"), `${what}: ${result}`);
    const failed = new Set();
    // Again and again, so that the engine's optimizing compiler, whose frames are larger, has its turn.
    for (let i = 0; i < 6; i++) {
      for (const [n, [pattern, flags = ""]] of patterns.entries()) {
        const source = `$contains(text, /${pattern}/${flags})`;
        const compiled = new j.Expression(source);
        fits(outcome(() => compiled.evaluate({ text: "a" })), "compiled with room");
        for (const kib of [64, 80, 96, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768]) {
          for (const [what, expr] of [["compiling", new j.Expression(source)], ["matching", compiled]]) {
            const result = outcome(() => within(kib, () => expr.evaluate({ text: "a" })));
            ok(result === true || ((kib < 640 || !room) && result === "D1011"), `${what} pattern ${n} within ${kib} KiB: ${result}`);
            if (result !== true) failed.add(what);
            fits(outcome(() => expr.evaluate({ text: "a" })), `${what} pattern ${n} after ${kib} KiB`);
            expr === compiled || expr.free();
          }
          const checked = outcome(() => within(kib, () => new j.LanguageService().diagnostics(source).length));
          ok(checked === 0 || checked === "D1011", `diagnostics of pattern ${n} within ${kib} KiB: ${checked}`);
        }
        compiled.free();
      }
    }
    equal([...failed].sort(), ["compiling", "matching"], "both stopped for want of stack");
  }],

  ["a recursion of any shape stops short of the engine's stack, and holds nothing (0.41 #13)", (j) => {
    // The engine's stack is looked at as the module's own fills. The levels of `$not` or `$sum`
    // take most of theirs from the engine's, so that it ran out with no look: a RangeError came
    // out of the module, whose stack stayed where it was, and the expression could not be freed.
    const within = engineStack();
    const shapes = {
      not: (call) => `$not($not($not($not($not(${call})))))`,
      sum: (call) => `$sum(${call})`,
      lookup: (call) => `$lookup({'a': 1}, $string(${call}))`,
      add: (call) => `1 + ${call}`,
      transform: (call) => `{'a': 1} ~> |$|{'b': ${call}}|`,
    };
    const endless = (name, shape) => `$${name} := function($n) { ${shapes[shape](`$${name}($n - 1)`)} }`;
    for (const shape of Object.keys(shapes)) {
      const expr = new j.Expression(`(${endless("f", shape)}; $f(1))`);
      // Again and again, for the engine's optimizing compiler to have its turn.
      for (let i = 0; i < 12; i++) {
        for (const part of [0.57, 0.65, 0.75, 0.85, 1]) {
          const kib = Math.round(part * within.kib);
          equal(outcome(() => within(kib, () => expr.evaluate(null, null, { maxDepth: 1e5 }))), "D1011", `${shape} within ${kib} KiB, run ${i}`);
        }
      }
      expr.free();
    }
    // What a look finds is for the levels it was made under. One recursion went far down the
    // module's stack, and another after it ran out of the engine's sooner, with no look.
    const down = (name, shape) => `$${name} := function($n) { $n <= 0 ? 1 : ${shapes[shape](`$${name}($n - 1)`)} }`;
    for (const [first, second] of [["add", "not"], ["add", "sum"], ["add", "lookup"], ["transform", "not"]]) {
      const expr = new j.Expression(`(${down("f", first)}; ${down("g", second)}; $x := $f(p); $g(q))`);
      for (let p = 100; p <= 420; p += 40) {
        for (let q = 100; q <= 1000; q += 60) {
          const result = outcome(() => expr.evaluate({ p, q }, null, { maxDepth: 1e5 }));
          ok(["number", "boolean", "undefined"].includes(typeof result) || result === "D1011", `${first} ${p}, then ${second} ${q}: ${result}`);
        }
      }
      expr.free();
    }
  }],

  ["every form of the language stops short of the engine's stack, around a recursion (0.41 #13)", (j) => {
    // Each takes its own share of the engine's stack for what it takes of the module's: from 0.6 to
    // 2.3 bytes of V8's a byte, 2.8 of SpiderMonkey's and 11.7 of JavaScriptCore's.
    const forms = `
      X + 1  1 - X  -(X)  X & 'a'  'a' & X  X = 1  X != 1  X < 2  X in [1]  1 in X  X and true  true and X  false or X
      X ? 1 : 2  X ?? 1  X ?: 1  [X]  [1, X]  [1..X]  [X..3]  {'a': X}  {$string(X): 1}  [1]{'k': X}  [1]{$string(X): 1}
      [1, 2][X]  [1, 2][$ = X]  (X; 1)  ($v := X; $v)  $$.(X)  $$.a.(X)  $$.a[X]  $$.*[X]  $$.**[X]  (X).b  (X)[0]
      [3, 1]^(X)  [3, 1]^(>X, $)  $$.a@$w.(X)  $$.a#$i.(X)  $$.a.(X; %)
      function($p){$p}(X)  X ~> $string  1 ~> function($p){X}  (function($p){X} ~> $string)(1)
      {'a': 1} ~> |$|{'b': X}|  {'a': 1} ~> |$[X]|{'b': 1}|  {'a': 1} ~> |$|{}, [$string(X)]|
      $map([1], function($p){X})  $filter([1], function($p){X})  $single([1], function($p){X})
      $reduce([1, 2], function($p, $q){X})  $sort([1, 2], function($p, $q){X})  $sift({'a': 1}, function($p){X})
      $each({'a': 1}, function($p){X})  $replace('a', /a/, function($m){$string(X)})  $map(?, function($p){X})([1])
      $sum(X)  $max([1, X])  $append(X, 1)  $not(X)  $lookup({'a': 1}, $string(X))  $merge([{'a': X}])  $zip([X], [1])
      $distinct([X, 1])  $match($string(X), /a/)  $split($string(X), '')  $formatNumber(X, '0')  $power(X, 2)
      $string({'a': X}, true)  $clone({'a': X})  $error($string(X))  $h(X)  $c(function(){X})  $c(function(){[X]})
    `.trim().split(/\s{2,}/);
    const within = engineStack();
    const host = { h: (value) => value, c: (f) => f(1) };
    const input = { a: [{ b: 1 }, { b: 2 }] };
    for (const form of forms) {
      let body = "$f($n)";
      for (let i = 0; i < 4; i++) {
        const inner = body;
        body = form.replaceAll("X", () => inner);
      }
      const expr = new j.Expression(`($f := function($n) { ${body} }; $f(1))`);
      // Seven tenths of a stack go by before the first look at it, at the most.
      for (const part of [1, 0.75, 1]) {
        const run = () => expr.evaluate(input, host, { maxDepth: 1e5 });
        equal(outcome(() => within(part * within.kib, run)), "D1011", `${form} within ${part} of the stack`);
      }
      const audited = () => expr.evaluateWithAudit(input, host, { maxDepth: 1e5, level: "full" }).error?.code;
      equal(outcome(audited), "D1011", `${form}, audited`);
      expr.free();
    }
  }],

  ["an expression nested too deeply for the engine's stack tells the stack, not the limit (0.41 #24)", (j) => {
    // Each level takes some 700 bytes of V8's stack, more on others.
    const within = engineStack();
    const nested = (levels) => "(".repeat(levels) + "1" + ")".repeat(levels);
    const compile = (levels) => { const e = new j.Expression(nested(levels)); e.free(); };
    // The stack of a Web Worker of Chrome's ends before the levels do.
    throws(() => compile(1001), (e) => ok(e.code === "U1001" && /1000 levels|the stack that is left/.test(e.message), `${e.code} ${e.message}`));
    let stopped = 0;
    for (const kib of [120, 160, 200, 250, 300]) {
      try {
        within(kib, () => compile(990));
      } catch (e) {
        stopped++;
        ok(e.code === "U1001" && e.message.includes("the stack that is left"), `within ${kib} KiB: ${e.name} ${e.code} ${e.message}`);
      }
    }
    ok(stopped > 0, "none stopped for want of stack");
  }],

  ["what does not evaluate stops short of the engine's stack too (0.41 #13)", (j) => {
    // These calls were not watched but by the parser, once the module's stack was 256 KiB down.
    // A RangeError out of one left that stack lower for good: evaluations fit half their depth.
    const within = engineStack();
    const around = (open, n, close, body = "1") => open.repeat(n) + body + close.repeat(n);
    const deep = new j.Expression("($f := function($n) { $n = 0 ? 0 : 1 + $f($n - 1) }; $f(n))");
    const fits = (n) => outcome(() => deep.evaluate({ n }, null, { maxDepth: 1e5 })) === n;
    let most;
    // Again and again: fewer fit once the engine has optimized them.
    for (let i = 0; i < 5; i++) {
      most = 0;
      while (fits(most + 20)) most += 20;
    }
    const texts = [
      (n) => around("{'a':", n, "}"), (n) => around("(", n, ")"), (n) => around("[", n, "]"), (n) => around("$sum(", n, ")"),
      (n) => "a" + around("[a", n, "]", ""), (n) => around("{'é':", n, "}", "'é'"),
    ];
    const calls = [];
    for (const levels of [100, 400, 990]) {
      for (const [i, text] of texts.entries()) {
        const source = text(levels);
        const of = (name, run) => calls.push([`${name} of text ${i} of ${levels} levels`, run]);
        of("compiling", () => new j.Expression(source).free());
        of("parseRecover", () => j.parseRecover(source));
        of("diagnostics", () => new j.LanguageService().diagnostics(source));
        of("complete", () => new j.LanguageService().complete(source, source.length >> 1));
        of("hover", () => new j.LanguageService().hover(source, source.length >> 1));
        of("rename", () => new j.LanguageService().rename(source, { "a.b": "a.c" }));
        // Some of the longest are past the parser's 1,000 levels.
        const compiled = outcome(() => new j.Expression(source));
        if (compiled === "U1001") continue;
        for (const name of ["ast", "reads", "builtins"]) of(name, () => compiled[name]());
      }
      for (const [open, close] of [['{"a":', "}"], ["[", "]"]]) {
        const json = around(open, levels, close);
        const input = JSON.parse(json);
        const same = new j.Expression("$");
        const of = (name, run) => calls.push([`${name} of a value ${json.slice(0, 5)}… of ${levels} levels`, run]);
        of("Document", () => new j.Document(input).free());
        of("fromJson", () => j.Document.fromJson(json).free());
        // A small stack has no room for the longest.
        const document = outcome(() => j.Document.fromJson(json));
        if (document instanceof j.Document) {
          of("toJSON", () => document.toJSON());
          of("memorySize", () => document.memorySize());
        }
        of("inferSchema", () => j.inferSchema([input]));
        of("missingOverridePaths", () => j.missingOverridePaths([input], {}));
        of("valueLiteral", () => j.valueLiteral(input));
        of("evaluate", () => same.evaluate(input));
        of("evaluateJson", () => same.evaluateJson(json));
        of("evaluateWithAudit", () => same.evaluateWithAudit(input, null, { level: "full", limits: { maxDepth: 1000 } }));
      }
    }
    // A schema nests as deep as a service reads one.
    const nested = (levels, of) => { let schema = { type: "integer" }; for (let i = 0; i < levels; i++) schema = of(schema); return schema; };
    for (const [i, of] of [
      (a) => ({ type: "object", properties: { a } }), (items) => ({ type: "array", items }), (a) => ({ anyOf: [{ properties: { a } }, { items: a }] }),
      (a) => ({ if: { required: ["b"] }, then: { properties: { a } }, else: a }), (a) => ({ allOf: [{ properties: { a } }, { properties: { a } }] }),
    ].entries()) {
      const schema = nested(i < 2 ? 60 : 8, of);
      calls.push([`schemaReport of schema ${i}`, () => j.schemaReport(schema)]);
      calls.push([`a service of schema ${i}`, () => { const service = new j.LanguageService({ schema }); service.complete("a.a.a.", 6); service.fields(); service.free(); }]);
    }
    for (const [name, run] of calls) {
      for (const kib of [120, 140, 160, 200, 250, 300, 400, 500, 600, 700]) {
        for (let i = 0; i < 3; i++) {
          let thrown;
          try { within(kib, run); } catch (e) { thrown = e; }
          // A text that is valid JSON was said not to be, by a TypeError (0.41 #24). The other is that of the
          // engine's own JSON.stringify, which tells the engine's words.
          const written = thrown?.name === "TypeError" && thrown.message.includes("cannot be converted to JSON");
          ok(!thrown || thrown.name === "JlensError" || written, `${name} within ${kib} KiB: ${thrown}`);
        }
      }
    }
    ok(most > 0 && fits(Math.max(0, most - 40)), `${most} calls no longer fit`);
    // What an expression reads of its input is not told there: it is evaluated all the same.
    for (const kib of [120, 200, 400]) {
      const branch = outcome(() => new j.Expression(`a = 1 ? 1 : ${around("(", 900, ")", "b")}`));
      if (branch === "U1001") break;
      equal(within(kib, () => branch.evaluate({ a: 1 })), 1, `evaluate within ${kib} KiB`);
      equal(within(kib, () => branch.evaluateJson('{"a":1}')), "1", `evaluateJson within ${kib} KiB`);
      branch.free();
    }
  }],

  ["a deep value is read, compared and written within the engine's stack (0.41 #13)", (j) => {
    // A walk over a value takes little of the module's stack at each level, and it was looked at
    // in none: a RangeError came out where the calls around it had left too little of the engine's.
    const value = (n) => { let v = 1; for (let i = 0; i < n; i++) v = { a: v }; return v; };
    const walks = {
      string: "$length($string($$.a))", equal: "$$.a = $$.b", distinct: "$count($distinct([$$.a, $$.b]))",
      descendants: "$count($$.a.**)", transform: "$count($$ ~> |$|{'c': 1}|)", host: "$h($$.a)", held: "$h({'c': [$$.b]})",
      sort: "$count($sort([2, 1], function($l, $r) { $$.a = $$.b }))",
      // Whole, or not at all.
      returned: "$g() = $$.a or $error('cut')", bound: "$d = $$.a or $error('cut')",
    };
    const stopped = new Set();
    const calls = {}; // How many fit around each walk over the deepest value.
    const within = engineStack();
    for (const levels of [990, 100, 40]) {
      const input = { a: value(levels), b: value(levels) };
      for (const [name, walk] of Object.entries(walks)) {
        const expr = new j.Expression(`($f := function($n) { $n = 0 ? $exists(${walk}) : [$f($n - 1)][0] }; $f(n))`);
        const bindings = name === "bound" ? { d: input.a } : { h: () => 1, g: () => input.a };
        const run = (n) => outcome(() => expr.evaluate({ ...input, n }, bindings, { maxDepth: 1e5 }));
        const fits = (result, where) => {
          // What the host gives that is too deep, for the engine's JSON.stringify too, is refused with a TypeError.
          const refused = result === "D1011" || (["bound", "returned"].includes(name) && /^TypeError/.test(result));
          ok(result === true || refused, `${name} of ${levels} levels ${where}: ${result}`);
          return result === true;
        };
        const under = (n) => fits(run(n), `under ${n} calls`);
        // The stack of a worker of Safari's has no room for the deepest.
        ok(under(1) || levels > 40, `${name} of ${levels} levels`);
        // Under JavaScript's calls, and under its own, down to the last that fit, as many as the engine
        // has room for: its compilers take their turns as they run.
        for (let kib = 120; kib < 400; kib += 20) {
          if (!fits(within(kib, () => run(1)), `within ${kib} KiB`)) stopped.add(name);
        }
        let most = 1;
        for (let step = 2048; step >= 8; step /= 2) if (under(most + step)) most += step;
        for (let n = Math.max(1, most - 24); n < most + 32; n += 3) under(n);
        // Where the walks of an engine take so little that all fit within those KiB, more calls fit around a
        // shallower value: those that did not around the deepest were stopped in the walk.
        if (most > (calls[name] ??= most)) stopped.add(name);
        expr.free();
      }
    }
    ok(stopped.size > 0, "none stopped for want of stack");
  }],

  ["an object is refused once freed, and freed once (0.41 #13)", (j) => {
    // Rust refused it, by an exception thrown through its own frames, whose stack was lost: some
    // 7,000 calls, each caught, left the module none, and every other object failed.
    const freed = { Expression: new j.Expression("a"), Document: new j.Document({ a: 1 }), LanguageService: new j.LanguageService() };
    const { Expression, Document, LanguageService } = freed;
    for (const object of Object.values(freed)) object.free();
    const live = new j.Expression("a + 1");
    const calls = {
      ast: () => Expression.ast(), builtins: () => Expression.builtins(), reads: () => Expression.reads(), source: () => Expression.source,
      evaluate: () => Expression.evaluate({}), evaluateJson: () => Expression.evaluateJson("{}"), evaluateWithAudit: () => Expression.evaluateWithAudit({}),
      evaluateDocument: () => Expression.evaluateDocument(new j.Document({})), registerFunction: () => Expression.registerFunction("f", () => 1),
      toJSON: () => Document.toJSON(), memorySize: () => Document.memorySize(), "as an input": () => live.evaluate(Document), "as a binding": () => live.evaluate({}, { d: Document }),
      "as an argument": () => live.evaluateDocument(Document),
      complete: () => LanguageService.complete("a", 1), diagnostics: () => LanguageService.diagnostics("a"), fields: () => LanguageService.fields(),
      hover: () => LanguageService.hover("a", 1), rename: () => LanguageService.rename("a", { a: "b" }), resultType: () => LanguageService.resultType("a"),
      signatureHelp: () => LanguageService.signatureHelp("$sum(", 5), uses: () => LanguageService.uses({}),
    };
    // Every method the classes have is among them.
    const methods = Object.values(freed).flatMap((object) => Object.getOwnPropertyNames(Object.getPrototypeOf(object)));
    equal(methods.filter((name) => !/^(_.*|constructor|free|evaluate|source)$/.test(name) && !(name in calls)), [], "methods not tried");
    for (const [name, call] of Object.entries(calls)) {
      throws(call, (e) => ok(e instanceof TypeError && /freed/.test(e.message), `${name}: ${e}`));
    }
    throws(() => live.evaluateDocument({}), (e) => ok(e instanceof TypeError, `not a document: ${e}`));
    for (let i = 0; i < 20_000; i++) {
      try { Expression.evaluate({}); } catch { /* as a program may, that frees what it still uses */ }
    }
    equal(live.evaluate({ a: 1 }), 2, "another after them");
    // As `[Symbol.dispose]` does to an object that the block has freed.
    for (const object of Object.values(freed)) equal(object.free(), undefined, "freed again");
    // Freed by a host function of its own evaluation, which goes on: it threw, by Rust too.
    const text = JSON.stringify({ a: 1, text: "x".repeat(300_000) });
    const memory = j.nativeMemory().current;
    for (let i = 0; i < 300; i++) {
      const document = j.Document.fromJson(text);
      const expr = new j.Expression("$f() + a + $length(text)");
      const f = () => (document.free(), expr.free(), 1);
      equal(expr.evaluateDocument(document, { f }), 300_002, "freed in use");
      throws(() => expr.evaluate({}), (e) => ok(e instanceof TypeError, `${e}`));
      throws(() => document.memorySize(), (e) => ok(e instanceof TypeError, `${e}`));
    }
    ok(j.nativeMemory().current - memory < 20e6, `${j.nativeMemory().current - memory} bytes kept`);
  }],

  ["a power has the last digit that Math.pow gives it (0.41 #13)", (j) => {
    // Rust's own for WebAssembly rounds one in ten another way: `$power(0.63, 5)` gave
    // 0.09924365430000001, and jsonata-js, as jlens natively, 0.0992436543.
    const power = new j.Expression("$power(base, exponent)");
    const same = (base, exponent) => equal(power.evaluate({ base, exponent }), Math.pow(base, exponent), `${base}^${exponent}`);
    same(0.63, 5);
    for (let base = 85; base <= 115; base++) for (let exponent = 2; exponent <= 60; exponent++) same(base / 100, exponent);
    for (let i = 1; i < 500; i++) same(i * 0.37, 20 - i * 0.07);
    // The same of the letters of an integer, whose jsonata-js sums powers of 26.
    const integer = new j.Expression("$parseInteger(letters, 'a')");
    for (let n = 1; n <= 200; n++) {
      const letters = Array.from({ length: n }, (_, i) => String.fromCharCode(97 + ((i * i + n) % 26))).join("");
      let expected = 0;
      for (let i = 0; i < n; i++) expected += (letters.charCodeAt(n - i - 1) - 96) * Math.pow(26, i);
      equal(integer.evaluate({ letters }), expected, letters);
    }
  }],

  ["$eval stays within the limits as it parses and as it fails (0.40 #71)", (j) => {
    const usable = (what) => equal(new j.Expression("$eval('1 + 1')").evaluate(), 2, `${what}: usable`);
    // The limits were asked only once the whole tree was made, which passed the 4 GiB a module
    // may have, and each error quoted the one before twice as long: the module trapped.
    const memory = j.nativeMemory().current;
    const text = `[${"1,".repeat(10_000_000)}1]`;
    const parse = new j.Expression("$eval($)");
    equal(outcome(() => parse.evaluate(text, null, { timeout: 50 })), "D1012", "a timeout");
    equal(outcome(() => parse.evaluate(text, null, { maxSteps: 25_000 })), "U1006", "a budget");
    ok(j.nativeMemory().current - memory < 600e6, `${j.nativeMemory().current - memory} bytes`);
    usable("after the long text");
    const nested = "($f := function($n) { $n = 0 ? $error('no') : $eval('$f(' & ($n - 1) & ')') }; $f(40))";
    throws(() => new j.Expression(nested).evaluate(), (e) => {
      equal(e.code, "D3121");
      ok(e.value.length <= 65536 && e.value.startsWith("Dynamic error"), `${e.value.length} characters`);
    });
    usable("after the errors");
    // Where the calls around it leave too little stack for the tree, that is the evaluation's
    // error, not the text's: it was `D3120`. Two texts, of one level and of 400.
    const calls = (n, end) => `($f := function($n) { $n = 0 ? ${end} : 1 + $f($n - 1) }; $f(${n}))`;
    const stopped = new Set();
    for (const text of ["1", "(".repeat(400) + "1" + ")".repeat(400)]) {
      for (let n = 0, over = 0; over < 40; n += 9) {
        const alone = outcome(() => new j.Expression(calls(n, "1")).evaluate(null, null, { maxDepth: 1e6 }));
        const result = outcome(() => new j.Expression(calls(n, "$eval($$)")).evaluate(text, null, { maxDepth: 1e6 }));
        if (alone === "D1011") over++;
        ok(result === n + 1 || result === "D1011", `${text.length} bytes under ${n} calls: ${result}`);
        if (alone !== result) stopped.add(text.length);
      }
    }
    ok(stopped.has(801), "stopped for want of stack");
    usable("after the calls");
  }],

  ["a host function's exception wins over a level's kept one (0.39 #23)", (j) => {
    // $distinct reads the object to hash it, in case it is needed, and goes on without it
    // when the getter throws.
    const bad = { get x() { throw new Error("INPUT_ERR"); } };
    const items = [bad, 1, 2, 3];
    const failing = Object.assign(new Error("HOST_ERR"), { code: "U1004" });
    const expr = new j.Expression("($d := $distinct(items); $h())");
    throws(() => expr.evaluate({ items }, { h: () => { throw failing; } }), (e) => ok(e === failing, e.message));
    // A level's exception that a host function rethrows, as a JSONata function gave it, is
    // still the input's own.
    const boom = new Error("boom");
    const input = { get bad() { throw boom; } };
    const rethrow = (g) => { try { return g(); } catch (e) { throw e; } };
    throws(() => new j.Expression("$f(function() { $$.bad })").evaluate(input, { f: rethrow }), (e) => ok(e === boom, e.message));
  }],

  ["an item past the end of an array a getter shortened (0.39 #23)", (j) => {
    // An array this long has its items read alone, after its length; reading the first one
    // shortens it.
    const items = Array.from({ length: 20 }, (_, i) => i);
    Object.defineProperty(items, 0, { get() { items.length = 1; return 0; } });
    equal(new j.Expression("[items[0], items[10]]").evaluate({ items }), [0], "undefined, not null");
  }],

  ["an argument that is no string is a TypeError and holds no memory (0.40 #53)", (j) => {
    // The generated module took any value for a string: a number trapped, and an object with a
    // length kept as many bytes for good.
    const expr = new j.Expression("$");
    const service = new j.LanguageService();
    const typeError = (fn, name) => throws(fn, (e) => {
      ok(e instanceof TypeError, `${name}: ${e.name}: ${e.message}`);
      ok(e.message.includes("a string"), `${name}: ${e.message}`);
    });
    const long = { length: 1_000_000 };
    for (const value of [123, true, {}, long, ["1"], () => 1, Symbol("s"), 1n, new String("1")]) {
      for (const [name, call] of [
        ["Expression", (v) => new j.Expression(v)],
        ["registerFunction, name", (v) => expr.registerFunction(v, () => 1)],
        ["registerFunction, signature", (v) => expr.registerFunction("f", () => 1, v)],
        ["evaluateJson", (v) => expr.evaluateJson(v)],
        ["fromJson", (v) => j.Document.fromJson(v)],
        ["parseRecover", (v) => j.parseRecover(v)],
        ["valueLiteral, quote", (v) => j.valueLiteral("a", v)],
        ["complete", (v) => service.complete(v, 0)],
        ["diagnostics", (v) => service.diagnostics(v)],
        ["hover", (v) => service.hover(v, 0)],
        ["resultType", (v) => service.resultType(v)],
        ["signatureHelp", (v) => service.signatureHelp(v, 0)],
        ["rename", (v) => service.rename(v, {})],
      ]) typeError(() => call(value), `${name}(${typeof value})`);
    }
    for (const missing of [undefined, null]) {
      typeError(() => new j.Expression(missing), `Expression(${missing})`);
      typeError(() => j.Document.fromJson(missing), `fromJson(${missing})`);
      // These may be left out.
      equal(new j.Expression("1").evaluateJson(missing), "1", "evaluateJson without an input");
      expr.registerFunction("f", () => 1, missing);
      equal(j.valueLiteral("a", missing), '"a"', "the default quote");
    }
    const before = j.nativeMemory().current;
    for (let i = 0; i < 100; i++) typeError(() => new j.Expression(long), "an object with a length");
    equal(j.nativeMemory().current, before, "memory kept");
  }],

  ["a long array is read in parts under a timeout, as it is read whole (0.40 #53)", (j) => {
    // With a timeout an array of more than 16,384 items is read 4,096 at a time.
    let timeout = 600_000;
    const read = (source, items, options = { timeout }) => new j.Expression(source).evaluate({ items }, null, options);
    const whole = (items) => read("{'r': $lookup($, 'items')}", items).r;
    const n = 20_000;
    // Each value where a part starts, ends and in its middle.
    const at = [0, 1, 4095, 4096, 4097, 8191, 8192, 19_999];
    class Money {
      constructor(v) { this.v = v; }
      toJSON(key) { return { key, v: this.v }; }
    }
    // A toJSON that returns what has one too: called once.
    const again = { toJSON: () => ({ a: 1, toJSON: () => "twice" }) };
    for (const [name, value] of [
      ["undefined", undefined], ["a function", () => 1], ["a symbol", Symbol("s")], ["null", null],
      ["NaN", NaN], ["a string", "é\u{1d11e}"], ["a lone surrogate", "\ud800"], ["an object", { a: [1, { b: "x" }] }],
      ["an array", [[], {}, [1]]], ["a boxed number", new Number(4)], ["a Date", new Date(0)],
      ["a toJSON", new Money(3)], ["a toJSON of a toJSON", again],
    ]) {
      for (timeout of [undefined, 600_000]) for (const make of [(i) => i, (i) => ({ a: i }), (i) => [i], (i) => `t${i}`]) {
        const items = Array.from({ length: n }, (_, i) => (at.includes(i) ? value : make(i)));
        const expected = JSON.parse(JSON.stringify(items).replaceAll("\\ud800", "\ufffd"));
        equal(read("$count(items)", items), n, `${name}: the length`);
        equal(whole(items), expected, name);
        equal(read("items.a", items), read("items.a", expected), `${name}: a field`);
      }
    }
    // A hole is null, and the rest of an array a getter shortened too, as its length was read
    // before.
    const holes = [];
    holes[n - 1] = 1;
    equal(read("$count(items[$ = null])", holes), n - 1, "holes");
    const shortened = Array.from({ length: n }, (_, i) => i);
    Object.defineProperty(shortened, 5000, { get() { shortened.length = 6000; return -1; } });
    equal(read("$count(items[$ = null])", shortened), n - 6000, "shortened");
    // A cycle, a BigInt and a getter that throws fail as in a shorter array.
    const cyclic = Array.from({ length: n }, (_, i) => ({ i }));
    cyclic[19_000].up = cyclic;
    throws(() => whole(cyclic), (e) => ok(e instanceof TypeError && /circular|cyclic/.test(e.message), e.message));
    throws(() => whole(Array(n).fill(1n)), (e) => ok(e instanceof TypeError && /BigInt/.test(e.message), e.message));
    const boom = new Error("boom");
    const throwing = Object.defineProperty(Array(n).fill(1), 7000, { get() { throw boom; } });
    throws(() => whole(throwing), (e) => ok(e === boom, e.message));
    // The items nest 1,000 levels deep in the input at most.
    const deep = (levels) => {
      let v = 1;
      for (let i = 0; i < levels; i++) v = [v];
      return v;
    };
    const deepest = Array(n).fill(0);
    deepest[4096] = deep(998);
    equal(read("$count(items)", deepest), n, "1,000 levels");
    equal(new j.Expression("$count($)").evaluate(deepest), n, "1,000 levels, the input");
    deepest[4096] = deep(1000);
    throws(() => whole(deepest), (e) => ok(["U1001", "U1004"].includes(e.code), e.code));

    // Past 2^20 items an array is read in parts without a timeout too.
    timeout = undefined;
    const million = Array.from({ length: 2 ** 20 + 5000 }, (_, i) => i % 7);
    equal(read("[$sum(items), $count(items)]", million), [million.reduce((a, b) => a + b), million.length], "a million");

    // An array longer by its `length` alone holds nothing in JavaScript: it is refused past the
    // most items that are read, and the timeout stops the reading of the others.
    const sparse = (length) => Object.assign([], { length });
    throws(() => read("$sum(items)", sparse(2 ** 26 + 1)), (e) => equal([e.name, e.code], ["JlensError", "U1004"]));
    equal(read("$count(items)", sparse(2 ** 30)), 2 ** 30, "counted, not read");
    const memory = j.nativeMemory().current;
    const started = performance.now();
    throws(() => read("$sum(items)", sparse(2 ** 26), { timeout: 20 }), (e) => equal([e.name, e.code, e.value], ["JlensError", "D1012", 20]));
    const took = performance.now() - started;
    ok(took < 1000, `stopped after ${took} ms`);
    ok(j.nativeMemory().current - memory < 200e6, `${j.nativeMemory().current - memory} bytes`);
  }],

  ["an array stops being read once the timeout has passed (0.41 #13)", (j) => {
    // Up to 16,384 items were read in one call, the getters and the `toJSON` of all of them: 50
    // getters of 50 ms took 2.5 s under a timeout of 100 ms.
    const long = { timeout: 600_000 };
    const again = { toJSON: () => ({ a: 1, toJSON: () => "twice" }) };
    const key = { toJSON: (key) => ({ key }) };
    // Under a timeout each reads as it does with none.
    for (const n of [16, 17, 25, 100]) {
      for (const [name, value] of [
        ["undefined", undefined], ["a function", () => 1], ["null", null], ["NaN", NaN], ["a lone surrogate", "\ud800"],
        ["an object", { a: [1, { b: "x" }] }], ["an array", [[], {}, [1]]], ["a boxed number", new Number(4)],
        ["a Date", new Date(0)], ["a toJSON", key], ["a toJSON of a toJSON", again],
      ]) {
        for (const make of [(i) => i, (i) => ({ a: i }), (i) => [{ a: i }]]) {
          const items = Array.from({ length: n }, (_, i) => ([0, 1, 7, 8, 16, 24].includes(i) ? value : make(i)));
          for (const source of ["$lookup($, 'items')", "items.a", "$count(items)", "items"]) {
            const expr = new j.Expression(`{'r': ${source}}`);
            equal(expr.evaluate({ items }, null, long), expr.evaluate({ items }), `${source} of ${n} items, ${name}`);
          }
        }
      }
    }
    let calls = 0;
    const wait = () => {
      calls++;
      for (const until = performance.now() + 20; performance.now() < until; );
      return 1;
    };
    const slow = {
      "a getter": () => ({ get a() { return wait(); } }),
      "a toJSON": () => ({ toJSON: () => ({ a: wait() }) }),
      "a getter in a nested object": () => ({ a: { b: { get c() { return wait(); } } } }),
      "a getter beside a lone surrogate": () => ({ b: "\ud800", get a() { return wait(); } }),
    };
    for (const [name, make] of Object.entries(slow)) {
      const items = Array.from({ length: 60 }, make);
      for (const source of ["$string(items.a)", "$string(items)", "$count(items[$string(a) = 'x'])"]) {
        calls = 0;
        const what = `${source} of ${name}`;
        throws(() => new j.Expression(source).evaluate({ items }, null, { timeout: 50 }), (e) => equal(e.code, "D1012", what));
        ok(calls <= 12, `${what}: ${calls} calls`);
      }
    }
  }],

  ["an evaluation and the reads of its input stop by one clock (0.41.1)", (j) => {
    // The reads had a clock of their own, started before the evaluation's. What took more than a
    // millisecond between the two, the input's `toJSON` or a busy machine, had a read stop while the
    // evaluation had time left: its level was read again, however long it took, and an evaluation that
    // fits in its timeout failed. The clock here is the test's, so that each thing takes what it says.
    let time = 1000;
    let clock = () => time;
    let calls;
    // Evaluates `source` on `n` items of `each` ms, of an input whose `toJSON` takes `before` ms.
    const evaluate = (source, n, each, before, timeout) => {
      calls = Array(n).fill(0);
      const items = calls.map((_, i) => ({ get a() { calls[i]++; time += each; return 1; } }));
      const input = { toJSON() { time += before; return { items }; } };
      return outcome(() => new j.Expression(source).evaluate(input, null, { timeout }));
    };
    const own = Object.getOwnPropertyDescriptor(performance, "now");
    Object.defineProperty(performance, "now", { value: () => clock(), configurable: true, writable: true });
    try {
      for (const before of [0, 1, 2, 12, 60, 150, 1000]) {
        for (const source of ["$sum(items.a)", "$count(items[$string(a) = '1'])", "$count($split($string(items), '},'))"]) {
          const what = `${source} after ${before} ms`;
          // Forty items of 5 ms take all of a timeout of 200 ms, and one more passes it.
          equal(evaluate(source, 40, 5, before, 200), 40, what);
          equal(calls, Array(40).fill(1), `${what}, the reads of each item`);
          equal(evaluate(source, 41, 5, before, 200), "D1012", `${what}, an item more`);
          // Of sixty of 20 ms, the third passes one of 50 ms, and is the last.
          equal(evaluate(source, 60, 20, before, 50), "D1012", `${what}, slow items`);
          equal(calls.reduce((a, b) => a + b), 3, `${what}, the slow items read`);
        }
      }
      // A clock that is ahead for one look, as one replaced during the evaluation may be: what it
      // stopped is read again, once, or the evaluation ends.
      let again = 0;
      for (let k = 0; k < 16; k++) {
        let looks = 0;
        clock = () => time + (looks++ === k ? 1e6 : 0);
        const said = evaluate("$sum(items.a)", 20, 5, 0, 200);
        ok(said === 20 || said === "D1012", `${said} with the clock ahead at look ${k}`);
        const most = Math.max(...calls);
        ok(most <= 2, `${most} reads of an item with the clock ahead at look ${k}`);
        if (said === 20 && most === 2) again++;
      }
      ok(again > 0, "no read was made again");
    } finally {
      if (own) Object.defineProperty(performance, "now", own);
      else delete performance.now;
    }
  }],

  ["asynchronous host functions fail with U1002", (j) => {
    throws(() => new j.Expression("$fetch()").evaluate(null, { fetch: async () => 1 }), (e) => {
      equal([e.name, e.code, e.token], ["JlensError", "U1002", "fetch"]);
      ok(e.message.includes("$fetch"), e.message);
    });
  }],

  ["the input's depth, helpers that throw, thenables (0.39 #45)", (j) => {
    // The input is read 1,000 levels deep, through a path step, an index or a level read whole
    // (20 fields), and no deeper: U1004, as the other bindings, without walking 100,000
    // ancestors for each level (quadratic).
    const objects = (levels, wide) => {
      let v = 1;
      for (let i = 0; i < levels; i++) {
        const o = wide ? Object.fromEntries(Array.from({ length: 20 }, (_, k) => [`k${k}`, k])) : {};
        o.a = v;
        v = o;
      }
      return v;
    };
    const arrays = (levels) => {
      let v = 1;
      for (let i = 0; i < levels; i++) v = [v];
      return v;
    };
    const byField = new j.Expression("($f := function($v, $n) { $exists($v.a) ? $f($v.a, $n + 1) : $n }; $f($, 0))");
    const byIndex = new j.Expression("($f := function($v, $n) { $type($v) = 'array' ? $f($v[0], $n + 1) : $n }; $f($, 0))");
    const whole = new j.Expression("($f := function($v, $n) { $type($v) = 'object' ? $f($lookup($v, 'a'), $n + 1) : $n }; $f($, 0))");
    for (const [name, expr, make] of [
      ["a path step", byField, (n) => objects(n, false)],
      ["a path step, wide", byField, (n) => objects(n, true)],
      ["an index", byIndex, arrays],
      ["a level read whole", whole, (n) => objects(n, true)],
    ]) {
      equal(expr.evaluate(make(1000)), 1000, `${name}, 1,000 levels`);
      throws(() => expr.evaluate(make(1001)), (e) => equal(e.code, "U1004", `${name}, 1,001 levels`));
      throws(() => expr.evaluate(make(100000)), (e) => equal(e.code, "U1004", `${name}, 100,000 levels`));
    }
    // Objects at level 1,001 fail whatever the length of their array, which is read in one
    // call past 16 items (0.40 #27).
    const x = new j.Expression("x");
    for (const n of [16, 17, 40]) {
      let v = Array.from({ length: n }, () => ({ x: 1 }));
      for (let i = 0; i < 999; i++) v = [v];
      throws(() => x.evaluate(v, null, { maxDepth: 2000 }), (e) => equal(e.code, "U1004", `${n} objects at 1,001`));
    }

    // An exception building the result is rethrown, and leaves the expression and the registry
    // of host functions usable.
    const setter = new Error("setter");
    const result = new j.Expression("{'boom': 1}");
    Object.defineProperty(Object.prototype, "boom", { set() { throw setter; }, configurable: true });
    try {
      throws(() => result.evaluate(), (e) => ok(e === setter, `boom: ${e.message}`));
    } finally {
      delete Object.prototype.boom;
    }
    equal(result.evaluate(), { boom: 1 }, "the result again");
    // The `arity` of a JSONata function given to a host function is defined: a setter of it on
    // `Function.prototype` never sees the function, which ends with its call (0.40 #27).
    const callback = new j.Expression("$f(function($x) { $x * 2 })");
    const f = (g) => g(21);
    let stolen;
    Object.defineProperty(Function.prototype, "arity", { set() { stolen = this; throw setter; }, configurable: true });
    try {
      equal(callback.evaluate(null, { f }), 42, "the callback");
    } finally {
      delete Function.prototype.arity;
    }
    equal(stolen, undefined, "no setter called");

    // A thenable function is U1002; the exception of a `then` getter propagates, read once.
    const thenable = () => 1;
    thenable.then = () => {};
    throws(() => new j.Expression("$h()").evaluate(null, { h: () => thenable }), (e) => equal(e.code, "U1002"));
    let reads = 0;
    const then = new Error("then");
    const getter = { get then() { reads++; throw then; } };
    throws(() => new j.Expression("$h()").evaluate(null, { h: () => getter }), (e) => ok(e === then, e.message));
    equal(reads, 1, "then read once");

    // A JSONata function given to a host function throws a level's exception, as evaluate does.
    const boom = new Error("boom");
    let seen;
    const rethrow = (g) => { try { return g(); } catch (e) { seen = e; throw e; } };
    throws(() => new j.Expression("$f(function() { $$.bad })").evaluate({ get bad() { throw boom; } }, { f: rethrow }),
      (e) => ok(e === boom, e.message));
    ok(seen === boom, `the callback threw ${seen}`);

    // A thrown NaN, let through by a host function, keeps the error of the call that threw it.
    const audited = new j.Expression("$f(function() { $nan() })").evaluateWithAudit(null, {
      f: (g) => g(),
      nan: () => { throw NaN; },
    });
    equal(audited.error.token, "nan", "NaN found by Object.is");
  }],

  ["an error that a host function lets through has the place of the call (0.41 #15)", (j) => {
    // The error of a function called with arguments that its signature refuses has no place, and
    // names no function: `evaluate` threw it so, with the `position` and the `token` alone added.
    const names = ["code", "message", "position", "start", "end", "token", "value"];
    const fields = (e) => Object.fromEntries(names.map((name) => [name, e[name]]));
    const expected = {
      code: "T0410",
      message: 'Argument 1 of function "f" does not match function signature',
      position: 3,
      start: 0,
      end: 17,
      token: "f",
      value: 1,
    };
    const passed = [];
    const f = (g, ...args) => {
      try {
        return g(...args);
      } catch (e) {
        passed.push([e, fields(e)]);
        throw e;
      }
    };
    const expr = new j.Expression("$f($uppercase, 1)");
    equal(fields(expr.evaluateWithAudit(null, { f }).error), expected, "audited");
    for (const evaluate of [
      () => expr.evaluate(undefined, { f }),
      () => expr.evaluate({ a: 1 }, { f }),
      () => expr.evaluateJson("{}", { f }),
      () => expr.evaluateDocument(new j.Document({}), { f }),
    ]) {
      throws(evaluate, (e) => {
        equal(fields(e), expected, "thrown");
        ok(!e.stack.includes("function undefined"), e.stack);
        const [seen, had] = passed.at(-1);
        ok(e === seen, "the error that the host function let through");
        const message = "Argument 1 of function undefined does not match function signature";
        equal(had, { code: "T0410", message, value: 1 }, "as the host function had it");
      });
    }
    // Through two host functions, it is that of the first, which the second one is told.
    throws(() => new j.Expression("$f(function() { $f($uppercase, 1) })").evaluate(null, { f }), (e) => {
      equal([e.message, e.position, e.start, e.end], [expected.message, 18, 16, 18], "through two");
      const [seen, had] = passed.at(-1);
      ok(e === seen, "the same error through two");
      equal(had, fields(e), "as the second had it");
    });
    // An error with a place keeps it, and what the host function wrote in one stays.
    throws(() => new j.Expression("$f(function() { $error('no') })").evaluate(null, { f }), (e) => {
      equal([e.message, e.position, e.token], ["no", 22, "error"], "its own place");
      equal(passed.at(-1)[1], fields(e), "given from the start");
    });
    const change = (change) => (g, ...args) => {
      try {
        return g(...args);
      } catch (e) {
        change(e);
        throw e;
      }
    };
    throws(() => expr.evaluate(null, { f: change((e) => Object.assign(e, { message: "mine", token: "own" })) }), (e) => {
      equal([e.message, e.token, e.position], ["mine", "own", 3], "rewritten");
    });
    throws(() => expr.evaluate(null, { f: change(Object.freeze) }), (e) => {
      equal([e.code, "position" in e], ["T0410", false], "frozen");
    });
    // The error of another expression is the host function's own: it is given the `position` and
    // the `token` alone, when it has none.
    const inner = new j.Expression("$f($uppercase, 1)");
    const other = () => { try { inner.evaluate(null, { f: (g) => g(1) }); } catch (e) { return e; } };
    throws(() => new j.Expression("1 + $g()").evaluate(null, { g: () => { throw other(); } }), (e) => {
      equal(fields(e), fields(other()), "another expression's");
    });
    const placeless = Object.assign(new Error("mine"), { code: "MINE" });
    throws(() => new j.Expression("1 + $g()").evaluate(null, { g: () => { throw placeless; } }), (e) => {
      equal(fields(e), { code: "MINE", message: "mine", position: 7, token: "g" }, "an application's");
    });
  }],

  ["the errors that host functions catch are not kept (0.41 #15)", (j) => {
    // Each was kept until the evaluation ended, and compared with each that came after: 32,000
    // took 8 s.
    const { is } = Object;
    let compared = 0;
    const bindings = {
      safe: (f) => { try { return f(); } catch { return 0; } },
      bad: (i) => { throw new Error(`bad ${i}`); },
    };
    const failures = 300;
    Object.is = (a, b) => (compared++, is(a, b));
    try {
      const source = `$sum([1..${failures}].$safe(function() { $bad($) }))`;
      equal(new j.Expression(source).evaluate(null, bindings), 0, "caught");
    } finally {
      Object.is = is;
    }
    ok(compared > 0 && compared <= 8 * failures, `compared ${compared} times`);
    // 300 MB of messages, which the module held until the evaluation ended.
    const memory = j.nativeMemory().current;
    const long = "($s := $pad('', 1000000, 'x'); $sum([1..300].$safe(function() { $error($s) })))";
    equal(new j.Expression(long).evaluate(null, bindings), 0, "long ones");
    const grew = j.nativeMemory().current - memory;
    ok(grew < 60e6, `${grew} bytes`);
  }],

  ["an error thrown later is one of the last eight, or the host function's own (0.41 #15)", (j) => {
    for (const others of [0, 7, 8, 100]) {
      for (const [failing, code] of [["1 * 'a'", "T2002"], ["$rate()", "RATE"]]) {
        const caught = [];
        const bindings = {
          attempt: (f) => { try { return f(); } catch (e) { caught.push(e); } },
          rate: () => { throw Object.assign(new Error("down"), { code: "RATE" }); },
          again: () => { throw caught[0]; },
        };
        const source = `($attempt(function() { ${failing} }); [1..${others}].$attempt(function() { $error('other') }); $again())`;
        const expr = new j.Expression(source);
        const what = `${failing}, after ${others}`;
        throws(() => expr.evaluate(null, bindings), (e) => {
          ok(e === caught[0], `${what}: the same object`);
          equal(e.code, code, what);
        });
        caught.length = 0;
        const { error } = expr.evaluateWithAudit(null, bindings);
        equal([error.code, error.start], [code, source.indexOf(others < 8 ? failing : "$again")], `${what}, audited`);
      }
    }
  }],

  ["evaluate throws the exception of the level that stopped it (0.41 #15)", (j) => {
    // `$distinct` reads the level below `v` in case it tells the items apart, and goes past the
    // one that throws: that exception was the one thrown for the level that then failed.
    const failing = (text) => ({ toJSON() { throw new Error(text); } });
    const items = Array.from({ length: 40 }, (_, i) => ({ t: 1, v: { n: i } }));
    items.splice(3, 0, { t: 2, v: { x: failing("past") } });
    const groups = Array.from({ length: 5 }, (_, i) => ({ items: items.slice(i * 10, i * 10 + 10) }));
    const distinct = "$count($distinct(groups.items))";
    equal(new j.Expression(distinct).evaluate({ groups }), 41, "it does not fail");
    const seen = [];
    const f = (g) => { try { return g(); } catch (e) { seen.push(e); throw e; } };
    for (const source of [`${distinct} + $count(c.d)`, `${distinct} + $f(function() { $count(c.d) })`]) {
      const expr = new j.Expression(source);
      throws(() => expr.evaluate({ groups, c: { d: failing("last") } }, { f }), (e) => equal(e.message, "last", source));
      // One that jlens refuses throws nothing: a JlensError.
      let deep = [];
      for (let i = 0; i < 1010; i++) deep = [deep];
      const refused = source.replace("c.d", "$string(c.d)");
      throws(() => new j.Expression(refused).evaluate({ groups, c: { d: deep } }, { f }), (e) => {
        equal([e.name, e.code], ["JlensError", "U1004"], refused);
      });
    }
    equal(seen.map((e) => e.code ?? e.message), ["last", "U1004"], "what the host function was given");
  }],

  ["arguments of host functions are the values that JSON has (0.41 #15)", (j) => {
    // They passed through JSON text, and are written as `evaluate` writes its result.
    const values = [
      0, -0, 1.5, -1e300, 5e-324, 2 ** 53, "", "a", "é\u{1F600}\u0000\"\\", "x".repeat(2 ** 20 + 1), true, false, null,
      [], {}, [[], {}], [1, "a", null, true, [2, { b: [] }]], { a: { b: [1, { c: null }] }, "": 0, "é": 1 },
      JSON.parse('{"__proto__": {"a": 1}, "b": {"__proto__": 2}}'), Array.from({ length: 5000 }, (_, i) => ({ id: i, name: `n${i % 7}` })),
    ];
    let got;
    const f = (...args) => { got = args; return args[0]; };
    const g = (step) => { got = [step()]; return got[0]; };
    for (const value of values) {
      const text = JSON.stringify(value);
      for (const [source, input, bindings] of [
        ["$f($$.v, 1)", { v: value }, { f }], ["$f($v, 1)", undefined, { f, v: value }], ["$g(function() { $v })", undefined, { g, v: value }],
      ]) {
        const result = new j.Expression(source).evaluate(input, bindings);
        const what = `${source} of ${text.slice(0, 40)}`;
        equal(JSON.stringify(got[0]), text, what);
        ok(!Object.is(got[0], -0), "-0 is written 0, as in JSON");
        equal(JSON.stringify(result), text, `${what}: the result`);
        if (source.startsWith("$f")) equal(got.slice(1), [1], `${what}: the argument after it`);
      }
    }
    new j.Expression("$f(nope, 1, nope)").evaluate(undefined, { f });
    ok(got.length === 3 && got[0] === undefined && got[1] === 1 && got[2] === undefined, "undefined arguments");
    ok(Object.getPrototypeOf(values.at(-2)) === Object.prototype, "the prototype");
    // What a host function does to its argument changes neither the input nor a binding.
    const input = { list: [1, 2] };
    const push = (list) => { list.push(3); return list.length; };
    equal(new j.Expression("[$push(list), $push(list), $push($v), $count($v)]").evaluate(input, { push, v: [1] }), [3, 3, 2, 1], "copies");
    equal(input, { list: [1, 2] }, "the input");
    // Together they are within the size of a result, counted as they are written.
    const twice = new j.Expression("$f($pad('', 600000, 'x'), $pad('', 600000, 'x'))");
    equal(twice.evaluate(undefined, { f: (a, b) => a.length + b.length }), 1200000, "within the size");
    throws(() => twice.evaluate(undefined, { f }, { maxResultSize: 1000000 }), (e) => equal([e.name, e.code], ["JlensError", "U1001"]));
  }],

  ["host functions call the functions they receive", (j) => {
    const bindings = {
      apply: (f, ...args) => f(...args),
      shape: (f) => [typeof f, f.length, f.arity],
      safe: (f) => { try { return f(); } catch (e) { return e.code; } },
      give: (f) => f(() => 1, [2]),
      add: (a, b) => a + b,
    };
    const ev = (src, more, options) => new j.Expression(src).evaluate(null, { ...bindings, ...more }, options);
    equal(ev("$apply(function($x, $y) { $x + $y }, 1, 2)"), 3, "a lambda");
    equal(ev("$apply($uppercase, 'a')"), "A", "a built-in function");
    equal(ev("$apply($substring(?, 1), 'abc')"), "bc", "a partial application");
    equal(ev("$apply($uppercase ~> $trim, ' a ')"), "A", "a chain");
    equal(ev("$apply($add, 1, 2)"), 3, "a host function");
    equal(ev("($n := 5; $apply(function() { $n + 1 }))"), 6, "a closure");
    equal(ev("$shape(function($a, $b) { 0 })"), ["function", 0, 2], "length 0 and arity");
    equal(ev("$apply($string)"), "null", "the context is null");
    equal(ev("$give(function($f, $a) { {'f': $type($f), 'a': $a} })"), { a: [2] }, "a JavaScript function becomes undefined");
    equal(ev("$apply(function() { $uppercase })"), undefined, "a function result is undefined");
    const twice = new j.Expression("$twice(function($n) { $n * 3 }, 2)");
    twice.registerFunction("twice", (f, x) => f(f(x)), "<fx:x>");
    equal(twice.evaluate(), 18, "with a signature");
    // Errors are thrown with their codes; the host function may catch them or let them through.
    equal(ev("$safe(function() { $error('no') })"), "D3137", "caught");
    throws(() => ev("$apply(function() { $error('no') })"), (e) => {
      equal([e.name, e.code, e.message], ["JlensError", "D3137", "no"]);
    });
    const audited = new j.Expression("$apply(function() { 1 + 'a' })").evaluateWithAudit(null, bindings);
    equal([audited.error.code, audited.error.position], ["T2002", 23], "audited, at the error's position");
    const failing = new Error("down");
    throws(() => ev("$apply($rate)", { rate: () => { throw failing; } }), (e) => ok(e === failing, "a host exception"));
    const deep = "($f := function($n) { $apply($f, $n + 1) }; $f(0))";
    throws(() => ev(deep, {}, { maxDepth: 50 }), (e) => equal(e.code, "D1011"));
    // Called after the host function returned, it throws U1005.
    let kept;
    equal(ev("$keep(function($x) { $x + 1 })", { keep: (f) => { kept = f; return f(1); } }), 2, "kept");
    throws(() => kept(1), (e) => equal([e.name, e.code, e.token], ["JlensError", "U1005", "keep"]));
    // Called again while it runs, through another host function: an error, not a crash.
    let stash;
    const reentry = { outer: (f) => { stash = f; return f(); }, inner: () => stash() };
    throws(() => ev("$outer(function() { $inner() })", reentry), (e) => equal(e.code, "U1001"));
    equal(ev("$apply($add, 2, 3)"), 5, "still usable");
  }],

  ["lone surrogates next to each other read as themselves (0.38 #8)", (j) => {
    const all = new j.Expression("$");
    // Each becomes U+FFFD, as in a string alone; they merged, shifting the level's other strings.
    equal(all.evaluate(["\uD800", "\uDC00", "hello"]), ["�", "�", "hello"]);
    equal(all.evaluate({ "\uDC00k": "\uD800", other: "hello" }), { "�k": "�", other: "hello" });
    const long = Array.from({ length: 17 }, (_, i) => ({ a: i === 0 ? "\uD800" : "x", b: "\uDC00" }));
    equal(new j.Expression("$.[a, b]").evaluate(long)[0] + "", "�,�", "held fields");
  }],

  ["a key with a lone surrogate reads alike, alone or whole (0.39 #24)", (j) => {
    // The lookup of `"�"` alone missed `"\uD800"`, which a level read whole has as `"�"`.
    const input = { "\uD800": 1, a: { "\uDC00": 2 } };
    equal(new j.Expression("`�`").evaluate(input), 1, "alone");
    equal(new j.Expression("[`�`, $keys($)]").evaluate(input), [1, "�", "a"], "then whole");
    equal(new j.Expression("a.`�`").evaluate(input), 2, "nested");
    // Read with a plan: the fields the expression reads are held with their object.
    const long = Array.from({ length: 17 }, () => ({ "\uD800": 1, b: 2 }));
    equal(new j.Expression("$.`�`").evaluate(long), Array(17).fill(1), "held");
  }],

  ["a level read whole calls no toJSON a second time (0.38 #8)", (j) => {
    const items = Array.from({ length: 17 }, (_, i) => i);
    items.toJSON = () => undefined;
    const fields = Object.fromEntries(items.map((i) => [`k${i}`, i]));
    fields.toJSON = () => ({ other: true });
    const all = new j.Expression("$");
    // JSON.stringify calls the toJSON of the value only, not of what it returns.
    const plain = Array.from(items);
    equal(all.evaluate({ toJSON: () => items }), plain, "array");
    equal(all.evaluate({ toJSON: () => fields }), JSON.parse(JSON.stringify({ ...fields, toJSON: undefined })));
    equal(new j.Expression("$[0]").evaluate([{ toJSON: () => items }]), plain, "item");
  }],

  ["more than 16 items read lazily, as 16 are (0.38 #8)", (j) => {
    const expr = new j.Expression("items[ok].bad");
    for (const length of [16, 17]) {
      const items = Array.from({ length }, () => ({ ok: false, bad: 1n }));
      equal(expr.evaluate({ items }), undefined, `${length} items`);
      items[length - 1].ok = true;
      throws(() => expr.evaluate({ items }), (e) => ok(e instanceof TypeError, "a BigInt read"));
    }
    // A field that throws is read when the expression reads it, not before.
    const getters = (hit) =>
      Array.from({ length: 17 }, (_, i) => ({ ok: i === hit, get bad() { throw new Error("bad"); } }));
    equal(expr.evaluate({ items: getters(-1) }), undefined, "getters not read");
    throws(() => expr.evaluate({ items: getters(3) }), (e) => equal(e.message, "bad"));
  }],

  ["a Document where a value is expected reads as the document (0.38 #8)", (j) => {
    const doc = j.Document.fromJson('{"a": 1, "b": [2, 3]}');
    equal(new j.Expression("$").evaluate(doc), { a: 1, b: [2, 3] }, "input");
    equal(new j.Expression("a").evaluate(doc), 1, "a field");
    equal(new j.Expression("$d.b[1]").evaluate(null, { d: doc }), 3, "a binding");
    equal(new j.Expression("b").evaluateWithAudit(doc).result, [2, 3], "an audit");
    equal(new j.Expression("$").evaluateDocument(new j.Document(doc)), { a: 1, b: [2, 3] }, "a document");
    equal(JSON.stringify(doc), '{"a":1,"b":[2,3]}', "JSON.stringify");
    doc.free();
  }],

  ["registerFunction checks its function and is safe inside evaluate (0.38 #8)", (j) => {
    const expr = new j.Expression("$f()");
    throws(() => expr.registerFunction("f", 123), (e) => ok(e instanceof TypeError, "not a function"));
    expr.registerFunction("f", () => {
      expr.registerFunction("f", () => 2);
      return 1;
    });
    equal(expr.evaluate(), 1, "the function of the call");
    equal(expr.evaluate(), 2, "registered during it");
  }],

  ["exceptions while bindings and errors are read leave the expression usable (0.38 #8)", (j) => {
    const expr = new j.Expression("$f() + a");
    const stays = (what) => {
      expr.registerFunction("f", () => 1);
      equal(expr.evaluate({ a: 1 }), 2, `${what}: still usable`);
    };
    const thrown = new Error("entries");
    const proxy = new Proxy({}, { ownKeys() { throw thrown; } });
    throws(() => expr.evaluate(null, proxy), (e) => ok(e === thrown, "rethrown"));
    stays("a Proxy's keys");
    const f = () => 1;
    Object.defineProperty(f, "length", { get() { throw new Error("length"); } });
    throws(() => expr.evaluate(null, { f }), (e) => equal(e.message, "length"));
    stays("a function's length");
    class Opaque extends Error { get message() { throw new Error("message"); } }
    const opaque = new Opaque();
    throws(() => expr.evaluate({ get a() { throw opaque; } }), (e) => ok(e === opaque, "rethrown"));
    stays("an error's message");
  }],

  ["an option getter that evaluates keeps the call's limits (0.38 #8)", (j) => {
    const options = { maxSteps: 5, get seed() { new j.Expression("1").evaluate(null, null, {}); return 1; } };
    throws(() => new j.Expression("$sum([1..1000])").evaluate(null, null, options), (e) => equal(e.code, "U1006"));
  }],

  ["a Date is told for now alone, without reading Symbol.toStringTag (0.38 #25)", (j) => {
    const type = (what) => (e) => ok(e instanceof TypeError && e.message.includes(what), e.message);
    // A getter of the tag that evaluated erased the limits written before it.
    const date = new Date(0);
    Object.defineProperty(date, Symbol.toStringTag, {
      get() { new j.Expression("1").evaluate(null, null, {}); return "Date"; },
    });
    const sum = new j.Expression("$sum([1..1000])");
    throws(() => sum.evaluate(null, null, { maxSteps: 5, now: date }), (e) => equal(e.code, "U1006"));
    // Only `now` takes a Date, and an object tagged "Date" is none (V8's TypeError came through).
    const one = new j.Expression("1");
    throws(() => one.evaluate(null, null, { timeout: { [Symbol.toStringTag]: "Date" } }), type("timeout"));
    throws(() => one.evaluate(null, null, { timeout: new Date(5) }), type("timeout"));
    throws(() => one.evaluate(null, null, { now: { [Symbol.toStringTag]: "Date" } }), type("now"));
    const clock = new j.Expression("$millis()");
    class Day extends Date {}
    equal(clock.evaluate(null, null, { now: new Day(86400000) }), 86400000, "a subclass of Date");
    // Within 8.64e15 ms of 1970, as a JavaScript date, and as in Java.
    for (const now of [8.64e15, -8.64e15]) {
      equal(clock.evaluate(null, null, { now }), now, `${now}`);
      throws(() => clock.evaluate(null, null, { now: now + Math.sign(now) }), type("now"));
    }
  }],

  ["a value that fails to convert is described without running its getters (0.38 #25)", (j) => {
    const type = (what) => (e) => ok(e instanceof TypeError && e.message.includes(what), e.message);
    // Its message was formatted with Debug, which ran the getter, or walked the circular array,
    // with no catch: the exception went through the module, leaving its frame for good.
    class Opaque extends Error { get message() { throw new Error("message"); } }
    const circular = [];
    circular.push(circular);
    const expr = new j.Expression("$x");
    const host = new j.Expression("$f()");
    for (const thrown of [new Opaque(), circular]) {
      const value = { toJSON() { throw thrown; } };
      throws(() => expr.evaluate(null, { x: value }), type("binding x"));
      throws(() => host.evaluate(null, { f: () => value }), type("the result of $f"));
      throws(() => expr.evaluateWithAudit(value), type("input"));
      throws(() => new j.Document(value), type("the document"));
    }
    equal(host.evaluate(null, { f: () => 1 }), 1, "still usable");
  }],

  ["a level whose JSON.stringify gives no text is read value by value (0.38 #25)", (j) => {
    // A getter of toJSON that gives a function the third time it is read, when JSON.stringify
    // reads it, which then gives undefined: the text was indexed as an array, and threw.
    const fields = {};
    for (let i = 0; i < 17; i++) fields[`k${i}`] = i;
    let reads = 0;
    Object.defineProperty(fields, "toJSON", { get: () => (++reads === 3 ? () => undefined : undefined) });
    equal(new j.Expression("$sum(*)").evaluate(fields), 136);
    equal(reads, 3, "the reads of toJSON");
  }],

  ["bindings, host results and audits read 1,000 levels, and a lone surrogate as U+FFFD (0.38 #25)", (j) => {
    const nested = (n) => {
      let v = 1;
      for (let i = 0; i < n; i++) v = [v];
      return v;
    };
    const deep = nested(1000);
    const expr = new j.Expression("$x");
    const host = new j.Expression("$f()");
    equal(expr.evaluate(null, { x: deep }), deep, "a binding");
    equal(host.evaluate(null, { f: () => deep }), deep, "a host result");
    equal(new j.Expression("$").evaluateWithAudit(deep).result, deep, "an audit");
    equal(new j.Expression("$count($x)").evaluate(null, { x: nested(200) }), 1, "200 levels failed at 128");
    throws(() => expr.evaluate(null, { x: nested(1001) }), (e) => ok(e instanceof TypeError, e.message));
    // A lone surrogate is U+FFFD, as in the input; a pair, and an escaped backslash before a
    // "u", stay as they are.
    const text = ["\uD800", "a\uDC00b", "\uD800😀", "\\ud800", "\\\uD800"];
    const fixed = ["�", "a�b", "�😀", "\\ud800", "\\�"];
    equal(new j.Expression("$").evaluate(text), fixed, "the input");
    equal(expr.evaluate(null, { x: text }), fixed, "a binding");
    equal(host.evaluate(null, { f: () => text }), fixed, "a host result");
    equal(new j.Expression("$").evaluateWithAudit(text).result, fixed, "an audit");
    equal(new j.Expression("$").evaluateDocument(new j.Document(text)), fixed, "a document");
    equal(new j.Expression("$keys($x)").evaluate(null, { x: { "\uDFFF": 1 } }), "�", "a key");
  }],

  ["a host function's length is a finite arity, and $f(?) within maxArrayLength (0.38 #33)", (j) => {
    // A length of Infinity trapped in $f(?), and left the expression borrowed.
    const f = (x) => x;
    Object.defineProperty(f, "length", { value: Infinity });
    const expr = new j.Expression("$f(?)(5)");
    // Called with 65,535 arguments, for which a worker of Chrome's has no room on its stack.
    const called = outcome(() => expr.evaluate(null, { f }));
    ok(called === 5 || (/^RangeError/.test(called) && !pageStack()), called);
    throws(() => expr.evaluate(null, { f }, { maxArrayLength: 10 }), (e) => equal(e.code, "U1001"));
    Object.defineProperty(f, "length", { value: NaN });
    // An arity of 0, whose partial application passes its argument all the same (0.39 #42).
    equal(expr.evaluate(null, { f }), 5, "NaN is 0");
    expr.free();
  }],

  ["an array's length is read once, as JSON.stringify reads it (0.38 #33)", (j) => {
    const lengthy = (items, length) =>
      new Proxy(items, { get: (t, p, r) => (p === "length" ? length : Reflect.get(t, p, r)) });
    // A length that is not whole is cut, as ToLength does (2.5 gave [10]), and an array is never
    // read as an object (17.5 gave [7, 7], and `$.(a + b)` threw).
    equal(new j.Expression("$").evaluate(lengthy([10, 20, 30], 2.5)), [10, 20], "2.5");
    const objects = Array.from({ length: 18 }, () => ({ a: 7, b: 7 }));
    equal(new j.Expression("a").evaluate(lengthy(objects, 17.5)), Array(17).fill(7), "17.5");
    equal(new j.Expression("$sum($.(a + b))").evaluate(lengthy(objects, 17.5)), 238, "a + b");
    equal(new j.Expression("$").evaluate(lengthy([1, 2], "1")), [1], "a string");
    equal(new j.Expression("$").evaluate(lengthy([1, 2], -1)), [], "below 0");
    // A length that cannot be a number throws inside the helper (a Symbol threw through the
    // module, and the expression could no longer be freed).
    const expr = new j.Expression("$[0] + $f()");
    for (const length of [Symbol("x"), 1n, { valueOf() { throw new RangeError("length"); } }]) {
      throws(() => expr.evaluate(lengthy([1, 2], length), { f: () => 1 }), (e) => ok(e instanceof TypeError || e instanceof RangeError, e.message));
      equal(expr.evaluate([1, 2], { f: () => 1 }), 2, "still usable");
    }
    expr.free();
    // Read once by each read of the array.
    let reads = 0;
    const counted = lengthy([1, 2, 3], { valueOf: () => (++reads, 3) });
    equal(new j.Expression("$").evaluate(counted), [1, 2, 3]);
    equal(reads, 1, "the reads of the length");
  }],

  ["evaluateJson reads what a binding hiding a built-in reads (0.38 #8)", (j) => {
    const expr = new j.Expression("$count(a)");
    const bindings = { count: (x) => x.b };
    equal(expr.evaluate({ a: { b: 42 } }, bindings), 42, "evaluate");
    equal(expr.evaluateJson('{"a": {"b": 42}}', bindings), "42", "evaluateJson");
  }],

  ["a host function's error keeps its message in the audit (0.38 #8)", (j) => {
    const inner = new j.Expression("1 + 'a'");
    const host = new j.Expression("$sub()").evaluateWithAudit(null, { sub: () => inner.evaluate() });
    const message = 'The right side of the "+" operator must evaluate to a number';
    equal([host.error.code, host.error.message], ["T2002", message]);
    equal(host.audit.header.error.message, message, "audit");
  }],

  ["invalid arguments are TypeErrors", (j) => {
    const expr = new j.Expression("$x");
    throws(() => expr.evaluate(null, [1]), (e) => ok(e instanceof TypeError, "bindings array"));
    throws(() => expr.evaluate(null, () => 1), (e) => ok(e instanceof TypeError, "bindings function"));
    throws(() => expr.evaluate(null, null, { timeout: "soon" }), (e) => ok(e instanceof TypeError, "timeout"));
    throws(() => expr.evaluate(null, null, { maxResultSize: -1 }), (e) => ok(e instanceof TypeError, "size"));
    throws(() => expr.evaluate(null, null, { maxBacktrackStack: -1 }), (e) => ok(e instanceof TypeError, "stack"));
    throws(() => expr.evaluate(null, null, { now: "yesterday" }), (e) => ok(e instanceof TypeError, "now"));
    throws(() => expr.evaluate(null, null, { seed: 1.5 }), (e) => ok(e instanceof TypeError, "seed"));
    throws(
      () => expr.evaluateWithAudit(null, null, { level: "everything" }),
      (e) => ok(e instanceof TypeError, "level"),
    );
  }],

  ["options are read from the object, not through JSON", (j) => {
    const expr = new j.Expression("[1..50].($ * 2)");
    const steps = (e) => equal(e.code, "U1006");
    const type = (what) => (e) => ok(e instanceof TypeError, what);
    // undefined and null mean the default, for the options and for each option.
    for (const options of [undefined, null, {}, { maxSteps: undefined }, { maxSteps: null, now: null }]) {
      equal(expr.evaluate(null, null, options).length, 50, JSON.stringify(options));
    }
    equal(expr.evaluateJson("null", null, null), JSON.stringify(expr.evaluate()), "evaluateJson");
    equal(expr.evaluateDocument(new j.Document(null), null, null).length, 50, "evaluateDocument");
    equal(expr.evaluateWithAudit(null, null, null).result.length, 50, "evaluateWithAudit");
    // Only objects: not a number, a string, an array, a function or a boxed number.
    for (const options of [5, "x", [], () => {}]) {
      throws(() => expr.evaluate(null, null, options), type(typeof options));
    }
    throws(() => expr.evaluate(null, null, { maxSteps: new Number(5) }), type("boxed number"));
    // NaN and Infinity are not numbers of milliseconds, counts or seeds (JSON.stringify made them
    // null, the default); -0 is 0.
    for (const key of ["timeout", "maxSteps", "maxDepth", "maxResultSize", "maxBacktrackStack", "now", "seed"]) {
      for (const n of [NaN, Infinity, -Infinity]) {
        throws(() => expr.evaluate(null, null, { [key]: n }), type(`${key}: ${n}`));
      }
    }
    throws(() => expr.evaluate(null, null, { maxSteps: -0 }), steps);
    // A timeout too long for the clock never expires; a count beyond the address space limits
    // nothing more.
    equal(expr.evaluate(null, null, { timeout: 1e300 }).length, 50, "timeout 1e300");
    equal(expr.evaluate(null, null, { maxDepth: 2 ** 40, maxArrayLength: 2 ** 53 }).length, 50, "large counts");
    // A Date gives its time; an invalid Date is an error (JSON.stringify made it null).
    const clock = new j.Expression("$millis()");
    equal(clock.evaluate(null, null, { now: new Date(86400000) }), 86400000, "Date");
    throws(() => clock.evaluate(null, null, { now: new Date("never") }), type("invalid Date"));
    throws(() => clock.evaluate(null, null, { now: 1.5 }), type("fractional now"));
    throws(() => clock.evaluate(null, null, { seed: 7, now: "x" }), (e) => ok(e.message.includes("now"), e.message));
    // toJSON is not called, on the options or on an option.
    equal(expr.evaluate(null, null, { toJSON: () => ({ maxSteps: 1 }) }).length, 50, "toJSON of the options");
    throws(() => expr.evaluate(null, null, { maxSteps: { toJSON: () => 1 } }), type("toJSON of an option"));
    // Each option is read once, as a property: getters and inherited properties included.
    let reads = 0;
    throws(() => expr.evaluate(null, null, { get maxSteps() { reads++; return 1; } }), steps);
    equal(reads, 1, "a getter is called once");
    throws(() => expr.evaluate(null, null, Object.create({ maxSteps: 1 })), steps);
    const failing = new Error("getter");
    throws(() => expr.evaluate(null, null, { get timeout() { throw failing; } }), (e) => ok(e === failing, "rethrown"));
    // Other properties are not read: a cycle among them is no error.
    const cyclic = { maxSteps: 1000, tag: {} };
    cyclic.tag.self = cyclic;
    equal(expr.evaluate(null, null, cyclic).length, 50, "a cycle");
    // The audit options are read the same way.
    const audited = expr.evaluateWithAudit(null, null, Object.create({ level: "full", maxSteps: 1 }));
    equal([audited.audit.header.level, audited.error.code], ["full", "U1006"], "audit options");
  }],

  ["evaluateWithAudit", (j) => {
    const expr = new j.Expression(rule);
    const audit = expr.evaluateWithAudit(order, { minimum: 60000 });
    equal(audit.result, false, "result");
    equal(audit.error, undefined, "error");
    equal(audit.audit.header.level, "decisions", "level");
    equal(audit.audit.header.result, false, "header result");
    ok(audit.audit.root, "a root node");
    const failed = audit.explanation.lines.filter((l) => l.passed === false).map((l) => l.text);
    ok(failed.some((t) => t.startsWith("Minimum total")), `failed checks: ${failed}`);
    ok(audit.explanationText.startsWith("result: false"), audit.explanationText);
    ok(audit.explanationText.includes("✘ Minimum total"), audit.explanationText);

    const full = expr.evaluateWithAudit(order, { minimum: 1 }, { level: "full", limits: { maxNodes: 5 } });
    equal(full.result, true, "full result");
    equal([full.audit.nodeCount, full.audit.truncated], [5, true], "limits");
    const count = (n) => 1 + (n.children || []).reduce((sum, c) => sum + count(c), 0);
    equal(count(full.audit.root), 5, "the tree holds the nodes it counts");

    // A filter's statistics carry its predicate's @id, its source no comments (0.40 #24).
    const tagged = new j.Expression('$exists(items[/** @label "dear" @id "prdd:1" */ (price > 2)])')
      .evaluateWithAudit({ items: [{ price: 1 }, { price: 3 }] });
    const filters = [];
    const walk = (n) => { filters.push(...(n.filters || [])); (n.children || []).forEach(walk); };
    walk(tagged.audit.root);
    equal(filters.length, 1, "one filter");
    equal([filters[0].label, filters[0].checkId, filters[0].source], ["dear", "prdd:1", "(price > 2)"], "filter id");
    equal([filters[0].tested, filters[0].passed], [2, 1], "filter statistics");

    const failing = new j.Expression("$x.y + 1").evaluateWithAudit(undefined, { x: { y: "a" } });
    equal(failing.error.code, "T2001", "reported error");
    equal(failing.result, undefined, "no result");
  }],

  ["an audit tells null from undefined, and is bounded as a whole (0.41 #18)", (j) => {
    const audited = (source, input, options) => new j.Expression(source).evaluateWithAudit(input, null, options);
    for (const [source, undefinedOperands, shown] of [
      ["a = null", [false, false], "null = null"],
      ["b = null", [true, false], "undefined = null"],
      ["b = c", [true, true], "undefined = undefined"],
      ["1 = 2", undefined, "1 = 2"],
    ]) {
      const { audit, explanationText } = audited(source, { a: null });
      equal(audit.root.undefinedOperands, undefinedOperands, source);
      if (undefinedOperands) equal(audit.root.operands, [null, null], source);
      ok(explanationText.includes(`(${shown})`), explanationText);
    }
    const parts = ["audit", "explanationText", "explanation"];
    equal(Object.keys(audited("a", { a: null })), ["result", ...parts], "a result of null");
    equal(Object.keys(audited("b", { a: null })), parts, "an undefined result");
    equal(Object.keys(audited("a + 1", { a: "x" })), ["error", ...parts], "an error");
    // A filter of a field that is not there tests nothing: it told of one item, rejected.
    equal(audited("b[c > 1]", {}).audit.root.filters.map((f) => [f.tested, f.passed, f.rejected]), [[0, 0, undefined]], "a filter");

    // 20 KB compared 1,000 times are 20 MB of the tree's values, of which it keeps 8 MiB.
    const rows = Array.from({ length: 10 }, (_, id) => ({ id, texts: Array(10).fill("x".repeat(200)) }));
    const compared = "$count($map([1..1000], function($i) { $$.rows = $i }))";
    for (const [limits, most] of [[undefined, 9e6], [{ maxCaptured: 1e5 }, 2e6]]) {
      const { result, audit } = audited(compared, { rows }, { limits });
      const written = JSON.stringify(audit).length;
      equal([result, audit.truncated], [1000, true], "bounded");
      ok(written < most, `${written} characters under ${JSON.stringify(limits)}`);
    }
    // The header has a long result whole, and the explanation its first 8 MiB.
    const long = audited("$pad('', 5000000, 'é')");
    equal([long.result.length, long.audit.header.result === long.result], [5e6, true], "the result");
    equal([long.explanation.result.length, long.explanation.result.at(-1)], [(8 << 20) / 2 + 1, "…"], "its text");
    ok(long.explanationText.length < 4.3e6, `${long.explanationText.length} characters`);
  }],

  ["audit spans are UTF-16 offsets", (j) => {
    const audit = new j.Expression("'𝄞' = 'x' or /** @label \"B\" */ $b").evaluateWithAudit(undefined, { b: true });
    const spans = [];
    const walk = (n) => { spans.push([n.source, n.span.start, n.span.end]); (n.children || []).forEach(walk); };
    walk(audit.audit.root);
    const eq = spans.find(([s]) => s === "'𝄞' = 'x'");
    equal(eq.slice(1), [0, 10], "span of the comparison");
    // A captured value's own `span` and `range` fields are data, left as they are.
    const value = { span: { start: 4, end: 9 }, range: { start: 9, end: 9 } };
    const full = new j.Expression("($e := 'é'; $x)").evaluateWithAudit(undefined, { x: value }, { level: "full" });
    const outputs = [];
    const collect = (n) => { if (n.source === "$x") outputs.push(n.output); (n.children || []).forEach(collect); };
    collect(full.audit.root);
    equal(outputs, [value], "captured value");
  }],

  ["ast and parseRecover", (j) => {
    const ast = new j.Expression("a[b > 1]").ast();
    equal([ast.type, ast.steps[0].name], ["path", "a"]);
    const parsed = j.parseRecover("é.(a + ");
    equal(parsed.diagnostics.map((d) => [d.severity, d.code]), [["error", "S0203"], ["error", "S0207"]]);
    equal(parsed.diagnostics[0].span.start, 7, "UTF-16 span");
    ok(parsed.ast, "a partial tree");
  }],

  ["builtins", (j) => {
    const expr = new j.Expression("($f := $max; $map(items, $string) ~> $f())");
    equal(expr.builtins(), ["map", "max", "string"], "named, aliased");
    expr.free();
    equal(new j.Expression("sum(a) & $x").builtins(), [], "none");
  }],
  ["reads and unionReads", (j) => {
    const expr = new j.Expression("$sum(items[type = $kind].(unitPrice * quantity))");
    equal(expr.reads(), {
      input: { items: { quantity: true, type: true, unitPrice: true } },
      bindings: { kind: true },
    });
    // A function the analysis does not know may read the context of its call: the whole input.
    const priced = new j.Expression("price * $rate(country)");
    equal(priced.reads().input, true, "unknown function");
    // A JavaScript function cannot: given the bindings, the call reads only its arguments.
    equal(priced.reads({ rate: () => 0.1 }).input, { country: true, price: true }, "binding");
    // Even when a binding the analysis does not know is used as a value.
    equal(new j.Expression("$rate(country) + $kind").reads({ rate: () => 0.1 }), {
      input: { country: true },
      bindings: { kind: true, rate: true },
    }, "escaped binding");
    priced.registerFunction("rate", () => 0.1);
    equal(priced.reads().input, { country: true, price: true }, "registered");
    // A variable that only an operator uses is no function that the call may reach (0.41 #3).
    const net = "$net := function($p) { $p * 2 }";
    equal(new j.Expression(`(${net}; $net(price) * $rate)`).reads().input, { price: true }, "a call beside a variable");
    // One put in an object may be, unless the bindings tell the functions.
    const put = new j.Expression(`(${net}; $by := {"net": $net, "in": $currency}; ($by.net)(price))`);
    put.registerFunction("other", () => 1);
    for (const none of [undefined, null]) equal(put.reads(none).input, true, "maybe a function");
    equal(put.reads({ currency: "BRL" }).input, { price: true }, "a value");
    equal(put.reads({}).input, { price: true }, "no function");
    equal(new j.Expression("$eval(rule)").reads().everyBinding, true, "everyBinding");

    const union = j.unionReads([
      new j.Expression("a.b + $x.y").reads(),
      new j.Expression("$count(c) + $exists(a)").reads(),
    ]);
    equal(union, { input: { a: { b: true }, c: {} }, bindings: { x: { y: true } } });
    equal(j.unionReads([{ input: { a: { b: true } }, bindings: {} }, { input: true }]).input, true);
    equal(j.unionReads([]), { bindings: {} }, "empty union");
    // The names the expression binds wherever it reads them (0.40 #76), and those of a union.
    const unknown = ({ bindings, locals = [] }) =>
      Object.keys(bindings).filter((name) => name !== "rate" && !locals.includes(name));
    const inside = new j.Expression("orders.items@$o{$o.id: $sum($o.price) * $rate}").reads();
    const outside = new j.Expression("(orders.items@$o.sku; $o.id)").reads();
    equal([Object.keys(inside.bindings), inside.locals], [["o", "rate"], ["o"]], "a label");
    equal([unknown(inside), unknown(outside)], [[], ["o"]], "a label read out of its path");
    equal(j.unionReads([inside, inside]).locals, ["o"], "local to both");
    equal(unknown(j.unionReads([inside, outside])), ["o"], "local to one");
    // An array was taken for the members of a `Reads` in their order (0.40 #62).
    for (const bad of [
      {},
      [{ input: false }],
      [{ inputs: true }],
      [{ locals: "o" }],
      [[true, { x: true }, true]],
      [[]],
    ]) {
      throws(() => j.unionReads(bad), (e) => ok(e instanceof TypeError, "a TypeError"));
    }
  }],

  ["unionRead", (j) => {
    // One value, the input of one expression and the variable $doc of another.
    const read = j.unionRead([
      new j.Expression("a.b").reads().input,
      new j.Expression("$count($doc.c)").reads().bindings.doc,
    ]);
    equal(read, { a: { b: true }, c: {} });
    equal(j.unionRead([{ a: true }, true]), true, "whole");
    equal(j.unionRead([]), {}, "empty union");
    for (const bad of [{}, [false], [{ a: 1 }], [null]]) {
      throws(() => j.unionRead(bad), (e) => ok(e instanceof TypeError, "a TypeError"));
    }
  }],

  ["inferSchema with overrides", (j) => {
    const schema = j.inferSchema([order], {
      "items[].type": { description: "Product category", enum: ["apparel", "electronic", "toy"] },
    });
    equal(schema.type, "object", "type");
    const type = schema.properties.items.items.properties.type;
    equal([type.description, type.enum], ["Product category", ["apparel", "electronic", "toy"]]);
    // Paths missing from the samples are declared.
    const declared = j.inferSchema([order], { "customer.country": { type: ["string"] } });
    equal(declared.properties.customer.properties.country.type, "string", "declared field");
    // `type` is one name or a list, as in JSON Schema, written in the order of the schema.
    const typed = j.inferSchema([order], {
      "items[].tax": { type: "integer" },
      "items[].code": { type: ["string", "null"] },
    });
    const line = typed.properties.items.items.properties;
    equal([line.tax.type, line.code.type], ["integer", ["null", "string"]], "type name or list");
    throws(() => j.inferSchema([order], { "items[].type": { colour: "x" } }), (e) => {
      ok(e instanceof TypeError, "TypeError");
      ok(e.message.includes("colour"), e.message);
    });
    throws(() => j.inferSchema(order), (e) => ok(e instanceof TypeError, "not an array"));
    // An override is a fragment of JSON Schema (0.40 #16): the schema written says what it says,
    // an application's own `x-` keywords among them; the names of before 0.40 are refused with
    // the keyword that replaced them, and the `x-jlens-` keywords an override does not take.
    const named = j.inferSchema([order], {
      "items[].type": { title: "Category", "x-jlens-domain": "categories", "x-acme-id": 17 },
      "number": { "x-jlens-hidden": true },
    });
    const category = named.properties.items.items.properties.type;
    equal([category.title, category["x-jlens-domain"], category["x-acme-id"]],
      ["Category", "categories", 17], "JSON Schema's keywords");
    equal(named.properties.number["x-jlens-hidden"], true, "hidden");
    for (const [old, now] of [["label", "title"], ["hidden", "x-jlens-hidden"], ["domain", "x-jlens-domain"]]) {
      throws(() => j.inferSchema([order], { number: { [old]: "x" } }), (e) => {
        ok(e instanceof TypeError && e.message.includes(`\`${now}\``), e.message);
      });
    }
    throws(() => j.inferSchema([order], { number: { "x-jlens-hiden": true } }), (e) => {
      ok(e instanceof TypeError && e.message.includes("x-jlens-hiden"), e.message);
    });
    // A path takes at most 64 steps, the levels the language service reads of a schema: a
    // longer one gave a schema it refused (0.40 #62), or shapes deeper than the stack walked (a
    // RangeError; 0.39 #20).
    const deepPath = (steps) => "a.".repeat(steps - 1) + "a";
    const written = j.inferSchema([{}], { [deepPath(64)]: { description: "deep" } });
    let deepest = written;
    for (let i = 0; i < 64; i++) deepest = deepest.properties.a;
    equal(deepest.description, "deep", "64 steps");
    equal(new j.LanguageService({ schema: written }).fields().at(-1).description, "deep", "read back");
    for (const steps of [65, 1000, 6000]) {
      const overrides = { [deepPath(steps)]: { description: "deep" } };
      throws(() => j.inferSchema([{}], overrides), (e) => {
        ok(e instanceof TypeError, `${steps} steps: ${e}`);
      });
      equal(j.missingOverridePaths([{}], overrides), [], `${steps} steps: not declared`);
    }
  }],

  ["the schema of any document the input may be is one the language service takes (0.40 #62)", (j) => {
    const array = (levels) => { let v = 1; for (let i = 0; i < levels; i++) v = [v]; return v; };
    const object = (levels) => { let v = 1; for (let i = 0; i < levels; i++) v = { a: v }; return v; };
    for (const levels of [1, 64, 65, 200, 1000]) {
      for (const document of [array(levels), object(levels)]) {
        const schema = j.inferSchema([document, document]);
        const service = new j.LanguageService({ schema, variables: { v: schema } });
        ok(service.fields().length <= 65, `${levels} levels`);
        equal(service.diagnostics("a.a & $v.a.a").filter((d) => d.severity === "error"), []);
        equal(new j.Expression("$exists($)").evaluate(document), true, `${levels} levels evaluate`);
      }
    }
    // As deep as the input of an evaluation, and no deeper.
    for (const document of [array(1001), object(1001)]) {
      throws(() => j.inferSchema([document]), (e) => ok(e instanceof TypeError && /1001 levels/.test(e.message), e.message));
    }
  }],

  ["missingOverridePaths", (j) => {
    const missing = j.missingOverridePaths([order], {
      "custmer.login": { "x-jlens-domain": "customers" },
      "customer.country": { type: ["string"] },
      "items.type": { enum: ["apparel"] },
      "items[].code": { title: "Code" },
    });
    equal(missing, [
      { path: "custmer.login", suggestion: "customer.login" },
      { path: "customer.country" },
      { path: "items.type", suggestion: "items[].type" },
    ]);
    equal(j.missingOverridePaths([order], {}), [], "none");
    throws(() => j.missingOverridePaths([order], { a: { colour: "x" } }), (e) => {
      ok(e instanceof TypeError, "TypeError");
    });
  }],

  ["completion", (j) => {
    const service = new j.LanguageService({ schema: j.inferSchema([order]), variables: { minimum: { type: "number" } } });
    let text = "items[type = 'electronic'].";
    let c = service.complete(text, text.length);
    equal(
      c.items.filter((i) => i.kind === "field").map((i) => i.label),
      ["code", "color", "type", "unitPrice", "quantity", "tax"],
      "fields",
    );
    // UTF-16 offsets on both sides.
    text = "'𝄞é' & customer.lo";
    c = service.complete(text, text.length);
    equal(c.items.map((i) => i.label), ["login"], "labels");
    equal(c.range, { start: text.length - 2, end: text.length }, "range");
    text = "$mi";
    equal(service.complete(text, 3).items[0].label, "$minimum", "variables");
    // Values of an enumeration; inside quotes the whole literal is replaced, in UTF-16 units.
    const typed = new j.LanguageService({
      schema: j.inferSchema([order], { "items[].type": { enum: ["apparel", "electronic"] } }),
    });
    text = "'𝄞' & items[type = \"el\"]";
    c = typed.complete(text, text.length - 2);
    equal(c.items.map((i) => [i.label, i.kind, i.insertText]), [['"electronic"', "value", '"electronic"']], "values");
    equal(c.range, { start: text.length - 5, end: text.length - 1 }, "literal range");
  }],

  ["open domains: the value request and valueLiteral", (j) => {
    const service = new j.LanguageService({
      schema: j.inferSchema([order], { "customer.country": { "x-jlens-domain": "countries" } }),
    });
    // The request's range is in UTF-16 units, as every range is.
    let text = "'𝄞' = 'x' or customer.country = 'Br";
    let c = service.complete(text, text.length);
    equal(
      c.valueRequest,
      {
        domain: "countries", path: "customer.country", prefix: "Br",
        range: { start: text.length - 3, end: text.length }, quote: "'", conditions: [], inArray: false,
        listed: [],
      },
      "request",
    );
    // The conditions beside the value, which a domain may depend on, and whether it is in `in [...]`.
    text = "customer.name = 'é𝄞' and customer.country in ['PT', ";
    const beside = service.complete(text, text.length).valueRequest;
    equal(beside.conditions, [{ path: "customer.name", values: ["é𝄞"] }], "conditions");
    equal(beside.inArray, true, "in an array");
    equal(beside.listed, ["PT"], "listed");
    equal(c.valueRequest.range, c.range, "same range");
    text = "customer.country = ";
    equal(service.complete(text, text.length).valueRequest.quote, '"', "quote outside a literal");
    equal(service.complete("customer.", 9).valueRequest, undefined, "no request after a dot");
    // A value outside an open domain is not warned about; hover names the domain.
    equal(service.diagnostics("customer.country = 'Atlantis'"), [], "no warning");
    ok(service.hover("customer.country", 12).contents.includes("Domain: `countries`"), "hover");
    // The values the application fetches are written with the request's quote.
    equal(j.valueLiteral("Brazil", "'"), "'Brazil'");
    equal(j.valueLiteral("it's", "'"), '"it\'s"');
    equal(j.valueLiteral("say \"hi\""), '"say \\"hi\\""');
    equal(j.valueLiteral(2.5), "2.5");
    equal(j.valueLiteral(null), "null");
    throws(() => j.valueLiteral("a", "`"), (e) => ok(e instanceof TypeError, "bad quote"));
    throws(() => j.valueLiteral(undefined), (e) => ok(e instanceof TypeError, "no JSON form"));
    // The domain survives the JSON Schema the editor keeps.
    const schema = j.inferSchema([order], { "customer.country": { "x-jlens-domain": "countries" } });
    equal(schema.properties.customer.properties.country["x-jlens-domain"], "countries", "x-jlens-domain");
  }],

  ["diagnostics, hover and signature help", (j) => {
    const service = new j.LanguageService({ schema: j.inferSchema([order]) });
    const diagnostics = service.diagnostics("'é' & customer.Login");
    equal(diagnostics.map((d) => d.code), ["W0201"], "codes");
    ok(diagnostics[0].message.includes("did you mean `login`"), diagnostics[0].message);
    equal(diagnostics[0].span, { start: 15, end: 20 }, "span");
    const hover = service.hover("customer.login", 11);
    ok(hover.contents.includes("string"), hover.contents);
    equal(hover.range, { start: 9, end: 14 }, "hover range");
    equal(service.hover("   ", 1), undefined, "nothing to hover");
    const help = service.signatureHelp("$substring('abc', ", 18);
    equal([help.name, help.activeParam], ["$substring", 1]);
    equal(new j.LanguageService().diagnostics("a +").map((d) => d.code), ["S0207"]);
    // A literal the regex engine refuses, which an evaluation of this text never reaches.
    const regex = new j.LanguageService().diagnostics("'𝄞' = '' and $match('a', /a**/)");
    equal(regex.map((d) => [d.code, d.severity, d.span]), [["S0302", "error", { start: 26, end: 31 }]]);
    ok(regex[0].message.startsWith("Invalid regular expression: /a**/: "), regex[0].message);
  }],

  ["a declared function's call has the type its signature declares", (j) => {
    const service = new j.LanguageService({
      functions: [{ name: "valid", signature: "<jj:b>" }, { name: "tax" }],
      resultType: "boolean",
    });
    // As declared, never undefined; unknown without a result type.
    equal(service.diagnostics("$not($valid(code, ['1']))"), []);
    equal(service.resultType("$valid(code, ['1'])"), { types: ["boolean"], undefined: null, sequence: null, check: "always" });
    equal(service.resultType("$tax(1)").check, "unknown");
  }],

  ["declared host functions in the language service", (j) => {
    const service = new j.LanguageService({
      functions: [
        { name: "$shipping", signature: "<ns?:n>", params: ["weight", "region"], summary: "Shipping cost" },
        { name: "sum" },
      ],
    });
    const items = service.complete("$s", 2).items.filter((i) => i.kind === "function");
    equal(items.slice(0, 2).map((i) => [i.label, i.detail ?? null]), [["$shipping", "<ns?:n>"], ["$sum", null]]);
    const help = service.signatureHelp("$shipping(3, ", 13);
    equal([help.params, help.activeParam, help.summary], [["$weight", "$region"], 1, "Shipping cost"]);
    throws(() => new j.LanguageService({ functions: [{ name: "x", sig: "<n>" }] }), (e) => ok(e instanceof TypeError, "unknown field"));
    throws(() => new j.LanguageService({ functions: {} }), (e) => ok(e instanceof TypeError, "not an array"));
  }],

  ["uses and usesChanges: the cases every package answers the same", async (j, env) => {
    const fixture = JSON.parse(await env.load("../../../fixtures/uses/cases.json"));
    const old = new j.LanguageService({ schema: fixture.schema, variables: fixture.variables, functions: fixture.functions });
    const current = new j.LanguageService({ schema: fixture.newSchema, variables: fixture.newVariables, functions: fixture.functions });
    // A JavaScript function receives its arguments and nothing else: `reads` is told so by
    // the bindings, here the functions declared to the service.
    const bindings = Object.fromEntries(fixture.functions.map(({ name }) => [name, () => 0]));
    for (const { expression, uses, changes } of fixture.cases) {
      const reads = new j.Expression(expression).reads(bindings);
      const answer = old.uses(reads);
      equal(answer, uses, `uses of ${expression}`);
      equal(j.usesChanges(answer, current.uses(reads)), changes, `changes of ${expression}`);
      // An answer kept as JSON text is compared with no service.
      equal(j.usesChanges(JSON.parse(JSON.stringify(answer)), answer), {}, "no change");
    }
  }],

  ["fields: the case every package lists the same", async (j, env) => {
    const fixture = JSON.parse(await env.load("../../../fixtures/fields/cases.json"));
    const service = new j.LanguageService({ schema: fixture.schema });
    equal(service.fields(), fixture.fields, "the fields");
    equal(new j.LanguageService({}).fields(), [], "no schema");
  }],

  // An answer that said again all that a definition says once would be a hundred times the schema.
  ["uses, fields and usesChanges: what they leave out (0.41 #29)", (j) => {
    const service = (first) => {
      const codes = Array.from({ length: 400 }, (_, i) => String(i).padStart(4, "0"));
      codes[0] = first;
      const fields = Array.from({ length: 1_500 }, (_, i) => [`f${String(i).padStart(4, "0")}`, { $ref: "#/$defs/code" }]);
      return new j.LanguageService({
        schema: { type: "object", properties: Object.fromEntries(fields), $defs: { code: { enum: codes } } },
      });
    };
    const reads = new j.Expression("$").reads();
    const [old, current] = [service("0000"), service("last")];
    const [before, after] = [old.uses(reads), current.uses(reads)];
    const { f0000: first, f1499: last } = before.input;
    ok(first.enum.length === 400 && first.omitted === undefined, "the first is told");
    ok(last.enum === undefined && last.closed, "the last is not");
    equal(Object.keys(last.omitted), ["enum"]);
    ok(/^[0-9a-f]{16}$/.test(last.omitted.enum), last.omitted.enum);
    const listed = old.fields();
    equal(listed.at(-1).omitted, last.omitted, "the list of fields leaves out the same");
    const { changed } = j.usesChanges(before, after).input;
    equal(changed.f0000.enum.added, ["last"]);
    equal(changed.f1499, { omitted: ["enum"] });
    equal(j.usesChanges(JSON.parse(JSON.stringify(before)), before), {}, "no change");
    const other = JSON.parse(JSON.stringify(before));
    delete other.input.f1499.omitted;
    other.input.f1499.enum = first.enum.toReversed();
    equal(j.usesChanges(before, other), {}, "the values themselves are those of the digest");
  }],

  ["rename: the guide's recipe, whose last step tells the places that the table misses", (j) => {
    const text = (id) => ({ type: "string", "x-attribute-id": id });
    const order = (lines, qty) => ({ type: "object", properties: {
      [lines]: { type: "array", "x-attribute-id": "L", items: { type: "object", properties: {
        [qty]: { type: "integer", "x-attribute-id": "Q" }, price: { type: "number", "x-attribute-id": "P" } } } },
      status: text("S") } });
    const tree = (name) => ({ $ref: "#/$defs/Node", $defs: { Node: { type: "object", properties: {
      [name]: text("N"), sub: { type: "array", items: { $ref: "#/$defs/Node" } } } } } });
    const migrated = (source, oldSchema, newSchema, more = {}) => {
      const before = new j.LanguageService({ schema: oldSchema });
      const after = new j.LanguageService({ schema: newSchema });
      const key = (field) => field.extensions?.["x-attribute-id"];
      const newPaths = new Map(after.fields().filter(key).map((field) => [key(field), field.path]));
      const renames = Object.fromEntries(before.fields()
        .filter((field) => newPaths.has(key(field)))
        .map((field) => [field.path, newPaths.get(key(field))]));
      const renamed = before.rename(source, { ...renames, ...more });
      const { input = {} } = after.uses(new j.Expression(renamed.text).reads());
      const missed = Object.keys(input).filter((path) => input[path].unknown);
      return { ...renamed, missed };
    };
    equal(
      migrated("status = 'open' and $sum(lines.(qty * price)) > 100", order("lines", "qty"), order("items", "quantity")),
      {
        text: "status = 'open' and $sum(items.(quantity * price)) > 100",
        edits: [{ span: { start: 25, end: 30 }, text: "items" }, { span: { start: 32, end: 35 }, text: "quantity" }],
        unsure: [],
        missed: [],
      },
    );
    const left = migrated("name & sub[0].name", tree("name"), tree("title"));
    equal([left.text, left.unsure, left.missed], ["title & sub[0].name", [], ["sub[].name"]]);
    const right = migrated("name & sub[0].name", tree("name"), tree("title"), { "sub[].name": "sub[].title" });
    equal([right.text, right.unsure, right.missed], ["title & sub[0].title", [], []]);
    equal(migrated("1", tree("name"), tree("title")).missed, [], "an expression that reads nothing");
  }],
  ["rename: the cases every package renames the same", async (j, env) => {
    const fixture = JSON.parse(await env.load("../../../fixtures/rename/cases.json"));
    const service = new j.LanguageService({ functions: [{ name: "describe" }] });
    for (const { expression, renames, renamed } of fixture.cases) {
      equal(service.rename(expression, renames), renamed, `rename of ${expression}`);
    }
    throws(() => service.rename("a.b", { "a.b": "c.b" }), (e) => ok(e instanceof TypeError, "a move"));
    throws(() => service.rename("a.b", { "a.b": 1 }), (e) => ok(e instanceof TypeError, "not a string"));
    throws(() => service.rename("a.b", []), (e) => ok(e instanceof TypeError, "not an object"));
    throws(() => service.rename("a.", {}), (e) => ok(e.code === "S0207", "a syntax error"));
  }],

  ["a schema of two documents: the case every package answers the same", async (j, env) => {
    const { schema, documents, report, reportAlone, cases } =
      JSON.parse(await env.load("../../../fixtures/uses/cases.json")).references;
    equal(j.schemaReport(schema, { documents }), report, "the report with the document");
    equal(j.schemaReport(schema), reportAlone, "the report alone");
    const service = new j.LanguageService({ schema, sources: { documents } });
    const alone = new j.LanguageService({ schema });
    for (const { expression, uses, changes } of cases) {
      const reads = new j.Expression(expression).reads();
      equal(service.uses(reads), uses, `uses of ${expression}`);
      equal(j.usesChanges(alone.uses(reads), service.uses(reads)), changes, `changes of ${expression}`);
    }
  }],

  ["a recursive schema: the case every package answers the same", async (j, env) => {
    const { schema, newSchema, cases } =
      JSON.parse(await env.load("../../../fixtures/uses/cases.json")).recursive;
    const old = new j.LanguageService({ schema });
    const current = new j.LanguageService({ schema: newSchema });
    ok(cases.length > 0, "cases");
    for (const { expression, uses, changes } of cases) {
      const reads = new j.Expression(expression).reads();
      equal(old.uses(reads), uses, `uses of ${expression}`);
      equal(j.usesChanges(old.uses(reads), current.uses(reads)), changes, `changes of ${expression}`);
    }
  }],

  // The reader recurses as deep as this on V8's stack (0.40 #61).
  ["the deepest schema and a long chain of definitions", (j) => {
    const codes = (schema, text) => new j.LanguageService({ schema }).diagnostics(text).map((d) => d.code);
    const levels = (count) => {
      let schema = { type: "string" };
      for (let i = 0; i < count; i++) {
        schema = { anyOf: [{ type: "object", properties: { a: schema } }, { type: "object", properties: { b: { type: "number" } } }] };
      }
      return schema;
    };
    equal(codes(levels(64), "a.a.z"), ["W0201"]);
    throws(() => new j.LanguageService({ schema: levels(65) }), (e) => ok(e instanceof TypeError, String(e)));
    const $defs = {};
    for (let i = 0; i < 200; i++) {
      $defs[`d${i}`] = { type: "object", properties: { a: { $ref: `#/$defs/d${i + 1}` } } };
    }
    $defs.d200 = { type: "object", properties: { last: { type: "string" } } };
    const chain = { $defs, $ref: "#/$defs/d150" };
    equal(codes(chain, `${"a.".repeat(50)}last`), []);
    equal(codes(chain, `${"a.".repeat(50)}lost`), ["W0201"]);
    equal(codes({ $defs, $ref: "#/$defs/d0" }, "a.z"), ["W0201"]);
  }],

  ["schema sources and schemaReport", (j) => {
    const person = { type: "object", properties: { name: { type: "string" } } };
    const documents = { "https://example.com/s/common.json": { $defs: { person } } };
    const schema = { properties: { customer: { $ref: "common.json#/$defs/person" }, carrier: { $ref: "carrier.json" } } };
    const sources = { uri: "https://example.com/s/order.json", documents };
    const codes = (service, text) => service.diagnostics(text).map((d) => d.code);
    // The URI is that of the input's schema; the documents serve the variables' schemas too.
    const service = new j.LanguageService({ schema, variables: { buyer: { $ref: "https://example.com/s/common.json#/$defs/person" } }, sources });
    equal(codes(service, "customer.nme"), ["W0201"]);
    equal(codes(service, "$buyer.nme"), ["W0201"]);
    equal(codes(service, "carrier.anything & customer.name & $buyer.name"), []);
    equal(codes(new j.LanguageService({ schema }), "customer.nme"), [], "unknown without the document");
    equal(j.schemaReport(schema, sources), {
      unresolved: [{
        place: "https://example.com/s/order.json#/properties/carrier",
        reference: "carrier.json",
        uri: "https://example.com/s/carrier.json",
        document: "https://example.com/s/carrier.json",
      }],
    });
    equal(j.schemaReport(person), {}, "everything read");
    const tree = { properties: { children: { items: { $dynamicRef: "#node" } }, code: { type: "int" } } };
    equal(j.schemaReport(tree), {
      unread: [
        { place: "#/properties/children/items", keyword: "$dynamicRef" },
        { place: "#/properties/code", keyword: "type" },
      ],
    }, "keywords not read");
    equal(codes(new j.LanguageService({ schema: tree }), "[children.anything, code + 1]"), [], "unknown under them");
    // A tuple that says nothing of the items after it is read, and told: `false` or `true` for the rest says it.
    const number = { type: "number" };
    const tuples = { properties: {
      point: { type: "array", prefixItems: [number] },
      pair: { type: "array", prefixItems: [number], items: false },
      any: { type: "array", items: [number], additionalItems: true },
      old: { type: "array", items: [number] },
    } };
    equal(j.schemaReport(tuples), {
      openTuples: [{ place: "#/properties/point" }, { place: "#/properties/old" }],
    }, "open tuples");
    equal(codes(new j.LanguageService({ schema: tuples }), "[point[0] > 'a', point[1] > 'a']"), ["W0208"], "checked inside the tuple");
    // A closed tuple nested 25 deep repeats its positions past the load's budget: the copies are left out, and told.
    let nested = { type: "string" };
    for (let level = 0; level < 25; level++) nested = { type: "array", prefixItems: [nested], items: false };
    const simplified = j.schemaReport(nested).simplified;
    ok(simplified.length > 0 && simplified.at(-1).place === "#", "simplified, the outer schema last");
    equal(j.schemaReport(person, null), {});
    equal(j.schemaReport(person, { uri: null, documents: null }), {});
    for (const bad of [[], 1, { url: "a" }, { uri: 1 }, { documents: [] }]) {
      throws(() => j.schemaReport(person, bad), (e) => ok(e instanceof TypeError, `sources ${JSON.stringify(bad)}`));
      throws(() => new j.LanguageService({ schema: person, sources: bad }), (e) => ok(e instanceof TypeError, `sources ${JSON.stringify(bad)}`));
    }
    throws(() => j.schemaReport([1]), (e) => ok(e instanceof TypeError, "not a schema"));
    throws(() => j.schemaReport(undefined), (e) => ok(e instanceof TypeError, "no schema"));
  }],

  ["the result type and the context path: the workspace every package checks alike", async (j, env) => {
    const load = async (path) => env.load(`../../../fixtures/workspace/${path}`);
    const schema = JSON.parse(await load("order.schema.json"));
    const codes = (service, text) => service.diagnostics(text).map((d) => d.code);
    // As `jlens.json` declares them for `conditions/` and `lines/`.
    const conditions = new j.LanguageService({ schema, resultType: "boolean" });
    const lines = new j.LanguageService({ schema, resultType: ["number"], contextPath: "items[]" });
    equal(codes(conditions, await load("conditions/large.jsonata")), []);
    const vip = await load("conditions/vip.jsonata");
    equal(codes(conditions, vip), ["W0214"]);
    equal(codes(lines, await load("lines/subtotal.jsonata")), []);
    equal(codes(lines, await load("lines/label.jsonata")), ["W0212"]);
    equal(conditions.resultType(vip), {
      types: ["boolean"],
      undefined: { start: 10, end: 18 },
      sequence: null,
      check: "maybe",
    }, "the result of vip.jsonata");
    equal(lines.resultType("unitPrice * quantity").check, "always");
    // The spans are in UTF-16 code units.
    const strings = new j.LanguageService({ schema, resultType: "string" });
    const text = "/* é😀 */ customer.name";
    const { undefined: cause } = strings.resultType(text);
    equal(text.slice(cause.start, cause.end), "customer", "a UTF-16 span");
    equal(strings.resultType("items.code").sequence, { start: 0, end: 5 }, "a step over an array");
    // No schema, no expected type, a syntax error: nothing is known, and nothing is checked.
    const unknown = { types: null, undefined: null, sequence: null };
    equal(new j.LanguageService().resultType("a.b"), unknown);
    equal(new j.LanguageService({ schema }).resultType("a +"), unknown);
    equal(new j.LanguageService({ schema }).resultType("customer").check, undefined);
    equal(new j.LanguageService({ schema, resultType: null, contextPath: null }).resultType("1").types, ["integer"]);
    for (const bad of [{ resultTypes: "boolean" }, { resultType: "text" }, { resultType: [] }, { resultType: ["boolean", 1] }, { contextPath: 1 }, { contextPath: "items..price" }, { result: "boolean" }, { context: "items[]" }]) {
      throws(() => new j.LanguageService({ schema, ...bad }), (e) => ok(e instanceof TypeError, `options ${JSON.stringify(bad)}`));
    }
  }],

  ["the options of LanguageService: one object, and the form before 0.35 refused", (j) => {
    const schema = { type: "object", properties: { a: { type: "string" } } };
    const codes = (service, text) => service.diagnostics(text).map((d) => d.code);
    // No options, in each of their forms: no schema, so nothing is known of a field.
    for (const none of [[], [undefined], [null], [{}], [{ schema: null, variables: null, functions: null, sources: null }], [{ schema: undefined }]]) {
      equal(codes(new j.LanguageService(...none), "b + $sum(1)"), [], `no options: ${JSON.stringify(none)}`);
    }
    equal(codes(new j.LanguageService({ schema }), "b"), ["W0201"]);
    // A name loses one `$` at most: `$$x` is the variable `$x`, not `x` (0.40 #10).
    const dollars = new j.LanguageService({ variables: { x: schema, $$x: null }, functions: [{ name: "$$f" }] });
    equal(codes(dollars, "$x.b & $$x.b & $$f()"), ["W0201"]);
    equal(codes(dollars, "$f()"), ["W0202"]);
    // Before 0.35 the arguments were positional, the first of them the schema: an object too,
    // which is not taken for the options, and neither is a call with more than one argument.
    const refused = (args, what) => throws(() => new j.LanguageService(...args), (e) => {
      ok(e instanceof TypeError, `${what}: a TypeError`);
    });
    refused([schema], "a schema");
    refused([{ $ref: "#/$defs/a" }], "a schema of one keyword");
    refused([true], "a boolean schema");
    refused([[]], "an array");
    refused([1], "a number");
    refused([schema, { limit: null }], "a schema and variables");
    refused([null, null, [{ name: "rate" }]], "functions as the third argument");
    refused([undefined, undefined], "two arguments, both undefined");
    refused([{ schema }, undefined], "the options and another argument");
    refused([{ schema }, { resultType: "boolean" }], "the options in two objects");
    refused([{ schema, option: 1 }], "a member the options do not have");
    // A function is an object with a name: `{}` declared `$`, and an array was taken for the
    // members in their order (0.40 #62).
    for (const decl of [{}, { signature: "<n:n>" }, { name: "" }, { name: "$" }, ["tax", "<n:n>"], []]) {
      refused([{ functions: [decl] }], `the function ${JSON.stringify(decl)}`);
    }
  }],

  ["a function given for options or declarations is refused, and null is as undefined (0.40 #62)", (j) => {
    // JSON.stringify leaves a function out, so each was as if it had not been given.
    const f = () => ({ a: true });
    const schema = { type: "object", properties: { a: { type: "string" } } };
    const service = new j.LanguageService({ schema });
    const expr = new j.Expression("a");
    const text = '{"a": 1, "b": 2}';
    const calls = {
      "overrides": () => j.inferSchema([{ a: 1 }], f),
      "overrides.a": () => j.inferSchema([{ a: 1 }], { a: f }),
      "overrides ": () => j.missingOverridePaths([{ a: 1 }], f),
      "overrides.a ": () => j.missingOverridePaths([{ a: 1 }], { a: f }),
      "read": () => j.Document.fromJson(text, f),
      "read.a": () => j.Document.fromJson(text, { a: f }),
      "sources": () => j.schemaReport(schema, f),
      "sources.documents": () => j.schemaReport(schema, { documents: f }),
      "sources.documents.b.json": () => j.schemaReport(schema, { documents: { "b.json": f } }),
      "options": () => new j.LanguageService(f),
      "options.schema": () => new j.LanguageService({ schema: f }),
      "options.variables": () => new j.LanguageService({ variables: f }),
      "options.variables.rate": () => new j.LanguageService({ variables: { rate: f } }),
      "options.functions": () => new j.LanguageService({ functions: f }),
      "options.sources": () => new j.LanguageService({ sources: f }),
      "options.sources.documents": () => new j.LanguageService({ sources: { documents: f } }),
      "options.sources.documents.b.json": () => new j.LanguageService({ sources: { documents: { "b.json": f } } }),
      "options.resultType": () => new j.LanguageService({ resultType: Symbol("boolean") }),
      "options.level": () => expr.evaluateWithAudit({}, null, { level: f }),
      "options.limits": () => expr.evaluateWithAudit({}, null, { limits: f }),
      "options.limits.maxNodes": () => expr.evaluateWithAudit({}, null, { limits: { maxNodes: f } }),
      "reads": () => service.uses(f),
      "reads.input": () => service.uses({ input: f, bindings: {} }),
      "renames": () => service.rename("a", f),
      "renames.a": () => service.rename("a", { a: f }),
      // At any level: past the first, what the call took lacked them, or had `null` in an array
      // (0.41 #13).
      "overrides.a.description": () => j.inferSchema([{ a: 1 }], { a: { description: f } }),
      "overrides.a.enum[1]": () => j.inferSchema([{ a: 1 }], { a: { enum: ["x", Symbol("q"), 1] } }),
      "read.a.b": () => j.Document.fromJson(text, { a: { b: f } }),
      "schema": () => j.schemaReport(f),
      "schema.properties.a": () => j.schemaReport({ type: "object", properties: { a: f } }),
      "reads[1].input.a": () => j.unionReads([{ input: {}, bindings: {} }, { input: { a: f }, bindings: {} }]),
      "reads[0].a.b": () => j.unionRead([{ a: { b: f } }]),
      "old.input": () => j.usesChanges({ input: f }, {}),
      "value": () => j.valueLiteral(f),
      "value[1].a": () => j.valueLiteral([1, { a: f }]),
      "options.functions[1].signature": () => new j.LanguageService({ functions: [{ name: "f" }, { name: "g", signature: f }] }),
      "options.schema.properties.a.examples[0][1].b": () => new j.LanguageService({ schema: { ...schema, properties: { b: {}, a: { type: "array", examples: [[1, { b: f }]] } } } }),
      // The place of the last, after others of the same objects.
      "options.schema.properties.c.type": () => {
        const same = { type: "string" };
        return new j.LanguageService({ schema: { type: "object", properties: { a: same, b: { items: same }, c: { ...same, type: f } } } });
      },
    };
    // `undefined` is as a member not given, and a function with a `toJSON` is what that gives.
    equal(j.inferSchema([{ a: 1 }], { a: { description: undefined } }), j.inferSchema([{ a: 1 }]), "a member undefined");
    equal(j.schemaReport(Object.assign(f.bind(), { toJSON: () => schema })), {}, "a function with a toJSON");
    equal(j.valueLiteral(null), "null", "a null value");
    for (const [name, call] of Object.entries(calls)) {
      throws(call, (e) => {
        ok(e instanceof TypeError && e.message.startsWith(`${name.trim()} is a function or a symbol`), `${name}: ${e}`);
      });
    }
    // One whose toJSON gives nothing has no JSON either.
    throws(() => j.inferSchema([], { toJSON() {} }), (e) => ok(e instanceof TypeError, `${e}`));
    for (const none of [undefined, null]) {
      equal(j.inferSchema([{ a: 1 }], none), j.inferSchema([{ a: 1 }]), "overrides");
      equal(j.missingOverridePaths([{ a: 1 }], none), [], "missing paths");
      equal(j.Document.fromJson(text, none).toJSON(), { a: 1, b: 2 }, "read");
      equal(j.schemaReport(schema, none), {}, "sources");
      equal(j.schemaReport(schema, { uri: none, documents: none }), {}, "the sources' members");
      equal(new j.LanguageService(none).fields(), [], "a service");
      equal(expr.evaluateWithAudit({ a: 1 }, none, none).result, 1, "audit options");
      equal(expr.evaluateWithAudit({ a: 1 }, none, { level: none, limits: none }).result, 1, "their members");
      equal(j.valueLiteral("a", none), '"a"', "a quote");
      expr.registerFunction("f", f, none);
    }
  }],

  ["a call keeps no slot of the module's table for what it leaves out (0.40 #73)", async (j) => {
    // An exception that JavaScript throws into the module keeps a slot for good, and the options
    // or the sources that a call does not give were asked for their members, which throws.
    const { __wbindgen_externrefs: table } = await (j.init ?? j.default)();
    const used = () => {
      let slots = 0;
      for (let i = 0; i < table.length; i++) if (table.get(i) !== null) slots++;
      return slots;
    };
    const holds = new j.Expression("$f()");
    const free = used();
    holds.registerFunction("f", () => 1);
    equal(used() - free, 1, "slots of a function the module holds");
    holds.free();
    equal(used() - free, 0, "slots once it is freed");

    const schema = { type: "object", properties: { a: { type: "string" } } };
    const service = new j.LanguageService({ schema });
    const document = new j.Document({ a: "x" });
    const expr = new j.Expression("a");
    const call = new j.Expression("$f(a)");
    const reads = expr.reads();
    const f = (x) => x;
    const calls = {
      "evaluate()": () => expr.evaluate(),
      "evaluate(input)": () => expr.evaluate({ a: "x" }),
      "evaluate(input, null, null)": () => expr.evaluate({ a: "x" }, null, null),
      "evaluate(input, bindings, options)": () => call.evaluate({ a: "x" }, { f }, { maxDepth: 100 }),
      "evaluateDocument": () => call.evaluateDocument(document, { f }),
      "evaluateJson": () => expr.evaluateJson('{"a": "x"}'),
      "evaluateWithAudit()": () => expr.evaluateWithAudit(),
      "evaluateWithAudit": () => call.evaluateWithAudit({ a: "x" }, { f }, { level: "full", limits: null }),
      "reads(bindings)": () => call.reads({ f }),
      "Document": () => new j.Document({ a: 1 }).free(),
      "fromJson(text)": () => j.Document.fromJson("{}").free(),
      "fromJson(text, read)": () => j.Document.fromJson("{}", { a: true }).free(),
      "inferSchema(samples)": () => j.inferSchema([{ a: 1 }]),
      "missingOverridePaths(samples)": () => j.missingOverridePaths([{ a: 1 }]),
      "schemaReport(schema)": () => j.schemaReport(schema),
      "usesChanges": () => j.usesChanges(service.uses(reads), service.uses(reads)),
      "valueLiteral(value)": () => j.valueLiteral("a"),
      "diagnostics": () => service.diagnostics("b"),
      "complete": () => service.complete("a", 1),
      "hover": () => service.hover("a", 0),
      "resultType": () => service.resultType("a"),
      "rename": () => service.rename("a", { a: "b" }),
      "new LanguageService()": () => new j.LanguageService().free(),
    };
    const members = ["schema", "variables", "functions", "sources", "resultType", "contextPath"];
    // Nothing, an object with nothing in it, and what is no object, which some of them refuse.
    for (const given of [undefined, null, {}, [], 5, "a", true, Symbol("s"), f]) {
      const name = typeof given === "object" ? JSON.stringify(given) : String(given);
      calls[`new LanguageService(${name})`] = () => new j.LanguageService(given).free();
      for (const member of members) {
        calls[`new LanguageService({ ${member}: ${name} })`] = () => new j.LanguageService({ [member]: given }).free();
      }
      calls[`the documents ${name}`] = () => new j.LanguageService({ sources: { documents: given } }).free();
      calls[`schemaReport(schema, ${name})`] = () => j.schemaReport(schema, given);
      calls[`schemaReport(schema, { documents: ${name} })`] = () => j.schemaReport(schema, { documents: given });
      calls[`schemaReport(${name})`] = () => j.schemaReport(given);
    }
    for (const [name, make] of Object.entries(calls)) {
      const run = () => {
        try {
          make();
        } catch (e) {
          ok(e instanceof TypeError, `${name}: ${e}`);
        }
      };
      run();
      const before = used();
      for (let i = 0; i < 5; i++) run();
      equal(used() - before, 0, `slots that five of ${name} keep`);
    }
  }],

  ["an exception that JavaScript throws into the module keeps no slot of its table (0.41 #13)", async (j) => {
    // Each one kept a slot for good, whether the call failed or a host function caught it, and
    // the module ended after 8,388,600 of them: V8's tables hold 10,000,000.
    const { __wbindgen_externrefs: table } = await (j.init ?? j.default)();
    const used = () => {
      let slots = 0;
      for (let i = 0; i < table.length; i++) if (table.get(i) !== null) slots++;
      return slots;
    };
    const throws = (value) => () => { throw value; };
    const caught = (f) => { try { return f(); } catch { return "caught"; } };
    const getter = { get a() { throw new Error("no"); } };
    const [expr, call, twice] = ["a", "$f(a)", "$g(function() { $f(a) })"].map((source) => new j.Expression(source));
    const failing = {
      "a host function's error": () => call.evaluate({ a: 1 }, { f: throws(new Error("no")) }),
      "a host function's text": () => call.evaluate({ a: 1 }, { f: throws("no") }),
      "a host function's undefined": () => call.evaluate({ a: 1 }, { f: throws(undefined) }),
      "a JSONata error through a host function": () => new j.Expression("$g(function() { 1 + 'a' })").evaluate(null, { g: (f) => f() }),
      "an audited one": () => call.evaluateWithAudit({ a: 1 }, { f: throws(new Error("no")) }),
      "a result's bigint": () => call.evaluate({ a: 1 }, { f: () => ({ a: 1n }) }),
      "a callback's argument": () => new j.Expression("$g(function($x) { $x })").evaluate(null, { g: (f) => f(1n) }),
      "the input": () => expr.evaluate({ a: 1n }),
      "the input under a timeout": () => expr.evaluate({ a: [1n] }, null, { timeout: 5000 }),
      "the input's getter": () => expr.evaluate(getter),
      "a getter of its items": () => expr.evaluate({ a: [getter] }),
      "a binding": () => expr.evaluate(null, { a: 1n }),
      "an audited input": () => expr.evaluateWithAudit({ a: 1n }),
      "a Document": () => new j.Document({ a: 1n }),
      "a Document's getter": () => new j.Document(getter),
      "a schema": () => new j.LanguageService({ schema: { const: 1n } }),
      "a schema's getter": () => new j.LanguageService({ get schema() { throw new Error("no"); } }),
      "the sources": () => new j.LanguageService({ schema: {}, sources: { documents: { a: 1n } } }),
      "samples": () => j.inferSchema([1n]),
      "a sample's getter": () => j.inferSchema([getter]),
      "overrides": () => j.inferSchema([1], { a: 1n }),
      "missing overrides": () => j.missingOverridePaths([1n]),
      "a report": () => j.schemaReport({ const: 1n }),
      "a literal": () => j.valueLiteral(1n),
      "uses": () => j.usesChanges({ a: 1n }, {}),
      "reads": () => j.unionReads([{ a: 1n }]),
      "options": () => expr.evaluate(null, null, { get timeout() { throw new Error("no"); } }),
    };
    const kept = [];
    const count = (name, run) => {
      run();
      const before = used();
      for (let i = 0; i < 5; i++) run();
      if (used() !== before) kept.push(`${name}: ${used() - before}`);
    };
    let fail = 0;
    for (const [name, run] of Object.entries(failing)) {
      count(name, () => {
        let failed = false;
        try {
          failed = run()?.error !== undefined;
        } catch {
          failed = true;
        }
        if (failed) fail++;
        else kept.push(`${name} did not fail`);
      });
    }
    equal(fail, 6 * Object.keys(failing).length, "calls that failed");
    for (const value of [new Error("no"), "no", undefined, null, 5]) {
      const name = `${value} caught by a host function`;
      count(name, () => equal(twice.evaluate({ a: 1 }, { f: throws(value), g: caught }), "caught", name));
      count(`${name}, audited`, () => equal(twice.evaluateWithAudit({ a: 1 }, { f: throws(value), g: caught }).result, "caught", name));
    }
    equal(kept, [], "slots that five calls keep");
  }],

  ["uses and usesChanges", (j) => {
    const schema = (active) => ({
      type: "object",
      required: ["active"],
      properties: { active: { type: active }, "odd name": { enum: ["é", null, 1.5] } },
    });
    const expression = new j.Expression("active = true and `odd name` = 'é' and $rate(1) > $limit.max");
    const service = (active) => new j.LanguageService({ schema: schema(active), variables: { limit: null }, functions: [{ name: "rate" }] });
    const uses = service("boolean").uses(expression.reads());
    equal(uses.input.$, { whole: true, types: ["object"] }, "a host function reads its context");
    // An `enum` with no `type` has the types of its values.
    equal(uses.input["`odd name`"], { types: ["null", "number", "string"], enum: ["é", null, 1.5], closed: true, required: false });
    equal(uses.bindings, { limit: { $: { unknown: true }, max: { unknown: true, whole: true } } });
    // A JavaScript function cannot read its context: with the bindings, the input is not whole.
    const narrow = service("boolean").uses(expression.reads({ rate: (n) => n }));
    equal(narrow.input.$, { types: ["object"] }, "the reads given");
    equal(narrow.input["`odd name`"].whole, true, "a field read by name");
    equal(narrow.bindings, uses.bindings, "the same variables");
    equal(j.usesChanges(uses, service("string").uses(expression.reads())), {
      input: { changed: { active: { types: { old: ["boolean"], new: ["string"] } } } },
    });
    equal(new j.LanguageService().uses(new j.Expression("1").reads()), { bindings: {} });
    for (const reads of [undefined, null, [], 1, { input: 1 }, { inputs: {} }]) {
      throws(() => service("boolean").uses(reads), (e) => ok(e instanceof TypeError, `reads ${JSON.stringify(reads)}`));
    }
    for (const answer of [undefined, null, [], { input: [] }, { input: { a: [] } }, { input: { a: { types: ["text"] } } }]) {
      throws(() => j.usesChanges(answer, uses), (e) => ok(e instanceof TypeError, `old ${JSON.stringify(answer)}`));
      throws(() => j.usesChanges(uses, answer), (e) => ok(e instanceof TypeError, `new ${JSON.stringify(answer)}`));
    }
  }],

  ["the language service's offsets are whole numbers from 0 (0.39 #23)", (j) => {
    // As usize, -1 saturated to the end and 2 ** 32 wrapped to 0.
    const service = new j.LanguageService({ functions: [{ name: "rate" }] });
    const text = "$substring(name, ";
    for (const offset of [-1, 1.5, NaN, Infinity, undefined, null, true, "3", 3n, { valueOf: () => 3 }]) {
      for (const call of ["complete", "hover", "signatureHelp"]) {
        throws(() => service[call](text, offset), (e) => ok(e instanceof TypeError, `${call}(${offset})`));
      }
    }
    equal(service.signatureHelp(text, 2 ** 32).name, "$substring", "past the end is the end");
    equal(service.signatureHelp(text, text.length).name, "$substring");
    equal(service.complete("$ra", 0).range, { start: 0, end: 3 }, "0 is the start");
  }],

  ["function catalog", (j) => {
    const sum = j.functions().find((f) => f.name === "sum");
    equal([sum.category, sum.signature, sum.params], ["aggregation", "<a<n>:n>", ["array"]]);
  }],

  ["the fields of a long array of objects past V8's longest string (0.40 #27)", (j) => {
    // The text of the fields read passes the longest string at the 14th object: its field and
    // the next ones are read alone, and no tag is left behind.
    const s = "x".repeat(40_000_000);
    const items = Array.from({ length: 20 }, (_, i) => ({ a: s, b: i }));
    const result = new j.Expression('items.{"len": $length(a), "b": b}').evaluate({ items });
    equal(result, items.map((_, b) => ({ len: 40_000_000, b })));
  }],

  // Last: it grows the module's memory to about 3 GiB, which it never gives back, and takes a
  // second for each failure. A document is converted through JSON.stringify, so its toJSON
  // cannot be given a value past the longest string.
  ["a value whose JSON text the engine cannot hold fails without a trap (0.40 #27)", (j) => {
    // The engine's exception: a RangeError in a browser, an Error in Node.js.
    const thrown = (e) => ok(e instanceof Error && e.name !== "JlensError" && !(e instanceof WebAssembly.RuntimeError), String(e));
    // 90 MB of U+0000, within the default limits, written six times as long: past V8's
    // longest string (2^29 - 24 code units). Made by the expression: a binding is converted
    // through JSON.stringify, which refuses it with a TypeError.
    const nul = '$join([1..90].$pad("", 1000000, "\\u0000"))';
    const usable = (expr) => equal(expr.evaluate(null, { n: 1 }), 2, "the expression usable after");
    // The error's value is left out.
    const sum = new j.Expression(`$n ? $n + 1 : 1 + ${nul}`);
    throws(() => sum.evaluate(), (e) => {
      equal([e.name, e.code], ["JlensError", "T2002"]);
      ok(!("value" in e), "no value");
    });
    const audited = sum.evaluateWithAudit();
    equal(audited.error.code, "T2002", "audited");
    ok(!("value" in audited.error), "no value audited");
    usable(sum);
    sum.free();
    // An argument of a host function, and the result of a JSONata function given to one, are made
    // with no JSON text: they failed with the engine's exception until 0.41 #15.
    const arg = new j.Expression(`$n ? $n + 1 : $f(${nul})`);
    equal(arg.evaluate(null, { f: (s) => [s.length, s.charCodeAt(5)] }), [90e6, 0], "an argument");
    usable(arg);
    arg.free();
    const back = new j.Expression(`$n ? $n + 1 : $f(function() { ${nul} })`);
    equal(back.evaluate(null, { f: (g) => g().length }), 90e6, "the result of a JSONata function");
    usable(back);
    // The result of a host function still passes through JSON text. The longest string of SpiderMonkey is
    // twice V8's and JavaScriptCore's four times: they hold it.
    const long = "\u0000".repeat(90e6);
    if (engine === "V8") throws(() => back.evaluate(null, { f: () => long }), thrown);
    else equal(back.evaluate(null, { f: () => long }).length, 90e6, "the result of a host function");
    usable(back);
    back.free();
    // The text of a result past the longest string: twice as much ended the module, within the default limits
    // too (0.41 #24).
    const longest = new j.Expression(`$n ? $n + 1 : ${nul.replace("90", "180")}`);
    throws(() => longest.evaluateJson("{}"), (e) => equal([e.name, e.code], ["JlensError", "U1001"]));
    usable(longest);
    longest.free();
  }],
];
