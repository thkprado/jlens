package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.math.BigDecimal;
import java.math.BigInteger;
import java.util.AbstractMap;
import java.util.AbstractSet;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Date;
import java.util.HashMap;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.LinkedList;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Supplier;
import java.util.stream.Stream;
import org.junit.jupiter.api.Test;

/** Java objects as input, read one level at a time through the C API's reader (0.25 #6). */
class SourceTest {
    private static Object evaluate(String expression, Object input) {
        try (Expression compiled = Expression.compile(expression)) {
            return compiled.evaluate(input);
        }
    }

    private static String code(String expression, Object input) {
        return assertThrows(JlensException.class, () -> evaluate(expression, input)).code();
    }

    private static Map<String, Object> items() {
        Map<String, Object> pen = new LinkedHashMap<>();
        pen.put("name", "pen");
        pen.put("price", 1.5);
        pen.put("tags", List.of("a", "b"));
        Map<String, Object> ink = new HashMap<>();
        ink.put("name", "ink");
        ink.put("price", 4);
        ink.put("stock", null);
        return Map.of("items", List.of(pen, ink));
    }

    @Test
    void pathsIndexesAndFunctions() {
        Map<String, Object> input = items();
        assertEquals("pen", evaluate("items[0].name", input));
        assertEquals("ink", evaluate("($i := 1; items[$i].name)", input));
        assertEquals(5.5, evaluate("$sum(items.price)", input));
        assertEquals(List.of("ink"), evaluate("[items[price > 2].name]", input));
        assertEquals(2L, evaluate("$count(items)", input));
        assertEquals(List.of("a", "b"), evaluate("items.tags", input));
        assertNull(evaluate("items[1].stock", input), "null");
        assertNull(evaluate("items[1].missing", input), "undefined");
        assertEquals("{\"name\":\"pen\",\"price\":1.5,\"tags\":[\"a\",\"b\"]}",
                evaluate("$string(items[0])", input), "the map's order");
    }

    @Test
    void eachTypeIsReadAsItsJsonValue() {
        Map<String, Object> input = new LinkedHashMap<>();
        input.put("int", 1);
        input.put("long", 1L << 40);
        input.put("short", (short) -2);
        input.put("byte", (byte) 3);
        input.put("double", 0.25);
        input.put("float", 0.5f);
        input.put("big", new BigInteger("100000000000000000000"));
        input.put("decimal", new BigDecimal("1.75"));
        input.put("nan", Double.NaN);
        input.put("infinite", Float.NEGATIVE_INFINITY);
        input.put("string", "é😀");
        input.put("true", true);
        input.put("null", null);
        input.put("linked", new LinkedList<>(List.of(1, 2, 3)));
        String expected = "{\"int\":1,\"long\":1099511627776,\"short\":-2,\"byte\":3,\"double\":0.25,"
                + "\"float\":0.5,\"big\":100000000000000000000,\"decimal\":1.75,\"nan\":null,"
                + "\"infinite\":null,\"string\":\"é😀\",\"true\":true,\"null\":null,\"linked\":[1,2,3]}";
        assertEquals(expected, evaluate("$string($)", input));
        assertEquals(3L, evaluate("linked[2]", input), "a list that is not random access");
        assertEquals("x", evaluate("$", "x"), "a string is a JSON string");
        assertEquals(2L, evaluate("$ + 1", 1));
        assertNull(evaluate("$", null));
        assertEquals(Boolean.TRUE, evaluate("$not($)", false));
    }

    @Test
    void otherObjectsFailWithU1004() {
        assertEquals("U1004", code("$", new Date()));
        assertEquals("U1004", code("a", Map.of("a", new Object())));
        assertEquals("U1004", code("$string($)", Map.of(1, "one")), "a key that is not a string");
        assertEquals("U1004", code("$string($)", List.of(new int[] {1})));
        JlensException error = assertThrows(JlensException.class,
                () -> evaluate("a", Map.of("a", new StringBuilder("x"))));
        assertTrue(error.getMessage().contains("java.lang.StringBuilder"), error.getMessage());
        // Only what the evaluation reads is checked.
        assertEquals(1L, evaluate("a", Map.of("a", 1, "b", new Object())));
    }

