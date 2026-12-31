package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTimeout;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.lang.ref.WeakReference;
import java.time.Duration;
import java.util.AbstractMap;
import java.util.ArrayList;
import java.util.Date;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.OptionalInt;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.function.Consumer;
import org.junit.jupiter.api.Test;

/**
 * Bindings and host functions (0.25 #7), the cases of the Python suite's and the WebAssembly
 * suite's host functions.
 */
class HostFunctionTest {
    private static final Map<String, Object> ORDER = Map.of("items", List.of(1, 2));

    /** The exception of the rate service, with a code of its own. */
    static final class RateException extends RuntimeException {
        @java.io.Serial
        private static final long serialVersionUID = 1L;

        RateException(String message) {
            super(message);
        }
    }

    private static Object evaluate(String source, Bindings bindings) {
        try (Expression expression = Expression.compile(source)) {
            return expression.evaluateFromJson((String) null, bindings);
        }
    }

    private static Object evaluate(String source, Bindings bindings, Options options) {
        try (Expression expression = Expression.compile(source)) {
            return expression.evaluateFromJson((String) null, bindings, options);
        }
    }

    private static double number(Object value) {
        return ((Number) value).doubleValue();
    }

    /**
     * JSON text is parsed for what the expression reads with its bindings (0.33 #12): a number
     * too large for a double is not JSON where it is read, and passes where it is skipped.
     */
    @Test
    void jsonTextIsCutByWhatTheHostFunctionsRead() {
        String text = "{\"price\": 2, \"big\": 1e999}";
        try (Bindings tax = Bindings.builder()
                        .function("tax", 1, args -> ((Number) args.get(0)).doubleValue() * 2)
                        .build();
                Bindings rate = Bindings.of(Map.of("rate", 2));
                Expression known = Expression.compile("$tax(price)");
                Expression whole = Expression.compile("$tax($)");
                Expression unknown = Expression.compile("$other(price)");
                Expression put = Expression.compile(
                        "($by := {'id': function($n) { $n }, 'rate': $rate}; ($by.id)(price))");
                Expression variable = Expression.compile("price * $rate")) {
            // A name that is no function of the bindings is a value, wherever it is put (0.41 #3).
            for (Bindings bindings : List.of(tax, rate, Bindings.NONE)) {
                assertEquals("2", put.evaluateJson(text, bindings));
            }
            for (int i = 0; i < 2; i++) {
                assertEquals("4", known.evaluateJson(text, tax));
                assertEquals(4L, known.evaluateFromJson(text, tax));
                assertEquals("4", variable.evaluateJson(text, rate));
                for (Runnable read : List.<Runnable>of(
                        () -> whole.evaluateJson(text, tax),
                        () -> unknown.evaluateJson(text, tax),
                        () -> known.evaluateJson(text, rate),
                        () -> known.evaluateJson(text))) {
                    assertEquals("U2001", assertThrows(JlensException.class, read::run).code());
                }
            }
        }
    }

    @Test
    void bindingsHoldVariables() {
        try (Expression expression = Expression.compile("$limit + $count(items)");
                Bindings limit = Bindings.of(Map.of("limit", 10))) {
            assertEquals(12L, expression.evaluate(ORDER, limit));
            assertEquals(12L, expression.evaluateFromJson("{\"items\": [1, 2]}", limit));
            assertEquals("12", expression.evaluateJson("{\"items\": [1, 2]}", limit));
        }
        Map<String, Object> nothing = new HashMap<>();
        nothing.put("x", null);
        assertNull(evaluate("$x", Bindings.of(nothing)));
        assertEquals(List.of(1L, 2L), evaluate("$x.y", Bindings.of(Map.of("x", Map.of("y", List.of(1, 2))))));
        assertEquals("$", evaluate("$d", Bindings.builder().value("$d", "$").build()), "the $ is optional");
        assertThrows(IllegalArgumentException.class, () -> Bindings.of(Map.of("limit", Set.of(1))));
        assertThrows(IllegalArgumentException.class, () -> Bindings.of(Map.of("limit", Map.of(1, 2))));
        List<Object> cyclic = new ArrayList<>();
        cyclic.add(cyclic);
        IllegalArgumentException cycle =
                assertThrows(IllegalArgumentException.class, () -> Bindings.of(Map.of("limit", cyclic)));
        assertTrue(cycle.getMessage().contains("Circular reference detected"), cycle.getMessage());
        List<Object> deep = new ArrayList<>();
        List<Object> at = deep;
        for (int i = 0; i < 2_000; i++) {
            List<Object> inner = new ArrayList<>();
            at.add(inner);
            at = inner;
        }
        assertEquals("U1001", assertThrows(JlensException.class, () -> Bindings.of(Map.of("deep", deep))).code());
        // Roadmap 0.39 #47: the object around the variables counted as a level, so a variable
        // of 1,000 levels failed, where an audit takes that input.
        try (Expression count = Expression.compile("$count($)")) {
            for (int levels : new int[] {1_000, 1_001}) {
                List<Object> value = new ArrayList<>();
                List<Object> inner = value;
                for (int i = 1; i < levels; i++) {
                    List<Object> next = new ArrayList<>();
                    inner.add(next);
                    inner = next;
                }
                inner.add(1);
                if (levels == 1_000) {
                    assertNull(count.evaluateWithAudit(value).error());
                    try (Bindings kept = Bindings.of(Map.of("deep", value))) {
                        assertEquals(1L, evaluate("$count($deep)", kept));
                    }
                } else {
                    // An input too deep is refused before the evaluation, not audited.
                    assertEquals("U1001", assertThrows(JlensException.class,
                            () -> count.evaluateWithAudit(value)).code());
                    assertEquals("U1001", assertThrows(JlensException.class,
                            () -> Bindings.of(Map.of("deep", value))).code());
                }
            }
        }
        Bindings closed = Bindings.of(Map.of("x", 1));
        closed.close();
        closed.close();
        assertThrows(IllegalStateException.class, () -> evaluate("$x", closed));
        Bindings.NONE.close();
        assertEquals(1L, evaluate("1", Bindings.NONE));
    }

