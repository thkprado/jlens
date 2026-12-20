package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.OptionalInt;
import org.junit.jupiter.api.Test;

class ExpressionTest {
    private static String evaluate(String expression, String input) {
        try (Expression compiled = Expression.compile(expression)) {
            return compiled.evaluateJson(input);
        }
    }

    private static JlensException failure(String expression, String input) {
        return assertThrows(JlensException.class, () -> evaluate(expression, input));
    }

    @Test
    void evaluatesJsonText() {
        String input = "{\"name\":\"café ☕\",\"items\":[{\"price\":2},{\"price\":3.5}]}";
        assertEquals("5.5", evaluate("$sum(items.price)", input));
        assertEquals("\"CAFÉ ☕\"", evaluate("$uppercase(name)", input));
        assertEquals("[1,2]", evaluate("[1, 2]", null));
        try (Expression expression = Expression.compile("$string(\"é😀\")")) {
            assertEquals("\"é😀\"", expression.evaluateJson());
            assertEquals("$string(\"é😀\")", expression.source());
        }
    }

    @Test
    void undefinedIsNullAndNullIsJson() {
        assertNull(evaluate("missing", "{}"));
        assertEquals("null", evaluate("a", "{\"a\":null}"));
    }

    @Test
    void readsUtf8Bytes() {
        try (Expression expression = Expression.compile("a & '!'")) {
            byte[] input = "{\"a\":\"ü\"}".getBytes(StandardCharsets.UTF_8);
            assertEquals("\"ü!\"", expression.evaluateJson(input));
            JlensException error = assertThrows(JlensException.class,
                    () -> expression.evaluateJson(new byte[] {'"', (byte) 0xff, '"'}));
            assertEquals("U2001", error.code());
        }
    }

    @Test
    void compileErrorsCarryUtf16Offsets() {
        JlensException error = assertThrows(JlensException.class, () -> Expression.compile("\"😀\" = )"));
        assertEquals("S0211", error.code());
        assertEquals(OptionalInt.of(8), error.position());
        assertEquals(OptionalInt.of(7), error.start());
        assertEquals(OptionalInt.of(8), error.end());
        assertEquals(")", error.token().orElseThrow());
        assertTrue(error.toString().contains("S0211: "), error.toString());
        assertTrue(!error.getMessage().startsWith("S0211"), error.getMessage());
    }

    @Test
    void evaluationErrorsCarryTheirValue() {
        JlensException error = failure("\"a😀\" + 1", null);
        assertEquals("T2001", error.code());
        assertEquals("\"a😀\"", error.valueJson().orElseThrow());
        assertEquals(OptionalInt.of(0), error.start());
        assertEquals(OptionalInt.of(9), error.end(), "UTF-16, not the 11 bytes of UTF-8");
    }

    @Test
    void inputThatIsNotJsonFails() {
        assertEquals("U2001", failure("a", "{a:1}").code());
    }

    @Test
    void closedExpressionsThrowAndCloseTwice() {
        Expression expression = Expression.compile("1");
        expression.close();
        expression.close();
        assertThrows(IllegalStateException.class, expression::evaluateJson);
        assertThrows(IllegalStateException.class, expression::reads);
        assertThrows(IllegalStateException.class, expression::builtins);
    }

    @Test
    void theBuiltinsAnExpressionNames() {
        try (Expression expression =
                Expression.compile("($f := $max; $map(items, $string) ~> $f())")) {
            assertEquals(List.of("map", "max", "string"), expression.builtins());
            assertThrows(UnsupportedOperationException.class, () -> expression.builtins().clear());
        }
        try (Expression expression = Expression.compile("sum(a) & $x")) {
            assertEquals(List.of(), expression.builtins());
        }
    }

    @Test
    void manyExpressionsLeftToTheCleaner() {
        // Not closed: the Cleaner frees them, and the table of handles keeps working.
        for (int i = 0; i < 10_000; i++) {
            assertEquals(Integer.toString(i), Expression.compile(Integer.toString(i)).evaluateJson());
        }
    }