    /** A list whose size cannot be told. */
    private static final class Sizeless extends java.util.AbstractList<Object>
            implements java.util.RandomAccess {
        @Override
        public Object get(int index) {
            return index;
        }

        @Override
        public int size() {
            throw new IllegalStateException("no size");
        }
    }

    @Test
    void aListWhoseSizeThrowsFailsWithU1004() {
        // The length failed as a level, whose handle $count gave (0.38 #7).
        assertEquals("U1004", code("$count(l)", Map.of("l", new Sizeless())));
        assertEquals("U1004", code("l[0]", Map.of("l", new Sizeless())));
        assertEquals("U1004", code("$count($)", new Sizeless()));
    }

    @Test
    void aFunctionOfAnOuterEvaluationReadsItsOwnInput() {
        // Called from an evaluation nested in a host function, a function of the outer one read
        // through the nested one's reader, the one Reader.CURRENT held (0.38 #7).
        List<String> outer = new ArrayList<>();
        List<String> inner = new ArrayList<>();
        for (int i = 0; i < 20; i++) {
            outer.add("outer " + i);
            inner.add("inner " + i);
        }
        try (Expression nested = Expression.compile("$h() & ' / ' & items[17]")) {
            Bindings bindings = Bindings.builder()
                    .function("f", 1, args -> {
                        JsonataFunction g = (JsonataFunction) args.get(0);
                        Bindings calling = Bindings.builder().function("h", 0, a -> g.call()).build();
                        return nested.evaluate(Map.of("items", inner), calling);
                    })
                    .build();
            assertEquals("outer 16 / inner 17", evaluate(
                    "$f(function() { items[16] })", Map.of("items", outer), bindings));
        }
    }

    private static Object evaluate(String expression, Object input, Bindings bindings) {
        try (Expression compiled = Expression.compile(expression)) {
            return compiled.evaluate(input, bindings);
        }
    }

    @Test
    void nullIsJsonNullWhicheverOverloadJavaPicks() {
        // Java picks evaluate(Document) for evaluate(null): a NullPointerException (0.38 #7).
        try (Expression type = Expression.compile("$type($)")) {
            assertEquals("null", type.evaluate(null));
            assertEquals("null", type.evaluate(null, Options.DEFAULTS));
            assertEquals("null", type.evaluate(null, Bindings.NONE));
            assertEquals("null", type.evaluate((Object) null));
        }
    }

    @Test
    void cyclesFailWithU1004() {
        Map<String, Object> cycle = new HashMap<>();
        cycle.put("self", cycle);
        List<Object> list = new ArrayList<>();
        list.add(list);
        assertEquals("U1004", code("$string($)", cycle));
        assertEquals("U1004", code("self.self", cycle));
        assertEquals("U1004", code("$[0][0]", list));
        assertEquals("U1004", code("$string($)", List.of(Map.of("l", list))));
        // A value met twice, not inside itself, is no cycle.
        List<Integer> shared = List.of(1);
        assertEquals("[[1],[1]]", evaluate("$string($)", List.of(shared, shared)));
        assertSame(cycle, evaluate("$", cycle), "returned as is, never read");
    }

    @Test
    void fieldsTheAnalysisDoesNotSeeAreReadToo() {
        // The analysis takes $exists for the built-in, which reads none of the fields of its
        // argument, so that `a` is written with none; bound to a host function, it gets them all.
        Bindings bindings = Bindings.builder().function("exists", 1, args -> args.get(0)).build();
        try (Expression expression = Expression.compile("$exists(a)")) {
            Map<String, Object> a = Map.of("b", 1L, "c", List.of(2L));
            assertEquals(a, expression.evaluate(Map.of("a", a), bindings));
        }
    }