    @Test
    void namesTheEngineTakesForOneAreOne() {
        // 0.40 #63: each lone surrogate is U+FFFD to the engine, so these names are one there,
        // and a function won over the variable bound after it. The last one bound wins.
        try (Bindings value = Bindings.builder().function("\uD800", 0, a -> "function")
                        .value("$\uD801", "value").build();
                Bindings function = Bindings.builder().value("\uDC00", "value")
                        .function("\uFFFD", 0, a -> "function").build();
                Bindings second = Bindings.builder().function("a\uD800", 0, a -> "first")
                        .function("a\uDFFF", 0, a -> "second").build();
                Bindings pair = Bindings.builder().value("\uD83D\uDE00", "pair")
                        .value("\uD83D", "lone").build()) {
            assertEquals("value", evaluate("$\uFFFD", value));
            assertThrows(JlensException.class, () -> evaluate("$\uFFFD()", value));
            assertFalse(value.functions);
            assertEquals("function", evaluate("$\uFFFD()", function));
            assertEquals("second", evaluate("$a\uFFFD()", second));
            assertEquals(1, second.hosted.length);
            assertEquals(List.of("pair", "lone"), evaluate("[$\uD83D\uDE00, $\uFFFD]", pair));
        }
    }

    @Test
    void aBufferGrowsUpToTheLongestArray() {
        // 0.40 #63: past 1 GiB, twice its length was a negative `int`, and past 2 GiB so was the
        // length asked for, so that it did not grow.
        assertEquals(128, Writer.longer(64, 65));
        assertEquals(1000, Writer.longer(64, 1000));
        assertEquals(Writer.LONGEST, Writer.longer(1 << 30, (1L << 30) + 1));
        assertEquals(Writer.LONGEST, Writer.longer(Writer.LONGEST - 1, Writer.LONGEST));
        assertThrows(OutOfMemoryError.class,
                () -> Writer.longer(Writer.LONGEST, Writer.LONGEST + 1L));
        assertThrows(OutOfMemoryError.class, () -> Writer.longer(1 << 30, 1L << 31));
    }

    @Test
    void aCycleIsFoundInConstantTimePerLevel() {
        // Each level looked through those around it for itself, O(depth²): seconds for a cycle
        // 300,000 levels down (0.40 #10). One past 1,000 levels is now a value nested too deep,
        // refused there (0.41 #14).
        for (int levels : new int[] {20, 900, 300_000}) {
            List<Object> root = new ArrayList<>();
            List<Object> inside = root;
            for (int i = 1; i < levels; i++) {
                List<Object> inner = new ArrayList<>();
                inside.add(inner);
                inside = inner;
            }
            inside.add(root);
            RuntimeException cycle = assertTimeout(Duration.ofSeconds(1),
                    () -> assertThrows(RuntimeException.class,
                            () -> Bindings.of(Map.of("deep", root))));
            if (levels > 1_000) {
                assertEquals("U1001", assertInstanceOf(JlensException.class, cycle).code());
            } else {
                assertInstanceOf(IllegalArgumentException.class, cycle);
                assertTrue(cycle.getMessage().contains("Circular reference detected"),
                        cycle.getMessage());
            }
        }
        // A map or list met twice, not inside itself, is no cycle.
        List<Object> shared = List.of(1);
        List<Object> twice = new ArrayList<>();
        List<Object> at = twice;
        for (int i = 0; i < 40; i++) {
            List<Object> inner = new ArrayList<>(List.of(shared));
            at.add(inner);
            at = inner;
        }
        try (Bindings kept = Bindings.of(Map.of("twice", twice))) {
            assertEquals(true, evaluate("$exists($twice)", kept));
        }
    }

    /**
     * A client whose last order names its client, and so on: a view that makes its maps as they
     * are asked for, so that none is met twice, and gives up after 100,000 of them.
     */
    private static final class Endless extends AbstractMap<String, Object> {
        private final int[] made;

        Endless(int[] made) {
            this.made = made;
        }

        @Override
        public Set<Entry<String, Object>> entrySet() {
            if (++made[0] > 100_000) throw new IllegalStateException("nested without end");
            return Set.of(Map.entry("last", List.of(new Endless(made))));
        }
    }

    /** What writes a Java value whole for the C API, by name. */
    private static final Map<String, Consumer<Object>> WRITTEN = Map.of(
            "a variable", value -> Bindings.of(Map.of("x", value)).close(),
            "the input of an audit", value -> {
                try (Expression one = Expression.compile("1")) {
                    one.evaluateWithAudit(value);
                }
            },
            "the result of a host function", value -> {
                try (Bindings bindings =
                        Bindings.builder().function("f", 0, args -> value).build()) {
                    evaluate("1 + $count($f())", bindings);
                }
            },
            "an argument of a function", value -> {
                try (Bindings bindings = Bindings.builder().function("f", 1,
                        args -> ((JsonataFunction) args.get(0)).call(value)).build()) {
                    evaluate("$f(function($x) { $count($x) })", bindings);
                }
            });