    /**
     * Replies around the 4,096 bytes of the scratch buffer the C API replies into, which a larger
     * reply does not use (roadmap 0.26 #10), from every input.
     */
    @Test
    void repliesOfEverySize() {
        try (Expression pad = Expression.compile("$pad('', n, 'x')");
                Document small = Document.fromJson("{\"n\": 1}")) {
            assertEquals("x", pad.evaluate(small));
            for (int n = 4_080; n <= 4_100; n++) {
                String expected = "x".repeat(n);
                String text = "{\"n\": " + n + "}";
                try (Document document = Document.fromJson(text)) {
                    assertEquals(expected, pad.evaluate(document));
                    assertEquals('"' + expected + '"', pad.evaluateJson(document));
                }
                assertEquals(expected, pad.evaluateFromJson(text));
                assertEquals('"' + expected + '"', pad.evaluateJson(text));
                assertEquals(expected, pad.evaluate(Map.of("n", n)));
            }
        }
    }

    @Test
    void loneSurrogatesBecomeReplacementCharacters() throws Exception {
        // 0.38 #33: a lone surrogate became '?' on its way to the C API, as the rest of jlens
        // reads it as U+FFFD: `s = '?'` was true, and a key "\uD800" took the value of "?".
        try (Expression equal = Expression.compile("[s = '?', s = '\uFFFD']");
                Expression keys = Expression.compile("[$keys($), `?`, $merge([$]).`?`]");
                Expression variable = Expression.compile("[$x, $f()]");
                Expression lone = Expression.compile("'a\uD800'");
                Bindings bindings = Bindings.builder().value("x", "\uDC00")
                        .function("f", 0, a -> "b\uD800").build();
                Document document = Document.fromJson("\"\uDBFF\"")) {
            assertEquals(List.of(false, true), equal.evaluate(Map.of("s", "\uD800")));
            Map<String, Object> input = new LinkedHashMap<>();
            input.put("?", 2L);
            input.put("\uD800", 1L);
            assertEquals(List.of("?", "\uFFFD", 2L, 2L), keys.evaluate(input));
            assertEquals(List.of("\uFFFD", "b\uFFFD"), variable.evaluate(null, bindings));
            assertEquals("a\uFFFD", lone.evaluate());
            assertEquals("\uFFFD", Expression.compile("$").evaluate(document));
        }
        // 0.39 #24: a key with U+FFFD reads its object whole, as the keys with a lone surrogate
        // are U+FFFD there; alone it missed "\uD800", or took the first of two such keys.
        try (Expression alone = Expression.compile("`\uFFFD`");
                Expression then = Expression.compile("[`\uFFFD`, $keys($)]");
                Expression nested = Expression.compile("a.`\uFFFD`")) {
            Map<String, Object> one = new LinkedHashMap<>();
            one.put("\uD800", 1L);
            one.put("a", Map.of("\uDC00", 2L));
            assertEquals(1L, alone.evaluate(one));
            assertEquals(List.of(1L, "\uFFFD", "a"), then.evaluate(one));
            assertEquals(2L, nested.evaluate(one));
            Map<String, Object> two = new LinkedHashMap<>();
            two.put("\uD800", 1L);
            two.put("\uDC00", 2L);
            assertEquals(2L, alone.evaluate(two));
            assertEquals(List.of(2L, "\uFFFD"), then.evaluate(two));
            assertEquals(List.of(2L, 2L), Expression.compile("[`\uFFFD`, $.`\uFFFD`]")
                    .evaluate(List.of(two)));
        }
        // Json.quote writes U+FFFD, which Read.fromJson reads back: it refused its own toJson.
        String json = new Read.Fields(Map.of("\uD800", Read.WHOLE)).toJson();
        assertEquals("{\"\uFFFD\":true}", json);
        assertEquals(new Read.Fields(Map.of("\uFFFD", Read.WHOLE)), Read.fromJson(json));
        // Roadmap 0.39 #47: reads were compared by that text, so these three were one.
        List<Read> reads = List.of(new Read.Fields(Map.of("\uD800", Read.WHOLE)),
                new Read.Fields(Map.of("\uDC00", Read.WHOLE)),
                new Read.Fields(Map.of("\uFFFD", Read.WHOLE)));
        for (int i = 0; i < reads.size(); i++) {
            for (int j = 0; j < reads.size(); j++) {
                assertEquals(i == j, reads.get(i).equals(reads.get(j)), i + " and " + j);
            }
        }
        assertNotEquals(new Read.Fields(Map.of("a", Read.WHOLE)),
                new Read.Fields(Map.of("a", new Read.Fields(Map.of()))));
        assertNotEquals(new Read.Fields(Map.of("a", Read.WHOLE)),
                new Read.Fields(Map.of("a", Read.WHOLE, "b", Read.WHOLE)));
        // And their constructors took nulls that failed later.
        Map<String, Read> nullRead = new HashMap<>();
        nullRead.put("a", null);
        Map<String, Read> nullName = new HashMap<>();
        nullName.put(null, Read.WHOLE);
        for (Map<String, Read> fields : java.util.Arrays.asList(nullRead, nullName, null)) {
            assertThrows(NullPointerException.class, () -> new Read.Fields(fields));
            assertThrows(NullPointerException.class, () -> new Reads(null, fields, false));
        }
        // Native.utf8 looks for '?' eight bytes at a time: a mark at every place of a text of up
        // to 20 chars, beside a lone surrogate, a '?', a pair or an accent.
        for (int length = 1; length <= 20; length++) {
            for (int at = 0; at < length; at++) {
                for (String mark : List.of("\uD800", "\uDFFF", "?", "😀", "é?")) {
                    for (String rest : List.of("x", "?", "é")) {
                        String text = rest.repeat(at) + mark + rest.repeat(length - at - 1);
                        String fixed = text.replace("\uD800", "�").replace("\uDFFF", "�");
                        assertEquals(new String(fixed.getBytes(StandardCharsets.UTF_8), StandardCharsets.UTF_8),
                                new String(Native.utf8(text), StandardCharsets.UTF_8), text);
                    }
                }
            }
        }
        // A pair stays a pair; its halves apart are lone.
        assertEquals("😀x�x�",
                Expression.compile("$").evaluate("😀x\uD83Dx\uDE00"));
    }