    @Test
    void theInputUnchangedIsReturnedAsItself() {
        Map<String, Object> input = items();
        assertSame(input, evaluate("$", input));
        List<?> items = (List<?>) input.get("items");
        assertSame(items, evaluate("items", input));
        assertSame(items.get(0), evaluate("items[0]", input));
        assertSame(((Map<?, ?>) items.get(0)).get("tags"), evaluate("items[0].tags", input));
        List<?> filtered = (List<?>) evaluate("items[price > 0]", input);
        assertSame(items.get(0), filtered.get(0), "an array built, its items the input's");
        assertSame(items.get(1), filtered.get(1));
        Map<?, ?> copy = (Map<?, ?>) evaluate("items[0] ~> |$|{'name': 'x'}|", input);
        assertEquals("x", copy.get("name"));
        assertEquals("pen", ((Map<?, ?>) items.get(0)).get("name"), "the input is not modified");
        Map<String, Object> merged = new LinkedHashMap<>();
        merged.put("a", 1L);
        assertEquals(merged, evaluate("$merge([$])", Map.of("a", 1)), "a new map");
    }

    /**
     * A view of {@code stored} with one more field, {@code name}, whose value is computed each
     * time it is asked for. {@link AbstractMap} makes {@code get}, {@code containsKey} and
     * {@code size} from {@code entrySet}, so that the four agree, and its {@code get} computes
     * the value of the field it is asked for alone.
     */
    private static final class View extends AbstractMap<String, Object> {
        private final Map<String, Object> stored;
        private final String name;
        private final Supplier<Object> value;
        /** How many times the field was computed. */
        private int computed;

        View(Map<String, Object> stored, String name, Supplier<Object> value) {
            this.stored = stored;
            this.name = name;
            this.value = value;
        }

        @Override
        public Set<Entry<String, Object>> entrySet() {
            Entry<String, Object> field = new Entry<>() {
                @Override
                public String getKey() {
                    return name;
                }

                @Override
                public Object getValue() {
                    computed++;
                    return value.get();
                }

                @Override
                public Object setValue(Object replaced) {
                    throw new UnsupportedOperationException();
                }
            };
            return new AbstractSet<>() {
                @Override
                public Iterator<Entry<String, Object>> iterator() {
                    return Stream.concat(stored.entrySet().stream(), Stream.of(field)).iterator();
                }

                @Override
                public int size() {
                    return stored.size() + 1;
                }
            };
        }
    }

    @Test
    void aMapMayComputeItsValuesWhenAskedForThem() {
        // A small map is written with its contents; a larger one is asked for each field, or
        // for all of them.
        for (int fields : new int[] {2, 40}) {
            Map<String, Object> stored = new LinkedHashMap<>();
            for (int i = 0; i < fields; i++) stored.put("f" + i, (long) i);
            View view = new View(stored, "total", () -> 7L);
            String size = fields + " fields";
            long all = fields + 1;

            assertEquals(1L, evaluate("f1", view), size);
            assertEquals(0, view.computed, size + ": a field read by name asks for no other");
            assertEquals(7L, evaluate("total", view), size);
            assertEquals(8L, evaluate("total + f1", view), size);
            // Read whole, the map lists the computed field, and gives it by name before and
            // after that.
            assertEquals(all, evaluate("$count($keys($))", view), size);
            assertEquals(List.of(all, 7L), evaluate("[$count($keys($)), total]", view), size);
            assertEquals(List.of(7L, all), evaluate("[total, $count($keys($))]", view), size);
            assertEquals(7L + fields * (fields - 1) / 2, evaluate("$sum(*)", view), size);
            assertSame(view, evaluate("$", view), size);
        }
    }

    @Test
    void aComputedFieldIsReadWhereAFunctionReadsItsContextWhole() {
        // The analysis does not know $below, so it takes each item as read whole: an item is
        // read from its entries, and `product` is among them.
        Map<String, Object> catalog = Map.of("A1", Map.of("list", 10L), "B2", Map.of("list", 3L));
        List<Object> items = new ArrayList<>();
        for (String sku : List.of("A1", "B2")) {
            Map<String, Object> stored = new LinkedHashMap<>();
            stored.put("sku", sku);
            stored.put("price", 8L);
            items.add(new View(stored, "product", () -> catalog.get(sku)));
        }
        try (Bindings bindings = Bindings.builder()
                        .function("below", 2, args -> ((Number) args.get(0)).doubleValue()
                                < ((Number) args.get(1)).doubleValue())
                        .build();
                Expression expression =
                        Expression.compile("[items[$below(price, product.list)].sku]")) {
            assertEquals(List.of("A1"), expression.evaluate(Map.of("items", items), bindings));
        }
    }

