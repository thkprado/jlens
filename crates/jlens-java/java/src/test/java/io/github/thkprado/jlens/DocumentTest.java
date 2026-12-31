package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.stream.IntStream;
import org.junit.jupiter.api.Test;

class DocumentTest {
    private static final String TEXT =
            "{\"items\":[{\"name\":\"a\",\"price\":2},{\"name\":\"b\",\"price\":3}],\"other\":[1,2,3]}";

    @Test
    void evaluatesSeveralExpressions() {
        try (Document document = Document.fromJson(TEXT);
                Expression names = Expression.compile("items.name");
                Expression total = Expression.compile("$sum(items.price)")) {
            assertEquals("[\"a\",\"b\"]", names.evaluateJson(document));
            assertEquals("5", total.evaluateJson(document));
            assertEquals("5", total.evaluateJson(document, Options.builder().maxSteps(100).build()));
        }
    }

    @Test
    void keepsOnlyTheFieldsRead() {
        try (Expression names = Expression.compile("items.name");
                Expression other = Expression.compile("$count(other)")) {
            Read read = names.reads().input();
            assertEquals(
                    new Read.Fields(Map.of("items", new Read.Fields(Map.of("name", Read.WHOLE)))),
                    read);
            try (Document document = Document.fromJson(TEXT, read)) {
                assertEquals("[\"a\",\"b\"]", names.evaluateJson(document));
                assertEquals("0", other.evaluateJson(document), "other was not kept");
            }
            Read both = Reads.union(List.of(names.reads(), other.reads())).input();
            try (Document document = Document.fromJson(TEXT.getBytes(StandardCharsets.UTF_8), both)) {
                assertEquals("3", other.evaluateJson(document));
            }
        }
    }

    @Test
    void dropsItsNullFieldsWhenAsked() throws Exception {
        String text = "{\"a\":null,\"b\":{\"c\":null,\"d\":[null,{\"e\":null,\"f\":1}]},"
                + "\"g\":null,\"a\":2,\"a\":null}";
        String without = "{\"b\":{\"d\":[null,{\"f\":1}]},\"a\":2}";
        DocumentOptions drop = DocumentOptions.DEFAULTS.withDropNullFields(true);
        assertEquals(DocumentOptions.DEFAULTS, drop.withDropNullFields(false));
        try (Expression whole = Expression.compile("$");
                Expression compares = Expression.compile("g > 1");
                Expression exists = Expression.compile("[$exists(g), $keys($)]");
                Expression parts = Expression.compile("[a, b.c, b.d.e]");
                Document kept = Document.fromJson(text, null, DocumentOptions.DEFAULTS);
                Document dropped = Document.fromJson(text, null, drop);
                Document bytes = Document.fromJson(text.getBytes(StandardCharsets.UTF_8), null, drop);
                Document cut = Document.fromJson(text, parts.reads().input(), drop)) {
            assertEquals(
                    "{\"a\":null,\"b\":{\"c\":null,\"d\":[null,{\"e\":null,\"f\":1}]},\"g\":null}",
                    whole.evaluateJson(kept));
            assertEquals(without, whole.evaluateJson(dropped));
            assertEquals(without, whole.evaluateJson(bytes));
            assertEquals("{\"b\":{\"d\":[null,{}]},\"a\":2}", whole.evaluateJson(cut));
            // The text counts as given; the conversion, without what it dropped. Compared while
            // this thread alone holds one: another keeps its own until its OS thread exits.
            assertTrue(dropped.memorySize() < kept.memorySize());
            assertTrue(dropped.memorySize() > text.length());
            // Each thread converts the text, and drops them as it does.
            ExecutorService pool = Executors.newSingleThreadExecutor();
            try {
                assertEquals(without, pool.submit(() -> whole.evaluateJson(dropped)).get());
            } finally {
                pool.shutdown();
            }
            // What JSONata tells apart: `null` compared fails, nothing compared gives nothing.
            JlensException error =
                    assertThrows(JlensException.class, () -> compares.evaluate(kept));
            assertEquals("T2010", error.code());
            assertNull(compares.evaluateJson(dropped));
            assertEquals("[true,\"a\",\"b\",\"g\"]", exists.evaluateJson(kept));
            assertEquals("[false,\"b\",\"a\"]", exists.evaluateJson(dropped));
            assertThrows(NullPointerException.class, () -> Document.fromJson(text, null, null));
            assertThrows(
                    NullPointerException.class,
                    () -> Document.fromJson(text.getBytes(StandardCharsets.UTF_8), null, null));
        }
    }