    @Test
    void aViewThatNestsWithoutEndFailsWithU1001() {
        // Roadmap 0.41 #14: each of these wrote the value whole before the C API refused it past
        // 1,000 levels, so that entities that refer to each other filled the heap.
        WRITTEN.forEach((route, write) -> {
            int[] made = new int[1];
            JlensException error = assertThrows(JlensException.class,
                    () -> write.accept(new Endless(made)), route);
            assertEquals("U1001", error.code(), route);
            assertTrue(made[0] < 1_000, route + ": " + made[0] + " maps made");
        });
    }

    @Test
    void aValueNestsAThousandLevelsWhereverItIsWritten() {
        // The depth at which the writer stops is the C API's own: 1,000 maps and lists around a
        // value pass, and one more does not, with the message the C API gives it.
        WRITTEN.forEach((route, write) -> {
            for (Object inner : new Object[] {1, List.of(), Map.of()}) {
                Object value = inner;
                for (int i = 0; i < 1_000; i++) {
                    value = i % 2 == 0 ? List.of(value) : Map.of("a", value);
                }
                Object deepest = value;
                assertDoesNotThrow(() -> write.accept(deepest), route);
                JlensException error = assertThrows(JlensException.class,
                        () -> write.accept(List.of(deepest)), route);
                assertEquals("U1001", error.code(), route);
                assertEquals("A value is nested more than 1000 levels deep", error.getMessage());
                // A host function's result fails the evaluation where it is called.
                assertEquals(route.contains("result") ? OptionalInt.of(14) : OptionalInt.empty(),
                        error.position(), route);
            }
        });
    }

    @Test
    void bindingsClosedDuringAnEvaluationServeItUntilItReturns() {
        // Roadmap 0.37 #4: the evaluation's functions are its own from its start.
        Bindings[] holder = new Bindings[1];
        Bindings bindings = Bindings.builder()
                .function("close", 0, args -> {
                    holder[0].close();
                    return 1;
                })
                .function("one", 0, args -> 1)
                .build();
        holder[0] = bindings;
        assertEquals(2L, evaluate("$close() + $one()", bindings));
        assertThrows(IllegalStateException.class, () -> evaluate("$one()", bindings));
    }

    @Test
    void anOuterEvaluationKeepsItsFunctionsForANestedOne() {
        // Roadmap 0.38 #25: a host function closes its bindings and evaluates with others, whose
        // function calls a JSONata function of the outer evaluation, which calls $seven, of the
        // closed bindings: only the innermost evaluation's functions were looked up, and the
        // closed bindings threw.
        Bindings[] outer = new Bindings[1];
        outer[0] = Bindings.builder()
                .function("outer", 1, args -> {
                    outer[0].close();
                    JsonataFunction f = (JsonataFunction) args.get(0);
                    try (Bindings inner = Bindings.builder().function("inner", 0, a -> f.call()).build()) {
                        return evaluate("$inner()", inner);
                    }
                })
                .function("seven", 0, args -> 7)
                .build();
        assertEquals(7L, evaluate("$outer(function() { $seven() })", outer[0]));
    }

    @Test
    void anErrorOfAnOuterFunctionHasItsSpanInItsOwnSource() {
        // Roadmap 0.38 #33: $mid, called from a nested evaluation, took that evaluation's source,
        // "$inner()", for the offsets of the errors it received: 8 and 8 for 38 and 45.
        String source = "$outer(function() { $mid(function() { 1 + 'a' }) })";
        List<OptionalInt> spans = new ArrayList<>();
        try (Bindings outer = Bindings.builder()
                .function("outer", 1, args -> {
                    JsonataFunction f = (JsonataFunction) args.get(0);
                    try (Bindings inner = Bindings.builder().function("inner", 0, a -> f.call()).build()) {
                        return evaluate("$inner()", inner);
                    }
                })
                .function("mid", 1, args -> {
                    try {
                        return ((JsonataFunction) args.get(0)).call();
                    } catch (JlensException e) {
                        spans.addAll(List.of(e.position(), e.start(), e.end()));
                        return 0;
                    }
                })
                .build()) {
            assertEquals(0L, evaluate(source, outer));
        }
        assertEquals(List.of(OptionalInt.of(41), OptionalInt.of(38), OptionalInt.of(45)), spans);
    }

    @Test
    void aFailureOfAnOuterFunctionBelongsToItsOwnEvaluation() {
        // Roadmap 0.39 #26: the failure of an outer evaluation's function, called from a nested
        // one, was kept by the nested evaluation's host, which let it through with the outer
        // error's byte span, converted in "'é' & $inner()"; the outer evaluation then took it as
        // an exception, and its audit wrapped it in a cause.
        String nested = "'€€€€' & $outer(function() { 1 + 'a' })";
        String direct = "'€€€€' & $plain(function() { 1 + 'a' })";
        RateException boom = new RateException("The rate service is down");
        try (Bindings outer = Bindings.builder()
                        .function("outer", 1, args -> {
                            JsonataFunction f = (JsonataFunction) args.get(0);
                            try (Bindings inner = Bindings.builder()
                                    .function("inner", 0, a -> f.call())
                                    .build()) {
                                return evaluate("'é' & $inner()", inner);
                            }
                        })
                        .function("plain", 1, args -> ((JsonataFunction) args.get(0)).call())
                        .function("boom", 0, args -> {
                            throw boom;
                        })
                        .build();
                Expression n = Expression.compile(nested);
                Expression d = Expression.compile(direct);
                Expression thrown = Expression.compile("$outer(function() { $boom() })")) {
            // The exception of an outer function the nested evaluation ran is thrown as itself.
            assertSame(boom, assertThrows(RateException.class,
                    () -> thrown.evaluateFromJson((String) null, outer)));
            assertSame(boom, thrown.evaluateWithAudit(null, outer).error().getCause());
            JlensException expected = assertThrows(JlensException.class,
                    () -> d.evaluateFromJson((String) null, outer));
            assertEquals("T2002", expected.code());
            for (JlensException error : List.of(
                    assertThrows(JlensException.class, () -> n.evaluateFromJson((String) null, outer)),
                    n.evaluateWithAudit(null, outer).error())) {
                assertEquals(expected.code(), error.code());
                assertEquals(List.of(expected.position(), expected.start(), expected.end()),
                        List.of(error.position(), error.start(), error.end()));
                assertNull(error.getCause());
            }
        }
    }