    @Test
    void deepInputStopsWithAnErrorOnSmallStacks() throws Exception {
        String[] expressions = {"$string($)", "$count(**)", "$", "$.$[0][0][0]"};
        List<String> failures = new ArrayList<>();
        for (long stack : new long[] {128 << 10, 256 << 10, 1 << 20}) {
            for (int depth : new int[] {100, 2_000, 100_000}) {
                Object deep = 1;
                for (int i = 0; i < depth; i++) deep = List.of(deep);
                Object input = deep;
                for (String expression : expressions) {
                    AtomicReference<String> outcome = new AtomicReference<>();
                    AtomicReference<String> message = new AtomicReference<>("");
                    Thread thread = new Thread(null, () -> {
                        try {
                            Object result = evaluate(expression, input);
                            outcome.set(result == input ? "the input" : "a result");
                        } catch (JlensException e) {
                            outcome.set(e.code());
                            message.set(": " + e.getMessage());
                        } catch (Throwable e) {
                            outcome.set(e.toString());
                        }
                    }, "small stack", stack);
                    thread.start();
                    thread.join();
                    String got = outcome.get();
                    boolean expected;
                    if (expression.equals("$")) {
                        expected = got.equals("the input");
                    } else if (stack == 128 << 10) {
                        // Less than the 256 KiB a call back into Java needs is left: the reader
                        // is never called on a stack the JVM does not know of (0.40 #38). On a
                        // thread of 256 KiB, Linux leaves that much, Windows does not.
                        expected = got.equals("U1004") && message.get().contains("stack");
                    } else if (depth > 1_000 && expression.equals("$string($)")) {
                        expected = got.equals("U1001")
                                || stack < 1 << 20 && got.equals("U1004") && message.get().contains("stack");
                    } else {
                        expected = got.equals("a result") || got.matches("[A-Z]\\d{4}");
                    }
                    if (!expected) {
                        failures.add(expression + ", stack " + stack + ", depth " + depth + ": "
                                + got + message.get());
                    }
                }
            }
        }
        // Every case is run, so that one failure does not hide the others.
        assertEquals(List.of(), failures);
    }

    @Test
    void virtualThreadsEachReadTheirOwnInput() throws Exception {
        try (Expression expression = Expression.compile("$sum(items.price) + items[0].n");
                ExecutorService executor = Executors.newVirtualThreadPerTaskExecutor()) {
            List<Future<Boolean>> results = new ArrayList<>();
            for (int t = 0; t < 200; t++) {
                int n = t;
                results.add(executor.submit(() -> {
                    Map<String, Object> input = Map.of("items",
                            List.of(Map.of("price", n, "n", n), Map.of("price", 1, "n", 0)));
                    for (int i = 0; i < 50; i++) {
                        if (!Long.valueOf(2L * n + 1).equals(expression.evaluate(input))) return false;
                    }
                    return true;
                }));
            }
            for (Future<Boolean> result : results) assertTrue(result.get());
        }
    }

    @Test
    void optionsAndADocumentGivenAsAnObject() {
        try (Expression expression = Expression.compile("[1..$]");
                Document document = Document.fromJson("3")) {
            Options small = Options.builder().maxArrayLength(2).build();
            assertEquals("U1001", assertThrows(JlensException.class,
                    () -> expression.evaluate((Object) 3, small)).code());
            assertEquals(List.of(1L, 2L, 3L), expression.evaluate((Object) document));
        }
    }

    // ---- Property: Java objects give what their JSON text gives -------------------------------

    private static final String[] EXPRESSIONS = {
        "$", "a", "a.b", "*", "**", "$.*[0]", "a[0]", "a[-1].b", "($i := 1; a[$i])", "$count(a)",
        "$string($)", "$keys($)", "[$]", "{'v': a}", "$ ~> | $ | {'x': 1} |", "a[b = 1]",
        "$sort(a)", "a[b > 0].b", "$type(a)", "a.b + a.x", "a.(b & x)", "{'k': a.b, 'n': a.é}",
        "$exists(a.`a b`)", "a.b.a", "a[0].x", "x ~> $string()",
    };