    @Test
    void keepsWhatTheExpressionsReadOfItAsInputOrVariable() {
        try (Expression names = Expression.compile("items.name");
                Expression other = Expression.compile("$count($doc.other)")) {
            Read read = Read.union(List.of(names.reads().input(), other.reads().bindings().get("doc")));
            assertEquals(Read.fromJson("{\"items\":{\"name\":true},\"other\":{}}"), read);
            try (Document document = Document.fromJson(TEXT, read)) {
                assertEquals("[\"a\",\"b\"]", names.evaluateJson(document));
                assertEquals(3L, other.evaluate((Document) null, Map.of("doc", document)));
            }
        }
        assertEquals(Read.WHOLE, Read.union(List.of(Read.fromJson("{\"a\":true}"), Read.WHOLE)));
        assertEquals(new Read.Fields(Map.of()), Read.union(List.of()));
        assertThrows(NullPointerException.class, () -> Read.union(Arrays.asList(Read.WHOLE, null)));
    }

    @Test
    void holdsItsTextAndAConversionPerThread() throws Exception {
        byte[] text = TEXT.getBytes(StandardCharsets.UTF_8);
        Document closed;
        try (Document document = Document.fromJson(text);
                Expression total = Expression.compile("$sum(items.price)")) {
            closed = document;
            long held = document.memorySize();
            long conversion = held - text.length;
            assertTrue(conversion > text.length, "held " + held);
            assertEquals(held, document.memorySize());
            try (Document cut = Document.fromJson(text, total.reads().input())) {
                assertTrue(cut.memorySize() < held, "cut " + cut.memorySize());
            }
            // A platform thread that evaluates it keeps a conversion of its own while it lives.
            CountDownLatch evaluated = new CountDownLatch(1);
            CountDownLatch finish = new CountDownLatch(1);
            Thread other = Thread.ofPlatform().start(() -> {
                assertEquals("5", total.evaluateJson(document));
                evaluated.countDown();
                try {
                    finish.await();
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                }
            });
            evaluated.await();
            assertEquals(held + conversion, document.memorySize());
            finish.countDown();
            other.join();
            NativeMemory memory = NativeMemory.read();
            assertTrue(memory.current() >= held, "current " + memory.current());
            assertTrue(memory.peak() >= memory.current(), "peak " + memory.peak());
        }
        assertThrows(IllegalStateException.class, closed::memorySize);
    }

    @Test
    void memorySizeThrowsWhenItsConversionPassesTheLimit() throws Exception {
        try (Document document = Document.fromJson(TEXT)) {
            // No room for another thread's conversion (0.40 #31): the limit is the process's,
            // and set back for the other tests.
            Document.setMemoryLimit(Document.memoryHeld() + 1);
            try {
                Object[] thrown = new Object[1];
                Thread other = Thread.ofPlatform().start(() -> {
                    try {
                        thrown[0] = document.memorySize();
                    } catch (RuntimeException e) {
                        thrown[0] = e;
                    }
                });
                other.join();
                JlensException error = assertInstanceOf(JlensException.class, thrown[0]);
                assertEquals("U1001", error.code());
            } finally {
                Document.setMemoryLimit(0);
            }
            assertTrue(document.memorySize() > TEXT.length());
        }
    }