    @Test
    void aNestedEvaluationLeavesTheFailuresOfTheOuterOne() {
        // Roadmap 0.40 #58: a host function catches the failure of a function it called, lets an
        // evaluation throw the same exception from a function of its own, and throws it again:
        // the numbers of both evaluations were in one table, so the outer error was the host
        // function's call, with the exception as its cause, not the operand that failed.
        String source = "'é' & $outer(function() { 'x' + 1 })";
        RateException boom = new RateException("The rate service is down");
        try (Expression again = Expression.compile("$run(function() { $throw() })");
                Expression operand = Expression.compile(source);
                Expression host = Expression.compile("'é' & $outer(function() { 1 + $boom() })");
                Bindings outer = Bindings.builder()
                        .function("outer", 1, args -> {
                            try {
                                return ((JsonataFunction) args.get(0)).call();
                            } catch (Exception e) {
                                try (Bindings inner = Bindings.builder()
                                        .function("run", 1, a -> ((JsonataFunction) a.get(0)).call())
                                        .function("throw", 0, a -> {
                                            throw e;
                                        })
                                        .build()) {
                                    assertSame(e, assertThrows(e.getClass(),
                                            () -> again.evaluateFromJson((String) null, inner)));
                                    assertSame(e, again.evaluateWithAudit(null, inner).error()
                                            .getCause());
                                }
                                throw e;
                            }
                        })
                        .function("boom", 0, args -> {
                            throw boom;
                        })
                        .build()) {
            for (JlensException error : List.of(
                    assertThrows(JlensException.class,
                            () -> operand.evaluateFromJson((String) null, outer)),
                    operand.evaluateWithAudit(null, outer).error())) {
                assertEquals("T2001", error.code());
                assertEquals(Optional.of("+"), error.token());
                assertEquals(source.indexOf("'x'"), error.start().getAsInt());
                assertNull(error.getCause());
            }
            // An exception of the outer evaluation's own keeps the place it was thrown at.
            assertSame(boom, assertThrows(RateException.class,
                    () -> host.evaluateFromJson((String) null, outer)));
            JlensException error = host.evaluateWithAudit(null, outer).error();
            assertSame(boom, error.getCause());
            assertEquals(Optional.of("boom"), error.token());
        }
    }

    private static final Bindings FUNCTIONS = Bindings.builder()
            .function("add", 2, args -> number(args.get(0)) + number(args.get(1)))
            .function("args", 1, args -> new ArrayList<>(args))
            .function("types", 0, args -> args.stream()
                    .map(a -> a == null ? "null" : a.getClass().getSimpleName())
                    .toList())
            .function("two", 2, args -> List.of(args.get(0), args.get(1)))
            .function("pair", 0, args -> List.of(Map.of("a", 1), Map.of("a", 2)))
            .function("nothing", 0, args -> null)
            .value("rate", 0.5)
            .build();

    @Test
    void hostFunctionsInTheBindings() {
        assertEquals(3L, evaluate("$add(1, 2)", FUNCTIONS));
        try (Expression expression = Expression.compile("$add(price, $rate)")) {
            assertEquals(2.5, expression.evaluate(Map.of("price", 2), FUNCTIONS));
        }
        List<Object> given = new ArrayList<>();
        given.add(1L);
        given.add("a");
        given.add(null);
        given.add(Map.of("k", List.of(1L)));
        assertEquals(given, evaluate("$args(1, 'a', missing, {'k': [1]})", FUNCTIONS));
        assertEquals(List.of("JsonataFunction", "JsonataFunction", "Long"),
                evaluate("$types($add, function($x) { $x }, 1)", FUNCTIONS));
        assertEquals(List.of(1L, 2L), evaluate("$pair().a", FUNCTIONS));
        assertNull(evaluate("$nothing()", FUNCTIONS));
        assertEquals(false, evaluate("$exists($nothing())", FUNCTIONS));
        // The arity is what higher-order functions use.
        assertEquals(List.of(List.of(5L), List.of(6L)), evaluate("$map([5, 6], $args)", FUNCTIONS));
        assertEquals(List.of(List.of(5L, 0L), List.of(6L, 1L)), evaluate("$map([5, 6], $two)", FUNCTIONS));
        assertEquals(42L, evaluate("$add(?, 1)(41)", FUNCTIONS));
        assertEquals("function", evaluate("$type($add)", FUNCTIONS));
        assertEquals(1L, evaluate("$sum([1])", FUNCTIONS));
        Bindings mine = Bindings.builder().function("sum", 0, args -> "mine").build();
        assertEquals("mine", evaluate("$sum([1])", mine), "bindings take precedence over built-ins");
        try (Expression expression = Expression.compile("$pair()[0]");
                Document document = Document.fromJson("{}")) {
            assertEquals("{\"a\":1}", expression.evaluateJson("{}", FUNCTIONS));
            assertEquals("{\"a\":1}", expression.evaluateJson(document, FUNCTIONS));
            assertEquals(Map.of("a", 1L), expression.evaluate(document, FUNCTIONS));
        }
        // A name holds a value or a function: binding one replaces the other.
        Bindings replaced = Bindings.builder().value("f", 1).function("f", 0, args -> 2).build();
        assertEquals(2L, evaluate("$f()", replaced));
        Bindings back = Bindings.builder().function("f", 0, args -> 2).value("f", 1).build();
        assertEquals(1L, evaluate("$f", back));
    }