    /**
     * After an evaluation that replied about {@code size} bytes on a thread whose scratch
     * buffer was {@code before} bytes long: it grew to the reply, kept its size, or was left
     * for a reply longer than a thread keeps.
     */
    private static void checkScratch(String kind, int size, long before) {
        long after = Native.scratchSize();
        String what = kind + ", " + size + ": " + before + " to " + after;
        if (size > 65_536 || size + 256 <= before) {
            assertEquals(before, after, what);
        } else if (size > before && size + 256 <= 65_536) {
            assertTrue(after >= size && after <= 65_536 && Long.bitCount(after) == 1, what);
        } else {
            assertTrue(after >= before && after <= 65_536, what);
        }
    }

    @Test
    void aReplyOfAnySizeIsReadFromTheScratchBufferOrFromABufferOfItsOwn() throws Exception {
        // Roadmap 0.40 #49: a reply that does not fit the scratch buffer comes in a buffer of
        // its own, four locks of the table every thread shares; its thread's scratch buffer
        // then grows to it, up to 64 KiB, so that the next such reply is written there. For
        // each kind of input, and for an error.
        int[] sizes = {10, 3_000, 5_000, 5_000, 9_000, 3_000, 60_000, 100, 70_000, 300_000, 20,
            60_000};
        try (Expression pad = Expression.compile("$pad('', n, 'x')");
                Expression ofVariable = Expression.compile("$pad('', $d.n, 'x')");
                Expression error = Expression.compile("$error($pad('', n, 'x'))")) {
            Map<String, java.util.function.IntFunction<Object>> kinds = new LinkedHashMap<>();
            kinds.put("JSON text", size -> pad.evaluateFromJson("{\"n\":" + size + "}"));
            kinds.put("JSON text to JSON text", size -> {
                String json = pad.evaluateJson("{\"n\":" + size + "}");
                return json.substring(1, json.length() - 1);
            });
            kinds.put("Java objects", size -> pad.evaluate(Map.of("n", size)));
            kinds.put("a document", size -> {
                try (Document document = Document.fromJson("{\"n\":" + size + "}")) {
                    return pad.evaluate(document);
                }
            });
            kinds.put("a document as a variable", size -> {
                try (Document document = Document.fromJson("{\"n\":" + size + "}")) {
                    return ofVariable.evaluate(null, Map.of("d", document));
                }
            });
            kinds.put("no input", size -> {
                try (Expression constant = Expression.compile("$pad('', " + size + ", 'x')")) {
                    return constant.evaluate();
                }
            });
            kinds.put("an error", size -> {
                JlensException thrown = assertThrows(JlensException.class,
                        () -> error.evaluate(Map.of("n", size)));
                assertEquals("D3137", thrown.code());
                assertTrue(thrown.getMessage().contains("x".repeat(size)));
                return "x".repeat(size);
            });
            for (var kind : kinds.entrySet()) {
                // A thread of its own, whose slot holds what the thread before it left.
                try (java.util.concurrent.ExecutorService executor =
                        java.util.concurrent.Executors.newSingleThreadExecutor()) {
                    executor.submit(() -> {
                        for (int size : sizes) {
                            long before = Native.scratchSize();
                            assertEquals("x".repeat(size), kind.getValue().apply(size),
                                    kind.getKey() + ", " + size);
                            checkScratch(kind.getKey(), size, before);
                        }
                        assertEquals(65_536, Native.scratchSize(), kind.getKey());
                        // The sizes around the two limits.
                        for (int size = 4_070; size <= 4_100; size++) {
                            assertEquals("x".repeat(size), kind.getValue().apply(size));
                        }
                        for (int size = 65_500; size <= 65_540; size++) {
                            assertEquals("x".repeat(size), kind.getValue().apply(size));
                        }
                        assertEquals(65_536, Native.scratchSize(), kind.getKey());
                        return null;
                    }).get();
                }
            }
        }
    }