    @Test
    void javaObjectsGiveWhatTheirJsonTextGives() {
        Random random = new Random(6);
        for (int round = 0; round < 2_000; round++) {
            Object input = value(random, 4);
            String text = json(input);
            for (String source : EXPRESSIONS) {
                try (Expression expression = Expression.compile(source)) {
                    String expected;
                    try {
                        expected = json(expression.evaluateFromJson(text));
                    } catch (JlensException e) {
                        expected = e.code();
                    }
                    String got;
                    try {
                        got = json(expression.evaluate(input));
                    } catch (JlensException e) {
                        got = e.code();
                    }
                    assertEquals(expected, got, source + " on " + text);
                }
            }
        }
    }

    private static final String[] KEYS = {"a", "b", "x", "é", "a b", ""};

    /** A random value of each kind the reader reads, nested up to {@code depth} levels. */
    private static Object value(Random random, int depth) {
        int kind = random.nextInt(depth > 0 ? 9 : 6);
        return switch (kind) {
            case 0 -> null;
            case 1 -> random.nextBoolean();
            case 2 -> random.nextInt(5) - 1;
            case 3 -> switch (random.nextInt(4)) {
                case 0 -> random.nextLong();
                case 1 -> 0.5 * random.nextInt(9);
                case 2 -> new BigDecimal("1e30");
                default -> random.nextDouble() * 1e6;
            };
            case 4 -> List.of("", "s", "é😀", "a\"b").get(random.nextInt(4));
            case 5 -> (float) random.nextInt(4);
            case 6, 7 -> {
                Map<String, Object> map = random.nextBoolean() ? new LinkedHashMap<>() : new HashMap<>();
                int n = random.nextInt(4);
                for (int i = 0; i < n; i++) map.put(KEYS[random.nextInt(KEYS.length)], value(random, depth - 1));
                yield map;
            }
            default -> {
                int n = random.nextInt(4);
                Object[] items = new Object[n];
                for (int i = 0; i < n; i++) items[i] = value(random, depth - 1);
                yield random.nextBoolean() ? Arrays.asList(items) : new ArrayList<>(Arrays.asList(items));
            }
        };
    }

    /** The JSON text of a value, numbers as jlens writes them, so that 2 and 2.0 are equal. */
    private static String json(Object value) {
        StringBuilder out = new StringBuilder();
        json(value, out);
        return out.toString();
    }

    /** {@code count} items numbered from 0, and the count. */
    private static Map<String, Object> numbered(int count) {
        List<Object> items = new ArrayList<>(count);
        for (int n = 0; n < count; n++) items.add(Map.of("n", n, "name", "item " + n));
        return Map.of("items", items, "last", Map.of("n", count));
    }

    @Test
    void aLevelOfAnySizeGoesInTheScratchBufferOrInABufferOfTheReaders() throws Exception {
        // Roadmap 0.40 #48: the levels are copied into the evaluation's scratch buffer, which
        // its thread keeps, where the reader made a buffer and freed it at each evaluation. A
        // level that does not fit goes in a buffer of the reader's own, which the thread keeps
        // in the scratch buffer's place when it is no larger than 64 KiB.
        try (Expression sum = Expression.compile("$sum(items.n) + last.n");
                ExecutorService executor = Executors.newSingleThreadExecutor()) {
            executor.submit(() -> {
                assertEquals(10L * 9 / 2 + 10, sum.evaluate(numbered(10)));
                assertTrue(Native.scratchSize() >= 4_096);
                // A level of 2,000 items, 23 bytes each.
                assertEquals(2_000L * 1_999 / 2 + 2_000, sum.evaluate(numbered(2_000)));
                long grown = Native.scratchSize();
                assertTrue(grown >= 46_000 && grown <= 65_536, "kept: " + grown);
                assertEquals(2_000L * 1_999 / 2 + 2_000, sum.evaluate(numbered(2_000)));
                assertEquals(10L * 9 / 2 + 10, sum.evaluate(numbered(10)));
                assertEquals(grown, Native.scratchSize());
                // A level larger than a thread keeps, then small ones again.
                assertEquals(20_000L * 19_999 / 2 + 20_000, sum.evaluate(numbered(20_000)));
                assertEquals(grown, Native.scratchSize());
                assertEquals(10L * 9 / 2 + 10, sum.evaluate(numbered(10)));
                // A level that fails after a larger one was written.
                Map<String, Object> unreadable = new LinkedHashMap<>(numbered(3_000));
                unreadable.put("last", Map.of("n", new Date()));
                assertEquals("U1004",
                        assertThrows(JlensException.class, () -> sum.evaluate(unreadable)).code());
                assertEquals(10L * 9 / 2 + 10, sum.evaluate(numbered(10)));
                return null;
            }).get();
        }
    }