    @Test
    void signaturesAreChecked() {
        Bindings tax = Bindings.builder()
                .function("tax", "<n-n?:n>", args -> number(args.get(0))
                        * (args.get(1) == null ? 0.25 : number(args.get(1))))
                .build();
        try (Expression expression = Expression.compile("$tax(100) + price.$tax()")) {
            assertEquals(27L, expression.evaluate(Map.of("price", 8), tax));
        }
        assertEquals("T1006", assertThrows(JlensException.class, () -> evaluate("$tax('x')", Bindings.NONE)).code());
        Bindings typed = Bindings.builder().function("$tax", "<n:n>", args -> args.get(0)).build();
        JlensException error = assertThrows(JlensException.class, () -> evaluate("$tax('x')", typed));
        assertEquals("T0410", error.code());
        assertEquals(OptionalInt.of(5), error.position());
        assertEquals("tax", error.token().orElseThrow());
        JlensException invalid = assertThrows(JlensException.class,
                () -> Bindings.builder().function("f", "<n<s>:n>", args -> 1).build());
        assertTrue(invalid.code().startsWith("S04"), invalid.code());
        assertThrows(IllegalArgumentException.class, () -> Bindings.builder().function("f", -1, args -> 1));
        // One set of bindings serves every thread.
        try (Expression expression = Expression.compile("$tax(100) + price.$tax()");
                ExecutorService pool = Executors.newVirtualThreadPerTaskExecutor()) {
            List<Future<Object>> results = new ArrayList<>();
            for (int i = 0; i < 64; i++) results.add(pool.submit(() -> expression.evaluate(Map.of("price", 8), tax)));
            for (Future<Object> result : results) assertEquals(27L, result.get());
        } catch (Exception e) {
            throw new AssertionError(e);
        }
    }

    @Test
    void exceptionsOfHostFunctionsAreThrownAgain() {
        RateException failing = new RateException("The rate service is down");
        Bindings rate = Bindings.builder().function("rate", 0, args -> { throw failing; }).build();
        try (Expression expression = Expression.compile("1 + $rate()");
                Document document = Document.fromJson("{}")) {
            assertSame(failing, assertThrows(RateException.class, () -> expression.evaluateFromJson((String) null, rate)));
            assertSame(failing, assertThrows(RateException.class, () -> expression.evaluateJson((String) null, rate)));
            assertSame(failing, assertThrows(RateException.class, () -> expression.evaluate(document, rate)));
            assertSame(failing, assertThrows(RateException.class, () -> expression.evaluate(Map.of(), rate)));
            // An Error goes through too.
            AssertionError thrown = new AssertionError("interrupted");
            Bindings interrupt = Bindings.builder().function("rate", 0, args -> { throw thrown; }).build();
            assertSame(thrown, assertThrows(AssertionError.class, () -> expression.evaluateFromJson((String) null, interrupt)));
            // A result that is not a JSON value fails like a thrown exception.
            Map<String, Object> cyclic = new HashMap<>();
            cyclic.put("self", cyclic);
            Bindings returningCycle = Bindings.builder().function("rate", 0, args -> cyclic).build();
            IllegalArgumentException cycle = assertThrows(IllegalArgumentException.class,
                    () -> expression.evaluateFromJson((String) null, returningCycle));
            assertTrue(cycle.getMessage().contains("the result of $rate"), cycle.getMessage());
            Bindings returningDate = Bindings.builder().function("rate", 0, args -> new Date()).build();
            assertThrows(IllegalArgumentException.class, () -> expression.evaluateFromJson((String) null, returningDate));
        }
        // An exception wrapped by $eval is the error of $eval.
        assertEquals("D3121", assertThrows(JlensException.class, () -> evaluate("$eval('$rate()')", rate)).code());
        // Expressions evaluated by a host function have their own functions and exceptions.
        try (Expression inner = Expression.compile("$g()")) {
            Bindings twenty = Bindings.builder().function("g", 0, args -> 20).build();
            Bindings nested = Bindings.builder()
                    .function("f", 0, args -> number(inner.evaluateFromJson((String) null, twenty)) + 1)
                    .build();
            assertEquals(42L, evaluate("$f() * 2", nested));
            Bindings failingInside = Bindings.builder()
                    .function("f", 0, args -> inner.evaluateFromJson((String) null,
                            Bindings.builder().function("g", 0, a -> { throw failing; }).build()))
                    .build();
            assertSame(failing, assertThrows(RateException.class, () -> evaluate("$f()", failingInside)));
        }
    }

    /** An exception whose code, its class's name, is the C API's for a closed object. */
    static final class U2002 extends RuntimeException {
        @java.io.Serial
        private static final long serialVersionUID = 1L;
    }

    @Test
    void aHostExceptionWithTheCodeOfAClosedObjectIsThrownAsItself() {
        // U2002 became an IllegalStateException before the host's exception was looked for
        // (0.38 #7).
        U2002 named = new U2002();
        JlensException coded = JlensException.fromEnvelope("{\"code\":\"U2002\",\"message\":\"gone\"}");
        for (RuntimeException thrown : List.of(named, coded)) {
            Bindings failing = Bindings.builder().function("f", 0, args -> { throw thrown; }).build();
            assertSame(thrown, assertThrows(RuntimeException.class, () -> evaluate("$f()", failing)));
            assertSame(thrown, assertThrows(RuntimeException.class,
                    () -> evaluate("$apply($f)", Bindings.builder()
                            .function("f", 0, args -> { throw thrown; })
                            .function("apply", 1, args -> ((JsonataFunction) args.get(0)).call())
                            .build())));
        }
    }