    /**
     * A small document's text, and the fields it keeps, go through the thread's scratch buffer,
     * and a larger one's in buffers of their own (0.41 #14): the sizes on both sides, alike, on
     * threads that make them at once.
     */
    @Test
    void textsOfEverySizeMakeTheirDocument() throws Exception {
        Read read = Read.fromJson("{\"a\":true}");
        int kept = read.toJson().length();
        DocumentOptions noNulls = DocumentOptions.DEFAULTS.withDropNullFields(true);
        try (Expression all = Expression.compile("[$length(a), b, $exists(c)]");
                ExecutorService threads = Executors.newFixedThreadPool(4)) {
            List<Future<Void>> tasks = new ArrayList<>();
            for (int t = 0; t < 4; t++) {
                tasks.add(threads.submit(() -> {
                    for (int size : new int[] {100, 5_000, Native.KEPT - kept, Native.KEPT, 200_000}) {
                        for (int length = size - 1; length <= size + 1; length++) {
                            String around = "{\"a\":\"\",\"b\":\"\u00e9\",\"c\":null}";
                            int a = length - around.getBytes(StandardCharsets.UTF_8).length;
                            byte[] text = around.replaceFirst("\"\"", "\"" + "x".repeat(a) + "\"")
                                    .getBytes(StandardCharsets.UTF_8);
                            assertEquals(length, text.length);
                            try (Document whole = Document.fromJson(text);
                                    Document bare = Document.fromJson(text, null, noNulls);
                                    Document cut = Document.fromJson(text, read)) {
                                assertEquals(List.of((long) a, "\u00e9", true), all.evaluate(whole));
                                assertEquals(List.of((long) a, "\u00e9", false), all.evaluate(bare));
                                assertEquals(List.of((long) a, false), all.evaluate(cut));
                            }
                            // No JSON, for want of its last byte.
                            assertEquals("U2001", assertThrows(JlensException.class,
                                    () -> Document.fromJson(Arrays.copyOf(text, text.length - 1)))
                                    .code());
                        }
                    }
                    return null;
                }));
            }
            for (Future<Void> task : tasks) task.get();
        }
    }

    /**
     * A small document makes no buffer (0.41 #14), which the C API makes in the entry that was
     * freed last, of the next generation. The Cleaner may free another meanwhile.
     */
    @Test
    void aSmallDocumentMakesNoBuffer() {
        assertTrue(IntStream.range(0, 100).anyMatch(_ -> {
            long before = Native.bufferNew(1);
            Native.free(before);
            Document.fromJson("[1]", Read.WHOLE).close();
            long after = Native.bufferNew(1);
            Native.free(after);
            return after - before == 1L << 32;
        }));
    }

    @Test
    void textThatIsNotJsonFails() {
        assertEquals("U2001", assertThrows(JlensException.class, () -> Document.fromJson("{")).code());
        assertEquals("U2001", assertThrows(JlensException.class,
                () -> Document.fromJson(new byte[] {(byte) 0xc3})).code());
    }

    @Test
    void closedDocumentsThrow() {
        Document document = Document.fromJson("1");
        document.close();
        document.close();
        try (Expression expression = Expression.compile("$")) {
            assertThrows(IllegalStateException.class, () -> expression.evaluateJson(document));
        }
    }