    @Test
    void jsonTextOfAnySizeGoesInTheScratchBufferOrInABufferOfItsOwn() throws Exception {
        // Roadmap 0.40 #48: the text is copied into the evaluation's scratch buffer, which its
        // thread keeps and which grows to the texts evaluated, up to 64 KiB, where each
        // evaluation made a buffer for its text and freed it; a longer text still has its own.
        try (Expression length = Expression.compile("$length(a) + b");
                Expression echo = Expression.compile("$");
                java.util.concurrent.ExecutorService executor =
                        java.util.concurrent.Executors.newSingleThreadExecutor()) {
            executor.submit(() -> {
                int[] sizes = {0, 1, 4_000, 4_081, 4_082, 4_083, 10_000, 65_521, 65_522, 65_523,
                    300_000, 20, 5_000};
                for (int size : sizes) {
                    String text = "{\"a\":\"" + "x".repeat(size) + "\",\"b\":1}";
                    assertEquals(size + 14, text.length());
                    long before = Native.scratchSize();
                    assertEquals(size + 1L, length.evaluateFromJson(text), "" + size);
                    assertEquals(Long.toString(size + 1L), length.evaluateJson(text), "" + size);
                    // The reply is written where the text was.
                    assertEquals(text, echo.evaluateJson(text), "" + size);
                    long after = Native.scratchSize();
                    if (text.length() <= 65_536) {
                        assertTrue(after >= text.length() && after <= 65_536, size + ": " + after);
                    } else {
                        assertEquals(before, after, "a text longer than a thread keeps");
                    }
                }
                assertEquals(65_536, Native.scratchSize());
                // Text that is not JSON, and no text.
                assertEquals("U2001", assertThrows(JlensException.class,
                        () -> length.evaluateJson("{\"a\":")).code());
                assertEquals("U2001", assertThrows(JlensException.class,
                        () -> length.evaluateJson("")).code());
                assertNull(length.evaluateJson((String) null));
                return null;
            }).get();
        }
    }
}