    @Test
    void anExceptionKeptForALaterCallIsThrownAgain() {
        // The C API forgets the errors of a host function's calls once it returns: an error kept
        // and thrown by a later call came back as a bare "Exception" (0.38 #7).
        List<Throwable> kept = new ArrayList<>();
        Bindings keeping = Bindings.builder()
                .function("keep", 1, args -> {
                    try {
                        return ((JsonataFunction) args.get(0)).call();
                    } catch (JlensException | RateException e) {
                        kept.add(e);
                        return null;
                    }
                })
                .function("rethrow", 0, args -> { throw Host.sneaky(kept.getLast()); })
                .function("rate", 0, args -> { throw new RateException("down"); })
                .build();
        JlensException error = assertThrows(JlensException.class,
                () -> evaluate("($keep(function() { $error('no') }); $rethrow())", keeping));
        assertSame(kept.getLast(), error);
        assertEquals("D3137", error.code());
        RateException down = assertThrows(RateException.class,
                () -> evaluate("($keep($rate); $rethrow())", keeping));
        assertSame(kept.getLast(), down);
        // Thrown again by the call that kept it, the error is let through as it was.
        Bindings through = Bindings.builder()
                .function("apply", 1, args -> {
                    try {
                        return ((JsonataFunction) args.get(0)).call();
                    } catch (JlensException e) {
                        throw e;
                    }
                })
                .build();
        JlensException typed = assertThrows(JlensException.class,
                () -> evaluate("$apply(function() { 1 + 'a' })", through));
        assertEquals("T2002", typed.code());
        assertEquals(OptionalInt.of(23), typed.position());
    }

    /** {@code $try($f)}: $f(), its exceptions caught and added to {@code caught}. */
    private static HostFunction trying(Consumer<Throwable> caught) {
        return args -> {
            try {
                return ((JsonataFunction) args.get(0)).call();
            } catch (JlensException | RateException e) {
                caught.accept(e);
                return null;
            }
        };
    }

    @Test
    void theExceptionsThatHostFunctionsCatchAreNotKept() {
        // Each was kept until the evaluation ended, in Java and in the C API: 400,000 took 400 MB
        // of the heap and 220 of native memory (0.41 #15).
        List<WeakReference<Throwable>> caught = new ArrayList<>();
        int[] kept = {0};
        try (Bindings bindings = Bindings.builder()
                .function("try", 1, trying(e -> caught.add(new WeakReference<>(e))))
                .function("rate", 0, args -> { throw new RateException("down"); })
                .function("kept", 0, args -> {
                    long deadline = System.nanoTime() + Duration.ofSeconds(20).toNanos();
                    do {
                        System.gc();
                        kept[0] = (int) caught.stream().filter(e -> e.get() != null).count();
                    } while (kept[0] > 16 && System.nanoTime() < deadline);
                    return null;
                })
                .build()) {
            evaluate("([1..200].$try(function() { $ % 2 = 0 ? $rate() : 'a' * 1 }); $kept())", bindings);
        }
        assertEquals(200, caught.size());
        assertTrue(kept[0] <= 16, kept[0] + " of 200");
    }

    @Test
    void anErrorLetThroughIsTheSameOneWithItsPlace() {
        // The evaluation threw another, without what the host function had added to it (0.41 #15).
        IllegalStateException suppressed = new IllegalStateException("closing failed");
        List<Throwable> thrown = new ArrayList<>();
        try (Bindings bindings = Bindings.builder()
                .function("call", 2, args -> {
                    try {
                        return ((JsonataFunction) args.get(0)).call(args.get(1));
                    } catch (JlensException e) {
                        e.addSuppressed(suppressed);
                        thrown.add(e);
                        throw e;
                    }
                })
                .build()) {
            JlensException placed = assertThrows(JlensException.class,
                    () -> evaluate("$call(function($x) { $x + 'a' }, 1)", bindings));
            assertSame(thrown.getLast(), placed);
            assertEquals(List.of(suppressed), List.of(placed.getSuppressed()));
            assertEquals(OptionalInt.of(25), placed.position());
            // Through two host functions.
            JlensException twice = assertThrows(JlensException.class,
                    () -> evaluate("$call(function($x) { $call($error, 'no') }, 1)", bindings));
            assertEquals("D3137", twice.code());
            assertEquals("no", twice.getMessage());
            assertEquals(Optional.of("call"), twice.token());
            assertEquals(OptionalInt.of(26), twice.position());
            // The error of a call without a place gets that of the host function's call, in a new
            // exception, as one never changes; so does an audit's.
            String source = "$call($uppercase, 1)";
            try (Expression expression = Expression.compile(source)) {
                for (JlensException error : List.of(
                        assertThrows(JlensException.class,
                                () -> expression.evaluateFromJson((String) null, bindings)),
                        expression.evaluateWithAudit(null, bindings).error())) {
                    assertEquals("T0410", error.code());
                    assertEquals("Argument 1 of function \"call\" does not match function signature",
                            error.getMessage());
                    assertEquals(OptionalInt.of(6), error.position());
                    assertEquals(OptionalInt.of(0), error.start());
                    assertEquals(OptionalInt.of(source.length()), error.end());
                    assertEquals(Optional.of("call"), error.token());
                    assertNull(error.getCause());
                }
            }
            assertEquals(OptionalInt.empty(), ((JlensException) thrown.getLast()).position());
        }
    }