    @Test
    void documentsAreVariables() {
        try (Document before = Document.fromJson("{\"total\":10,\"lines\":[1,2]}");
                Document after = Document.fromJson("{\"total\":12,\"lines\":[1,2,3]}");
                Expression grew = Expression.compile("total - $before.total");
                Expression both = Expression.compile("[$count($a.lines), $count($b.lines), $]")) {
            assertEquals(2L, grew.evaluate(after, Map.of("before", before)));
            assertEquals("2", grew.evaluateJson(after, Map.of("$before", before)));
            // One document as the input and as a variable.
            assertEquals("0", grew.evaluateJson(after, Map.of("before", after)));
            // With no input, the expression runs on its variables alone.
            Map<String, Document> two = Map.of("a", before, "b", after);
            assertEquals(List.of(2L, 3L), both.evaluate(null, two));
            assertEquals("[2,3]", both.evaluateJson(null, two));
            assertEquals("[2,3]", both.evaluateJson(null, two, Bindings.NONE));
            // A variable that is not bound is undefined.
            assertNull(grew.evaluate(after, Map.of()));
            assertNull(grew.evaluateJson(after, Map.of()));
            Options few = Options.builder().maxSteps(2).build();
            assertEquals("U1006", assertThrows(JlensException.class,
                    () -> both.evaluate(null, two, Bindings.NONE, few)).code());
            assertEquals("U1006", assertThrows(JlensException.class,
                    () -> both.evaluateJson(null, two, Bindings.NONE, few)).code());
            // More names than the scratch buffer holds.
            Map<String, Document> many = new LinkedHashMap<>();
            for (int i = 0; i < 400; i++) many.put("a document of many " + i, after);
            many.put("before", before);
            assertEquals(2L, grew.evaluate(after, many));
            assertEquals("2", grew.evaluateJson(after, many));
        }
    }

    @Test
    void aDocumentOfAVariableKeepsTheFieldsRead() {
        try (Expression expression = Expression.compile("$count($table.rates[code = $$.code])");
                Document order = Document.fromJson("{\"code\":\"b\"}")) {
            Read read = expression.reads().bindings().get("table");
            assertEquals("{\"rates\":{\"code\":true}}", read.toJson());
            String text = "{\"rates\":[{\"code\":\"a\",\"x\":1},{\"code\":\"b\",\"x\":2}],\"y\":[]}";
            try (Document table = Document.fromJson(text, read);
                    Expression whole = Expression.compile("$table")) {
                assertEquals(1L, expression.evaluate(order, Map.of("table", table)));
                assertEquals("{\"rates\":[{\"code\":\"a\"},{\"code\":\"b\"}]}",
                        whole.evaluateJson(null, Map.of("table", table)));
            }
        }
    }

    @Test
    void aDocumentTakesThePlaceOfABindingOfItsName() {
        try (Bindings bindings = Bindings.builder()
                        .value("rate", 0.5)
                        .function("add", 2, args -> ((Number) args.get(0)).doubleValue()
                                + ((Number) args.get(1)).doubleValue())
                        .function("fail", 0, args -> {
                            throw new IllegalArgumentException("no rate");
                        })
                        .build();
                Document document = Document.fromJson("{\"x\":3}");
                Expression beside = Expression.compile("$add($doc.x, $rate)");
                Expression variable = Expression.compile("$add($rate.x, 1)");
                Expression function = Expression.compile("$add.x + $rate");
                Expression called = Expression.compile("$add(1, 2)");
                Expression failing = Expression.compile("$doc.x + $fail()")) {
            assertEquals(3.5, beside.evaluate(null, Map.of("doc", document), bindings));
            assertEquals(4L, variable.evaluate(null, Map.of("rate", document), bindings));
            assertEquals("3.5", function.evaluateJson(null, Map.of("add", document), bindings));
            assertEquals("T1006", assertThrows(JlensException.class,
                    () -> called.evaluate(null, Map.of("add", document), bindings)).code());
            // The bindings are as they were.
            assertEquals(3L, called.evaluate(null, Map.of(), bindings));
            assertEquals(3L, called.evaluate(document, bindings));
            // A host function's exception is thrown again, unchanged.
            assertEquals("no rate", assertThrows(IllegalArgumentException.class,
                    () -> failing.evaluate(null, Map.of("doc", document), bindings)).getMessage());
        }
    }