    @Test
    void aLongReplyAndALongLevelLeaveTheLargerBufferOnTheThread() throws Exception {
        // Roadmap 0.40 #49: the scratch buffer grows to a reply that did not fit it, and the
        // reader's own buffer takes its place only when it is the larger of the two.
        try (Expression both = Expression.compile("[$sum(items.n), $pad('', pad, 'x')]");
                ExecutorService executor = Executors.newSingleThreadExecutor()) {
            executor.submit(() -> {
                int[][] cases = {{10, 10}, {2_000, 5_000}, {10, 5_000}, {2_000, 60_000},
                    {3_000, 60_000}, {10, 10}, {20_000, 70_000}, {10, 300}};
                for (int[] sizes : cases) {
                    int count = sizes[0];
                    Map<String, Object> input = new LinkedHashMap<>(numbered(count));
                    input.put("pad", sizes[1]);
                    long before = Native.scratchSize();
                    assertEquals(List.of((long) count * (count - 1) / 2, "x".repeat(sizes[1])),
                            both.evaluate(input), count + ", " + sizes[1]);
                    long after = Native.scratchSize();
                    // A level of 23 bytes an item, and the reply: what a thread keeps of them.
                    long need = Math.max(count <= 2_800 ? count * 23L : 0,
                            sizes[1] <= 65_000 ? sizes[1] : 0);
                    assertTrue(after >= Math.max(before, need) && after <= 65_536,
                            count + ", " + sizes[1] + ": " + before + " to " + after);
                }
                assertEquals(65_536, Native.scratchSize());
                return null;
            }).get();
        }
    }

    @Test
    void anEvaluationInsideAHostFunctionLeavesTheOuterOnesLevels() {
        // Roadmap 0.40 #48: each evaluation writes its levels in a scratch buffer of its own,
        // the outer one's kept while a host function evaluates again on the same thread.
        try (Expression inner = Expression.compile("$sum(items.n)");
                Bindings bindings = Bindings.builder()
                        .function("inner", 1, args -> inner.evaluate(numbered(
                                ((Number) args.getFirst()).intValue())))
                        .build();
                Expression outer = Expression.compile(
                        "$sum(items[n < 40].$inner(n)) + $sum(items.n) + last.n")) {
            long inside = 0;
            for (int n = 0; n < 40; n++) inside += (long) n * (n - 1) / 2;
            for (int count : new int[] {50, 2_000, 50}) {
                assertEquals(inside + (long) count * (count - 1) / 2 + count,
                        outer.evaluate(numbered(count), bindings), "" + count);
            }
        }
    }

    private static void json(Object value, StringBuilder out) {
        switch (value) {
            case null -> out.append("null");
            case String s -> out.append(Json.quote(s));
            case Number n -> {
                double d = n.doubleValue();
                if (!Double.isFinite(d)) out.append("null");
                else if (d == Math.rint(d) && Math.abs(d) < 1e18) out.append((long) d);
                else out.append(d);
            }
            case Map<?, ?> map -> {
                out.append('{');
                String comma = "";
                for (Map.Entry<?, ?> field : map.entrySet()) {
                    out.append(comma).append(Json.quote((String) field.getKey())).append(':');
                    json(field.getValue(), out);
                    comma = ",";
                }
                out.append('}');
            }
            case List<?> list -> {
                out.append('[');
                String comma = "";
                for (Object item : list) {
                    out.append(comma);
                    json(item, out);
                    comma = ",";
                }
                out.append(']');
            }
            default -> out.append(value);
        }
    }
}