    @Test
    void anErrorOlderThanTheLastIsAnExceptionOfTheHostFunctions() {
        // The last eight errors of the functions called are the evaluation's own when they are
        // let through, as its audit shows, which gives any other as a cause (0.41 #15).
        for (int others : new int[] {0, 7, 8, 100}) {
            for (String failing : List.of("'a' * 1", "$rate()")) {
                List<Throwable> caught = new ArrayList<>();
                String source = "($try(function() { " + failing + " }); [1.." + others
                        + "].$try(function() { $error('other') }); $rethrow())";
                try (Expression expression = Expression.compile(source);
                        Bindings bindings = Bindings.builder()
                                .function("try", 1, trying(caught::add))
                                .function("rethrow", 0, args -> { throw Host.sneaky(caught.getFirst()); })
                                .function("rate", 0, args -> { throw new RateException("down"); })
                                .build()) {
                    Throwable thrown = assertThrows(RuntimeException.class,
                            () -> expression.evaluateFromJson((String) null, bindings));
                    assertSame(caught.getFirst(), thrown, source);
                    caught.clear();
                    JlensException audited = expression.evaluateWithAudit(null, bindings).error();
                    boolean own = failing.startsWith("'a'") && others < 8;
                    assertSame(own ? null : caught.getFirst(), audited.getCause(), source);
                    int at = others < 8 ? source.indexOf(failing) : source.indexOf("$rethrow");
                    assertEquals(OptionalInt.of(at), audited.start(), source);
                }
            }
        }
    }

    @Test
    void asynchronousHostFunctionsFailWithU1002() {
        Bindings fetch = Bindings.builder()
                .function("fetch", 0, args -> CompletableFuture.completedFuture(1))
                .build();
        JlensException error = assertThrows(JlensException.class, () -> evaluate("$fetch()", fetch));
        assertEquals("U1002", error.code());
        assertEquals("fetch", error.token().orElseThrow());
        assertTrue(error.getMessage().contains("$fetch"), error.getMessage());
    }

    private static Object safe(JsonataFunction f) {
        try {
            return f.call();
        } catch (JlensException e) {
            return e.code();
        }
    }

    private static final Bindings CALLING = Bindings.builder()
            .function("apply", 1, args -> ((JsonataFunction) args.get(0))
                    .call(args.subList(1, args.size()).toArray()))
            .function("shape", 1, args -> List.of(args.get(0).getClass().getSimpleName(),
                    ((JsonataFunction) args.get(0)).arity()))
            .function("safe", 1, args -> safe((JsonataFunction) args.get(0)))
            .function("give", 1, args -> ((JsonataFunction) args.get(0))
                    .call((JsonataFunction) args.get(0), List.of(2)))
            .function("add", 2, args -> number(args.get(0)) + number(args.get(1)))
            .function("rate", 0, args -> { throw new RateException("down"); })
            .build();

    @Test
    void hostFunctionsCallTheFunctionsTheyReceive() {
        assertEquals(3L, evaluate("$apply(function($x, $y) { $x + $y }, 1, 2)", CALLING));
        assertEquals("A", evaluate("$apply($uppercase, 'a')", CALLING));
        assertEquals("bc", evaluate("$apply($substring(?, 1), 'abc')", CALLING));
        assertEquals("A", evaluate("$apply($uppercase ~> $trim, ' a ')", CALLING));
        assertEquals(3L, evaluate("$apply($add, 1, 2)", CALLING));
        assertEquals(6L, evaluate("($n := 5; $apply(function() { $n + 1 }))", CALLING));
        assertEquals(List.of("JsonataFunction", 2L), evaluate("$shape(function($a, $b) { 0 })", CALLING));
        assertEquals("null", evaluate("$apply($string)", CALLING));
        assertEquals(Map.of("a", List.of(2L)),
                evaluate("$give(function($f, $a) { {'f': $type($f), 'a': $a} })", CALLING));
        assertNull(evaluate("$apply(function() { $uppercase })", CALLING));
        // null stands for undefined.
        Object[] none = {null};
        Bindings undefined = Bindings.builder()
                .function("f", 1, args -> ((JsonataFunction) args.get(0)).call(none))
                .build();
        assertEquals(false, evaluate("$f(function($x) { $exists($x) })", undefined));
        Bindings twice = Bindings.builder()
                .function("twice", "<fx:x>", args -> {
                    JsonataFunction f = (JsonataFunction) args.get(0);
                    return f.call(f.call(args.get(1)));
                })
                .build();
        assertEquals(18L, evaluate("$twice(function($n) { $n * 3 }, 2)", twice));
        // Errors are thrown with their codes; the host function may catch them or let them through.
        assertEquals("D3137", evaluate("$safe(function() { $error('no') })", CALLING));
        JlensException error = assertThrows(JlensException.class,
                () -> evaluate("$apply(function() { $error('no') })", CALLING));
        assertEquals("D3137", error.code());
        assertEquals("no", error.getMessage());
        JlensException typed = assertThrows(JlensException.class,
                () -> evaluate("$apply(function() { 1 + 'a' })", CALLING));
        assertEquals("T2002", typed.code());
        assertEquals(OptionalInt.of(23), typed.position(), "the position inside the lambda");
        RateException down = assertThrows(RateException.class, () -> evaluate("$apply($rate)", CALLING));
        assertEquals("down", down.getMessage());
        Options shallow = Options.builder().maxDepth(50).build();
        assertEquals("D1011", assertThrows(JlensException.class,
                () -> evaluate("($f := function($n) { $apply($f, $n + 1) }; $f(0))", CALLING, shallow)).code());
    }