    @Test
    void closedDocumentsOfVariablesThrow() {
        Document closed = Document.fromJson("1");
        closed.close();
        Bindings freed = Bindings.of(Map.of("x", 1));
        freed.close();
        try (Document document = Document.fromJson("2");
                Expression expression = Expression.compile("$x")) {
            assertThrows(IllegalStateException.class,
                    () -> expression.evaluate(document, Map.of("x", closed)));
            assertThrows(IllegalStateException.class,
                    () -> expression.evaluateJson(closed, Map.of("x", document)));
            assertThrows(IllegalStateException.class,
                    () -> expression.evaluate(document, Map.of("x", document), freed));
            Map<String, Document> none = new HashMap<>();
            none.put("x", null);
            assertThrows(NullPointerException.class, () -> expression.evaluate(document, none));
            assertEquals(2L, expression.evaluate(null, Map.of("x", document)));
            Expression gone = Expression.compile("$x");
            gone.close();
            assertThrows(IllegalStateException.class,
                    () -> gone.evaluate(document, Map.of("x", document)));
        }
    }

    @Test
    void threadsShareTheDocumentsOfVariables() throws Exception {
        try (Document table = Document.fromJson("{\"rates\":[1,2,3]}");
                Document order = Document.fromJson("{\"index\":2}");
                Expression expression = Expression.compile("$table.rates[$$.index]");
                ExecutorService pool = Executors.newVirtualThreadPerTaskExecutor()) {
            List<Future<Object>> results = new ArrayList<>();
            for (int i = 0; i < 1000; i++) {
                results.add(pool.submit(() -> expression.evaluate(order, Map.of("table", table))));
            }
            for (Future<Object> result : results) assertEquals(3L, result.get());
        }
    }

    @Test
    void readsAndTheirJson() {
        try (Expression expression = Expression.compile("$x.a + $count($y)")) {
            Reads reads = expression.reads();
            assertNull(reads.input());
            assertEquals("{\"bindings\":{\"x\":{\"a\":true},\"y\":{}}}", reads.toJson());
            assertEquals(reads, Reads.fromJson(reads.toJson()));
        }
        try (Expression expression = Expression.compile("$eval('a')")) {
            assertEquals(true, expression.reads().everyBinding());
        }
        // The names the expression binds wherever it reads them (0.40 #76), and those of a union.
        try (Expression inside = Expression.compile("orders.items@$o{$o.id: $o.price * $rate}");
                Expression outside = Expression.compile("(orders.items@$o.sku; $o.id)")) {
            Reads reads = inside.reads();
            assertEquals(Set.of("o", "rate"), reads.bindings().keySet());
            assertEquals(Set.of("o"), reads.locals());
            assertTrue(reads.toJson().endsWith("\"rate\":true},\"locals\":[\"o\"]}"));
            assertEquals(reads, Reads.fromJson(reads.toJson()));
            assertEquals(Set.of("o"), Reads.union(List.of(reads, reads)).locals());
            assertEquals(Set.of(), Reads.union(List.of(reads, outside.reads())).locals());
        }
        // A host function receives its arguments and nothing else: with the bindings, a call
        // to one reads them alone, and the context a `-` of its signature may take.
        try (Bindings bindings = Bindings.builder()
                        .function("tax", "<n-n?:n>", args -> 0)
                        .function("rate", 1, args -> 0)
                        .value("limit", 1)
                        .build();
                Expression expression = Expression.compile("$rate(country) + $tax(price) + $limit");
                Expression context = Expression.compile("order.$tax()");
                Expression unknown = Expression.compile("$other(price)");
                Expression put = Expression.compile(
                        "($by := {'id': function($n) { $n }, 'in': $limit}; ($by.id)(price))")) {
            assertEquals(Read.WHOLE, expression.reads().input());
            assertEquals(expression.reads(), expression.reads(Bindings.NONE));
            Reads reads = expression.reads(bindings);
            assertEquals("{\"input\":{\"country\":true,\"price\":true},"
                    + "\"bindings\":{\"limit\":true,\"rate\":true,\"tax\":true}}", reads.toJson());
            assertEquals("{\"order\":{}}", context.reads(bindings).input().toJson());
            assertEquals(Read.WHOLE, unknown.reads(bindings).input());
            // A variable in an object may be a function, unless the bindings tell (0.41 #3).
            assertEquals(Read.WHOLE, put.reads().input());
            assertEquals("{\"price\":true}", put.reads(bindings).input().toJson());
        }
        Bindings closed = Bindings.builder().function("rate", 1, args -> 0).build();
        closed.close();
        try (Expression expression = Expression.compile("$rate(1)")) {
            assertThrows(IllegalStateException.class, () -> expression.reads(closed));
        }
        assertEquals(Read.WHOLE, Read.fromJson("true"));
        assertEquals("{\"a\\\"b\":true}", Read.fromJson("{\"a\\\"b\": true}").toJson());
        assertThrows(IllegalArgumentException.class, () -> Read.fromJson("false"));
        assertThrows(IllegalArgumentException.class, () -> Read.fromJson("{"));
        assertThrows(IllegalArgumentException.class, () -> Reads.fromJson("[]"));
    }