    /**
     * What a call's area does not hold at first (0.40 #47): arguments, a reply, and the
     * arguments and the reply of a function the host function calls, each past its 4 KiB; the
     * area of an outer call made larger from a host function of an evaluation inside it, and
     * used by the outer call afterwards.
     */
    @Test
    void argumentsAndRepliesLargerThanACallsAreaCross() {
        JsonataFunction[] kept = new JsonataFunction[1];
        Bindings[] own = new Bindings[1];
        try (Bindings bindings = Bindings.builder()
                .function("long", 1, args -> "x".repeat(((Number) args.get(0)).intValue()))
                .function("size", 1, args -> ((String) args.get(0)).length())
                .function("apply", "<fx:x>",
                        args -> ((JsonataFunction) args.get(0)).call(args.get(1)))
                .function("grow", 1, args -> {
                    JsonataFunction f = (JsonataFunction) args.get(0);
                    String large = (String) f.call("a".repeat(5_000));
                    String small = (String) f.call("b".repeat(100));
                    return large.length() + small.length();
                })
                .function("outer", 1, args -> {
                    kept[0] = (JsonataFunction) args.get(0);
                    try (Expression nested = Expression.compile("$length($inner())")) {
                        Object inside = nested.evaluateFromJson((String) null, own[0]);
                        return ((Number) inside).longValue() + ((String) kept[0].call("d")).length();
                    }
                })
                .function("inner", 0, args -> kept[0].call("c".repeat(6_000)))
                .build()) {
            own[0] = bindings;
            assertEquals(100_000L, evaluate("$length($long(100000))", bindings));
            assertEquals(100_000L, evaluate("$size($long(100000))", bindings));
            assertEquals(200_000L, evaluate(
                    "$length($apply(function($n) { $long($n) & $long($n) }, 100000))", bindings));
            assertEquals(10_200L, evaluate("$grow(function($s) { $s & $s })", bindings));
            assertEquals(12_002L, evaluate("$outer(function($s) { $s & $s })", bindings));
            // And a small call after them.
            assertEquals(3L, evaluate("$size('abc')", bindings));
        }
    }

    @Test
    void aFunctionCalledOutsideItsHostFunctionFailsWithU1005() {
        List<JsonataFunction> kept = new ArrayList<>();
        Bindings keep = Bindings.builder()
                .function("keep", 1, args -> {
                    JsonataFunction f = (JsonataFunction) args.get(0);
                    kept.add(f);
                    return f.call(1);
                })
                .build();
        assertEquals(2L, evaluate("$keep(function($x) { $x + 1 })", keep));
        JlensException late = assertThrows(JlensException.class, () -> kept.getFirst().call(1));
        assertEquals("U1005", late.code());
        assertEquals("keep", late.token().orElseThrow());
        // From another thread while the host function runs: U1005 too.
        Bindings other = Bindings.builder()
                .function("other", 1, args -> {
                    try (ExecutorService pool = Executors.newSingleThreadExecutor()) {
                        return pool.submit(() -> safe((JsonataFunction) args.get(0))).get();
                    } catch (Exception e) {
                        throw new IllegalStateException(e);
                    }
                })
                .build();
        assertEquals("U1005", evaluate("$other(function() { 1 })", other));
        // Called again while it runs, through another host function: an error, not a crash.
        List<JsonataFunction> stash = new ArrayList<>();
        Bindings reentry = Bindings.builder()
                .function("outer", 1, args -> {
                    stash.add((JsonataFunction) args.get(0));
                    return stash.getFirst().call();
                })
                .function("inner", 0, args -> stash.getFirst().call())
                .build();
        assertEquals("U1001", assertThrows(JlensException.class,
                () -> evaluate("$outer(function() { $inner() })", reentry)).code());
    }

    @Test
    void functionsAreCalledWithEveryKindOfInput() {
        try (Expression expression = Expression.compile("$apply(function($x) { $x * 2 }, a)");
                Document document = Document.fromJson("{\"a\": 5}")) {
            assertEquals("8", expression.evaluateJson("{\"a\": 4}", CALLING));
            assertEquals(10L, expression.evaluate(document, CALLING));
            Map<String, Object> input = new LinkedHashMap<>();
            input.put("a", 6);
            assertEquals(12L, expression.evaluate(input, CALLING));
        }
        // A function's arguments can be any JSON value, and so can its result.
        Map<String, Object> value = new LinkedHashMap<>();
        value.put("list", List.of(1, "two", 3.5, true));
        value.put("none", null);
        Bindings identity = Bindings.builder().function("id", 1, args -> args.getFirst()).build();
        Map<String, Object> expected = new LinkedHashMap<>();
        expected.put("list", List.of(1L, "two", 3.5, true));
        expected.put("none", null);
        assertEquals(expected, evaluate("$apply(function($v) { $v }, $value)",
                Bindings.builder().value("value", value)
                        .function("apply", 2, args -> ((JsonataFunction) args.get(0)).call(args.get(1)))
                        .build()));
        assertEquals(expected, evaluate("$id({'list': [1, 'two', 3.5, true], 'none': null})", identity));
        Object result = evaluate("$apply(function() { {'a': [1, {'b': null}]} })", CALLING);
        assertInstanceOf(LinkedHashMap.class, result);
        assertFalse(((Map<?, ?>) result).isEmpty());
    }

    /**
     * A host function that evaluates, while the evaluation that called it holds its thread's
     * scratch buffer (roadmap 0.26 #10), and the reply of each reaches its own caller.
     */
    @Test
    void aHostFunctionEvaluatesInside() {
        try (Expression inner = Expression.compile("$string(n * 2)");
                Bindings outer = Bindings.builder()
                        .function("inner", 1, args -> inner.evaluate(Map.of("n", args.get(0))))
                        .build();
                Expression expression = Expression.compile("[$inner(1), $inner(2)] & '/' & n")) {
            for (int i = 0; i < 100; i++) {
                assertEquals("[\"2\",\"4\"]/" + i, expression.evaluate(Map.of("n", i), outer));
            }
        }
    }
}