    @Test
    void readsAreReadAsStrictJson() {
        // 0.38 #7: spaces around the object failed, and trailing text, unknown members, signs in
        // escapes and numbers JSON does not write were taken.
        Reads reads = new Reads(Read.WHOLE, Map.of("a", Read.WHOLE), true);
        assertEquals(reads, Reads.fromJson(" {\"input\": true, \"bindings\": {\"a\": true},"
                + " \"everyBinding\": true}\n"));
        assertEquals(new Reads(null, Map.of(), false), Reads.fromJson("{}"));
        // The locals are names of the bindings, sorted, which cannot be changed.
        Map<String, Read> named = Map.of("o", Read.WHOLE, "i", Read.WHOLE, "x", Read.WHOLE);
        Reads locals = new Reads(null, named, new HashSet<>(List.of("o", "y", "i")), false);
        assertEquals(List.of("i", "o"), List.copyOf(locals.locals()));
        assertEquals(locals, Reads.fromJson("{\"locals\": [\"o\", \"y\", \"i\", \"o\"],"
                + " \"bindings\": {\"o\": true, \"i\": true, \"x\": true}}"));
        assertNotEquals(locals, new Reads(null, named, false));
        assertThrows(UnsupportedOperationException.class, () -> locals.locals().add("x"));
        assertThrows(NullPointerException.class, () -> new Reads(null, named, null, false));
        assertThrows(NullPointerException.class,
                () -> new Reads(null, named, new HashSet<>(Arrays.asList("o", null)), false));
        assertEquals("{\"\u00e9\":true}", Read.fromJson("{\"\\u00E9\":true}").toJson());
        for (String bad : List.of(
                "{} x", "{}{}", "{\"inputs\": true}", "{\"everyBinding\": 1}",
                "{\"input\": {\"\\u+041\": true}}", "{\"input\": {\"a\tb\": true}}",
                "{\"input\": {\"a\": true}} ]", "{\"everyBinding\": true,}",
                "{\"locals\": \"o\"}", "{\"locals\": [1]}", "{\"locals\": [null]}",
                // 0.38 #25: digits of other scripts were hexadecimal digits ("A" here), and a lone
                // surrogate, escaped or not, became '?' on its way to the C API.
                "{\"input\": {\"\\u\u0660\u0660\u0664\u0661\": true}}",
                "{\"input\": {\"\\u\uFF10041\": true}}", "{\"input\": {\"\\uD800\": true}}",
                "{\"input\": {\"\\uDC00\\uD800\": true}}", "{\"input\": {\"a\uD800\": true}}")) {
            assertThrows(IllegalArgumentException.class, () -> Reads.fromJson(bad), bad);
        }
        assertEquals("{\"\uD83D\uDE00\":true}", Read.fromJson("{\"\\uD83D\\ude00\":true}").toJson());
        for (String number : List.of("+1", "01", "1.", ".5", "1e", "-", "1e+")) {
            assertThrows(IllegalStateException.class, () -> Json.parse(number), number);
        }
        for (String number : List.of("0", "-0", "1.5", "-12e-3", "1E+2", "10")) {
            assertEquals(new java.math.BigDecimal(number), Json.parse(number), number);
        }
    }
}
