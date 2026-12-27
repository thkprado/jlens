package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.time.Instant;
import java.util.ArrayList;
import java.util.Date;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.Semaphore;
import java.util.concurrent.TimeUnit;
import java.util.function.Function;
import java.util.stream.Stream;
import org.junit.jupiter.api.Test;

/**
 * The code of the Java chapter of the book ({@code docs/src/guides/java.md}), which includes it
 * between the {@code ANCHOR} comments. Keeping it here means every snippet of the chapter
 * compiles and runs.
 */
class GuideTest {
    @Test
    void quickStart() {
        // ANCHOR: quick_start
        try (Expression expression = Expression.compile("$sum(items[type = $kind].(price * qty))");
                Bindings books = Bindings.of(Map.of("kind", "book"))) {
            Map<String, Object> order = Map.of("items", List.of(
                    Map.of("type", "book", "price", 12.5, "qty", 2),
                    Map.of("type", "pen", "price", 1.5, "qty", 10)));
            assertEquals(25L, expression.evaluate(order, books));
            assertEquals("25", expression.evaluateJson(
                    "{\"items\": [{\"type\": \"book\", \"price\": 12.5, \"qty\": 2}]}", books));
        }
        // ANCHOR_END: quick_start
    }

    @Test
    void undefined() {
        // ANCHOR: undefined
        try (Expression missing = Expression.compile("missing");
                Expression none = Expression.compile("null")) {
            assertNull(missing.evaluateFromJson("{}"));          // undefined
            assertNull(none.evaluateFromJson("{}"));             // null
            assertNull(missing.evaluateJson("{}"));              // undefined
            assertEquals("null", none.evaluateJson("{}"));       // null
        }
        // ANCHOR_END: undefined
    }

    @Test
    void options() {
        // ANCHOR: options
        try (Expression clock = Expression.compile("[$now(), $random()]")) {
            Options fixed = Options.builder()
                    .now(Instant.parse("2024-01-02T03:04:05Z"))
                    .seed(7)
                    .build();
            List<?> first = (List<?>) clock.evaluate(Map.of(), fixed);
            assertEquals("2024-01-02T03:04:05.000Z", first.get(0));
            assertEquals(first, clock.evaluate(Map.of(), fixed));
        }

        try (Expression loop = Expression.compile("($f := function($n) { $f($n + 1) }; $f(0))")) {
            Options briefly = Options.builder().timeout(Duration.ofMillis(50)).build();
            JlensException error = assertThrows(JlensException.class, () -> loop.evaluate(Map.of(), briefly));
            assertEquals("D1012", error.code());
        }

        try (Expression sum = Expression.compile("$sum($map([1..1000], function($i) { $i }))")) {
            Options budget = Options.builder().maxSteps(1000).build();  // the same on every machine
            JlensException error = assertThrows(JlensException.class, () -> sum.evaluate(Map.of(), budget));
            assertEquals("U1006", error.code());
            assertEquals("1000", error.valueJson().orElseThrow());
        }
        // ANCHOR_END: options
    }

    @Test
    void input() {
        // ANCHOR: input
        List<Object> items = List.of(Map.of("sku", "A1"), Map.of("sku", "B2"));
        Map<String, Object> order = Map.of(
                "customer", Map.of("name", "Ada"),
                "items", items,
                "placed", new Date());                           // no JSON form
        try (Expression name = Expression.compile("customer.name");
                Expression all = Expression.compile("items");
                Expression text = Expression.compile("$string($)")) {
            assertEquals("Ada", name.evaluate(order));           // reads two fields of two maps
            assertSame(items, all.evaluate(order));              // the list itself, not a copy
            JlensException error = assertThrows(JlensException.class, () -> text.evaluate(order));
            assertEquals("U1004", error.code());                 // reading "placed" failed
        }
        // ANCHOR_END: input
    }

    @Test
    void jsonText() {
        // ANCHOR: json_text
        String body = """
                {"customer": {"name": "Ada", "tier": "gold"}, "log": [{"at": 1}, {"at": 2}]}""";
        try (Expression tier = Expression.compile("customer.tier")) {
            assertEquals("\"gold\"", tier.evaluateJson(body));  // "log" is only checked as JSON
            assertEquals("gold", tier.evaluateFromJson(body));
            JlensException error = assertThrows(JlensException.class, () -> tier.evaluateJson("{"));
            assertEquals("U2001", error.code());
        }
        // ANCHOR_END: json_text
    }

    @Test
    void document() {
        // ANCHOR: document
        try (Document order = Document.fromJson("""
                        {"total": 120, "customer": {"tier": "gold"}}""");
                Expression big = Expression.compile("total > 100");
                Expression gold = Expression.compile("customer.tier = 'gold'")) {
            assertEquals(true, big.evaluate(order));
            assertEquals(true, gold.evaluate(order));
        }
        // ANCHOR_END: document
    }

    @Test
    void documentWithoutNullFields() {
        // ANCHOR: document_nulls
        DocumentOptions noNulls = DocumentOptions.DEFAULTS.withDropNullFields(true);
        try (Document order = Document.fromJson("""
                        {"total": 120, "discount": null, "items": [{"sku": "a", "note": null}]}""",
                        null, noNulls);
                Expression discounted = Expression.compile("discount > 10");
                Expression fields = Expression.compile("$keys(items[0])")) {
            // With `"discount": null` kept, the comparison fails with T2010.
            assertNull(discounted.evaluate(order));
            assertEquals("sku", fields.evaluate(order));
        }
        // ANCHOR_END: document_nulls
    }

    @Test
    void documentMemory() {
        byte[] sampleText = "{\"items\": [{\"sku\": \"a\", \"price\": 2}]}"
                .getBytes(StandardCharsets.UTF_8);
        byte[] text = sampleText;
        // ANCHOR: document_memory
        // Once, on documents like the application's: native bytes per byte of text.
        double perByte;
        try (Document sample = Document.fromJson(sampleText)) {
            perByte = (double) sample.memorySize() / sampleText.length;
        }
        // The budget, in KiB: 512 MiB of native memory for the documents.
        Semaphore budget = new Semaphore(512 * 1024);

        // Before each conversion, reserve its estimate; release it when the document is closed.
        int kib = (int) Math.ceil(perByte * text.length / 1024);
        if (!budget.tryAcquire(kib)) throw new RejectedExecutionException("over the budget");
        try (Document document = Document.fromJson(text)) {
            // ... evaluate the rules against it ...
            assertTrue(document.memorySize() <= kib * 1024L);
        } finally {
            budget.release(kib);
        }

        // What the library holds in all, documents and evaluations, to check the estimates.
        NativeMemory memory = NativeMemory.read();
        // ANCHOR_END: document_memory
        assertTrue(memory.peak() >= memory.current());
    }

    @Test
    void documentsMemoryLimit() {
        byte[] text = "{\"items\": [{\"sku\": \"a\", \"price\": 2}]}".getBytes(StandardCharsets.UTF_8);
        // ANCHOR: documents_limit
        // Once, at start-up: what the documents may hold together, below the container's limit.
        Document.setMemoryLimit(2L << 30);

        try (Expression total = Expression.compile("$sum(items.price)");
                Document document = Document.fromJson(text)) {
            Object sum = total.evaluate(document);
            // ANCHOR_END: documents_limit
            assertEquals(2L, sum);
            // ANCHOR: documents_limit
        } catch (JlensException e) {
            if (!e.code().equals("U1001")) throw e;
            // Past the limit, on this thread: nothing of it is held. Refuse the document, or
            // retry it once others are closed.
        }
        // ANCHOR_END: documents_limit
        // The limit is the process's: other tests share it.
        Document.setMemoryLimit(0);
    }

    @Test
    void documentVariables() {
        String stored = """
                {"id": 7, "lines": [{"sku": "a", "qty": 1}], "history": ["..."]}""";
        String received = """
                {"id": 7, "lines": [{"sku": "a", "qty": 1}, {"sku": "b", "qty": 2}]}""";
        // ANCHOR: document_variables
        try (Expression added = Expression.compile("lines[$not(sku in $before.lines.sku)].sku");
                Document before = Document.fromJson(stored);
                Document after = Document.fromJson(received)) {
            assertEquals("b", added.evaluate(after, Map.of("before", before)));
        }
        // ANCHOR_END: document_variables

        // ANCHOR: document_variables_read
        try (Expression added = Expression.compile("lines[$not(sku in $before.lines.sku)].sku")) {
            Reads reads = added.reads();
            assertFalse(reads.everyBinding());
            Read read = reads.bindings().get("before");   // "id", "qty" and "history" skipped
            try (Document before = Document.fromJson(stored, read);
                    Document after = Document.fromJson(received, reads.input())) {
                assertEquals("b", added.evaluate(after, Map.of("before", before)));
            }
        }
        // ANCHOR_END: document_variables_read
    }

    @Test
    void threads() throws Exception {
        // ANCHOR: threads
        try (Expression total = Expression.compile("$sum(items.price)");
                Document order = Document.fromJson("""
                        {"items": [{"price": 2}, {"price": 3}]}""");
                ExecutorService pool = Executors.newVirtualThreadPerTaskExecutor()) {
            List<Future<Object>> results = new ArrayList<>();
            for (int i = 0; i < 1000; i++) {
                results.add(pool.submit(() -> total.evaluate(order)));
            }
            for (Future<Object> result : results) {
                assertEquals(5L, result.get());
            }
        }
        // ANCHOR_END: threads
    }

    @Test
    void platformThreads() throws Exception {
        ExecutorService requests = Executors.newVirtualThreadPerTaskExecutor();
        // Answered by a virtual thread, which needs a carrier.
        HostFunction fetchRate = args -> {
            try {
                return requests.submit(() -> args.get(0).equals("south") ? 2.0 : 1.5).get();
            } catch (InterruptedException | ExecutionException e) {
                throw new IllegalStateException(e);
            }
        };
        Map<String, Object> order = Map.of("region", "south", "weight", 5);
        List<Future<Object>> served = new ArrayList<>();
        // ANCHOR: platform_threads
        // Once, at start-up: as many threads as evaluations may wait at a time.
        ExecutorService evaluations = Executors.newFixedThreadPool(64);

        Bindings bindings = Bindings.builder().function("rate", 1, fetchRate).build();
        Expression shipping = Expression.compile("weight * $rate(region)");

        // Each request, on a virtual thread, which gives its carrier back until the result is there:
        Callable<Object> request =
                () -> evaluations.submit(() -> shipping.evaluate(order, bindings)).get();
        // ANCHOR_END: platform_threads
        for (int i = 0; i < 200; i++) served.add(requests.submit(request));
        for (Future<Object> cost : served) assertEquals(10L, cost.get(30, TimeUnit.SECONDS));
        shipping.close();
        bindings.close();
        evaluations.shutdown();
        requests.shutdown();
    }

    @Test
    void hostFunctions() {
        Map<String, Object> order = Map.of(
                "region", "south",
                "items", List.of(Map.of("weight", 2), Map.of("weight", 3)));
        // ANCHOR: host_functions
        Map<String, Double> rates = Map.of("north", 1.5, "south", 2.0);
        try (Bindings bindings = Bindings.builder()
                        .function("shipping", "<ns:n>", args ->
                                ((Number) args.get(0)).doubleValue() * rates.get((String) args.get(1)))
                        .build();
                Expression expression = Expression.compile("$shipping($sum(items.weight), region)")) {
            assertEquals(10L, expression.evaluate(order, bindings));
        }
        // ANCHOR_END: host_functions

        // ANCHOR: constant_list
        List<String> prefixes = List.of("40011234", "40015678");   // thousands, in practice
        Map<String, Object> batch = Map.of("items", List.of(
                Map.of("code", "4001567890"), Map.of("code", "5001567890")));
        try (Bindings bindings = Bindings.builder().value("prefixes", prefixes).build();
                Expression known = Expression.compile("items[$substring(code, 0, 8) in $prefixes].code")) {
            assertEquals("4001567890", known.evaluate(batch, bindings));
        }
        // ANCHOR_END: constant_list
    }

    @Test
    void hostExceptions() {
        // ANCHOR: host_exceptions
        IllegalStateException down = new IllegalStateException("the rate service is down");
        try (Bindings bindings = Bindings.builder()
                        .function("rate", 1, args -> {
                            throw down;
                        })
                        .build();
                Expression expression = Expression.compile("$rate(region)")) {
            Map<String, Object> order = Map.of("region", "south");
            IllegalStateException thrown =
                    assertThrows(IllegalStateException.class, () -> expression.evaluate(order, bindings));
            assertSame(down, thrown);
        }
        // ANCHOR_END: host_exceptions
    }

    @Test
    void functionsAsArguments() {
        Map<List<Object>, Long> stock = new java.util.HashMap<>();
        stock.put(List.of("A1", 1L), null);
        stock.put(List.of("A1", 2L), 7L);
        HostFunction lookup = args -> {
            Long found = stock.get(List.of(args.get(0), args.get(1)));
            if (found == null) throw new IllegalStateException("timed out");
            return found;
        };
        // ANCHOR: functions_as_arguments
        HostFunction retry = args -> {
            JsonataFunction step = (JsonataFunction) args.get(0);
            long times = (Long) args.get(1);
            for (long attempt = 1; ; attempt++) {
                try {
                    return step.call(attempt);
                } catch (RuntimeException e) {
                    if (attempt == times) throw e;
                }
            }
        };
        try (Bindings bindings = Bindings.builder()
                        .function("retry", 2, retry)
                        .function("lookup", 2, lookup)
                        .build();
                Expression expression = Expression.compile("$retry(function($i) { $lookup(sku, $i) }, 3)")) {
            assertEquals(7L, expression.evaluate(Map.of("sku", "A1"), bindings));
        }
        // ANCHOR_END: functions_as_arguments
    }

    @Test
    void errors() {
        // ANCHOR: errors
        JlensException error = assertThrows(JlensException.class,
                () -> Expression.compile("Account.Order[0;]"));
        assertEquals("S0202", error.code());
        assertEquals("Expected \"]\", got \";\"", error.getMessage());
        assertEquals(16, error.position().getAsInt());           // where it was detected
        assertEquals(15, error.start().getAsInt());              // the offending part of the source
        assertEquals(16, error.end().getAsInt());
        assertEquals(";", error.token().orElseThrow());
        // ANCHOR_END: errors

        // ANCHOR: error_value
        try (Expression expression = Expression.compile("customer.name + 1")) {
            JlensException notANumber = assertThrows(JlensException.class,
                    () -> expression.evaluate(Map.of("customer", Map.of("name", "Acme"))));
            assertEquals("T2001", notANumber.code());
            assertEquals("\"Acme\"", notANumber.valueJson().orElseThrow());
        }
        // ANCHOR_END: error_value
    }

    @Test
    void reads() {
        // ANCHOR: reads
        try (Expression expression = Expression.compile("$sum(items[type = $kind].(price * quantity))")) {
            Reads reads = expression.reads();
            assertEquals(new Read.Fields(Map.of("items", new Read.Fields(Map.of(
                            "price", Read.WHOLE, "quantity", Read.WHOLE, "type", Read.WHOLE)))),
                    reads.input());
            assertEquals(Map.of("kind", Read.WHOLE), reads.bindings());
            assertEquals("{\"input\":{\"items\":{\"price\":true,\"quantity\":true,\"type\":true}},"
                    + "\"bindings\":{\"kind\":true}}", reads.toJson());
        }
        // ANCHOR_END: reads

        // ANCHOR: reads_bindings
        try (Bindings bindings = Bindings.builder().function("tax", 1, args -> 0).build();
                Expression expression = Expression.compile("$tax(price)")) {
            assertEquals(Read.WHOLE, expression.reads().input());   // an unknown function
            assertEquals(new Read.Fields(Map.of("price", Read.WHOLE)),
                    expression.reads(bindings).input());
        }
        // ANCHOR_END: reads_bindings

        String text = """
                {"total": 120, "customer": {"tier": "gold", "notes": "..."}, "log": []}""";
        // ANCHOR: document_read
        try (Expression big = Expression.compile("total > 100");
                Expression gold = Expression.compile("customer.tier = 'gold'")) {
            Read read = Reads.union(List.of(big.reads(), gold.reads())).input();
            try (Document document = Document.fromJson(text, read)) {   // "notes" and "log" skipped
                assertEquals(true, big.evaluate(document));
                assertEquals(true, gold.evaluate(document));
            }
        }
        // ANCHOR_END: document_read

        // ANCHOR: read_union
        try (Expression big = Expression.compile("total > 100");
                Expression gold = Expression.compile("$order.customer.tier = 'gold'")) {
            // The document is the input of one expression and the variable $order of the other.
            Read read = Read.union(List.of(big.reads().input(), gold.reads().bindings().get("order")));
            try (Document document = Document.fromJson(text, read)) {
                assertEquals(true, big.evaluate(document));
                assertEquals(true, gold.evaluate((Document) null, Map.of("order", document)));
            }
        }
        // ANCHOR_END: read_union
    }

    @Test
    void builtins() {
        // ANCHOR: builtins
        Set<String> functions = Set.of("round", "sum", "string");
        Set<String> variables = Set.of("rate");
        // The names an expression may not use, and those it does not bind.
        Function<String, List<String>> refused = text -> {
            try (Expression expression = Expression.compile(text)) {
                Reads reads = expression.reads();
                Stream<String> builtins = expression.builtins().stream()
                        .filter(name -> !functions.contains(name));
                Stream<String> unknown = reads.bindings().keySet().stream()
                        .filter(name -> !variables.contains(name))
                        .filter(name -> !reads.locals().contains(name));
                return Stream.concat(builtins, unknown).toList();
            }
        };
        assertEquals(List.of(), refused.apply("$round($sum(items.price) * $rate, 2)"));
        assertEquals(List.of("millis"), refused.apply("($f := $millis; $string(id) & $f())"));
        assertEquals(List.of("price"), refused.apply("$sum(items.$price(sku)) * $rate"));
        // `$o` is the expression's own, though a path with no orders ends before it is bound.
        assertEquals(List.of(), refused.apply("orders.items@$o{$o.id: $sum($o.price)}"));
        assertEquals(List.of("o"), refused.apply("(orders.items@$o.sku; $o.id)"));
        // `$eval` evaluates a string, which may name any built-in: an application that allows
        // it refuses them at evaluation too, with a host function in each one's place.
        try (Bindings bindings = Bindings.builder()
                        .function("now", 0, args -> {
                            throw new IllegalArgumentException("$now is not allowed");
                        })
                        .build();
                Expression expression = Expression.compile("$eval('$now()')")) {
            JlensException error = assertThrows(
                    JlensException.class, () -> expression.evaluate(null, bindings));
            assertEquals("D3121", error.code());   // an error of the string's
        }
        // ANCHOR_END: builtins
    }

    @Test
    void audit() {
        // ANCHOR: audit
        try (Expression expression = Expression.compile(
                        "/** @label \"Big order\" */ $sum(items.(price * qty)) > $limit");
                Bindings limit = Bindings.of(Map.of("limit", 20))) {
            Map<String, Object> order = Map.of("items", List.of(
                    Map.of("price", 2.5, "qty", 4),
                    Map.of("price", 1, "qty", 3)));
            AuditOptions options = AuditOptions.of(AuditLevel.DECISIONS)
                    .withLimits(CaptureLimits.DEFAULTS.withMaxNodes(1000));
            AuditResult audited = expression.evaluateWithAudit(order, limit, options);
            assertEquals(false, audited.result());
            assertNull(audited.error());
            assertEquals("result: false\n✘ Big order — $sum(items.(price * qty)) > $limit → false (13 > 20)\n",
                    audited.explanation().text());
            AuditNode root = audited.audit().root();
            assertEquals("Big order", root.label());
            assertEquals(AuditNode.Outcome.FALSE, root.outcome());
            assertEquals(new AuditNode.Comparison(13L, 20L), root.decision());
        }
        // ANCHOR_END: audit
    }

    @Test
    void diagnostics() {
        String orderSchema = """
                {"type": "object", "properties": {
                    "status": {"type": "string", "enum": ["open", "closed"]},
                    "total": {"type": "number"}}}""";
        String customerSchema = """
                {"type": "object", "properties": {"limit": {"type": "number"}}}""";
        // ANCHOR: diagnostics
        try (Schema order = Schema.fromJson(orderSchema);
                Schema customer = Schema.fromJson(customerSchema);
                LanguageService service = LanguageService.builder()
                        .schema(order)                          // the input
                        .variable("customer", customer)         // $customer, and its fields
                        .function("discount", "<n:n>")          // $discount, a host function
                        .build()) {
            assertEquals(List.of(), service.diagnostics("$discount(total) > $customer.limit"));

            String stored = "status = 'shipped' and totl > 100";
            List<Diagnostic> found = service.diagnostics(stored);
            assertEquals(List.of("W0206", "W0201"), found.stream().map(Diagnostic::code).toList());
            Diagnostic field = found.get(1);
            assertEquals(Diagnostic.Severity.WARNING, field.severity());
            assertEquals("totl", stored.substring(field.span().start(), field.span().end()));
        }
        // ANCHOR_END: diagnostics
    }

    @Test
    void resultType() {
        String orderSchema = """
                {"type": "object", "properties": {
                    "customer": {"type": "object", "properties": {"name": {"type": "string"}}},
                    "items": {"type": "array", "items": {"type": "object",
                        "required": ["price", "quantity"],
                        "properties": {"price": {"type": "number"}, "quantity": {"type": "integer"}}}}}}""";
        // ANCHOR: result_type
        try (Schema order = Schema.fromJson(orderSchema);
                LanguageService conditions = LanguageService.builder()
                        .schema(order)
                        .resultType("boolean")                  // a rule's condition
                        .build();
                LanguageService lines = LanguageService.builder()
                        .schema(order)
                        .resultType("number")
                        .contextPath("items[]")                 // evaluated on each item
                        .build()) {
            String vip = "$contains(customer.name, 'VIP')";
            assertEquals("W0214", conditions.diagnostics(vip).getFirst().code());
            ResultType result = conditions.resultType(vip);
            assertEquals(ResultType.Check.MAYBE, result.check());
            assertEquals(List.of("boolean"), result.types());
            Span cause = result.undefined();                    // undefined without a customer
            assertEquals("customer", vip.substring(cause.start(), cause.end()));

            assertEquals(List.of(), lines.diagnostics("price * quantity"));
            assertEquals(ResultType.Check.ALWAYS, lines.resultType("price * quantity").check());
        }
        // ANCHOR_END: result_type
    }

    @Test
    void documents() {
        String orderSchema = """
                {"$id": "https://example.com/schemas/order.json",
                 "type": "object", "properties": {
                    "customer": {"$ref": "common.json#/$defs/person"},
                    "carrier": {"$ref": "carrier.json"}}}""";
        String commonSchema = """
                {"$defs": {"person": {"type": "object", "properties": {
                    "name": {"type": "string"}}}}}""";
        // ANCHOR: documents
        try (Schema order = Schema.loader()
                        .document("https://example.com/schemas/common.json", commonSchema)
                        .load(orderSchema);
                LanguageService service = LanguageService.of(order)) {
            assertEquals("W0201", service.diagnostics("customer.nme").getFirst().code());

            // carrier.json was not given: its place is unknown, and nothing is warned under it.
            assertEquals(List.of(), service.diagnostics("carrier.anything"));
            assertEquals(List.of("https://example.com/schemas/carrier.json"),
                    order.missingDocuments());
            UnresolvedRef carrier = order.unresolved().getFirst();
            assertEquals("#/properties/carrier", carrier.place());
            assertEquals("carrier.json", carrier.reference());
        }
        // ANCHOR_END: documents
    }

    @Test
    void uses() {
        String orderSchema = """
                {"type": "object", "required": ["active"], "properties": {
                    "active": {"type": "boolean"},
                    "status": {"type": "string", "enum": ["open", "closed"]}}}""";
        String newOrderSchema = orderSchema
                .replace("\"boolean\"", "\"string\"")
                .replace("[\"open\", \"closed\"]", "[\"open\", \"held\", \"closed\"]");
        // ANCHOR: uses
        String stored;   // kept beside the expression
        try (Schema order = Schema.fromJson(orderSchema);
                LanguageService service = LanguageService.of(order);
                Expression expression = Expression.compile("active = true and status = 'open'")) {
            Uses uses = service.uses(expression);
            Use active = uses.input().get("active");
            assertEquals(List.of("boolean"), active.types());
            assertEquals(true, active.required());
            assertEquals(List.of("open", "closed"), uses.input().get("status").enumeration());
            stored = uses.toJson();
        }

        // Later, with the new version of the schema: the diagnostics see that active is now a
        // string, not that status may now be held.
        try (Schema order = Schema.fromJson(newOrderSchema);
                LanguageService service = LanguageService.of(order);
                Expression expression = Expression.compile("active = true and status = 'open'")) {
            List<String> codes = service.diagnostics("active = true and status = 'open'").stream()
                    .map(Diagnostic::code)
                    .toList();
            assertEquals(List.of("W0210"), codes);

            UsesChanges changes = Uses.fromJson(stored).changes(service.uses(expression));
            assertFalse(changes.isEmpty());
            UsesChanges.UseChanges active = changes.input().changed().get("active");
            assertEquals(List.of("boolean"), active.types().before());
            assertEquals(List.of("string"), active.types().after());
            UsesChanges.EnumChange status = changes.input().changed().get("status").enumeration();
            assertEquals(List.of("held"), status.added());
            assertEquals(List.of(), status.removed());
        }
        // ANCHOR_END: uses
    }

    @Test
    void fields() {
        String orderSchema = """
                {"type": "object", "required": ["status"], "properties": {
                    "status": {"type": "string", "title": "Status", "enum": ["open", "closed"],
                               "x-attribute-id": "A17"},
                    "lines": {"type": "array", "items": {"type": "object", "properties": {
                        "sku": {"type": "string", "x-jlens-domain": "products"}}}},
                    "internal": {"type": "string", "x-jlens-hidden": true}}}""";
        // ANCHOR: fields
        try (Schema order = Schema.fromJson(orderSchema);
                LanguageService service = LanguageService.of(order)) {
            List<ListedField> fields = service.fields();
            assertEquals(List.of("$", "lines", "lines[]", "lines[].sku", "status"),
                    fields.stream().map(ListedField::path).toList());
            ListedField status = fields.get(4);
            assertEquals("Status", status.label());
            assertEquals(true, status.required());
            assertEquals(List.of("open", "closed"), status.enumeration());
            assertEquals("A17", status.extensions().get("x-attribute-id"));
            assertEquals("array<object>", fields.get(1).typeSummary());
            assertEquals("products", fields.get(3).domain());
        }
        // ANCHOR_END: fields
    }

    @Test
    void rename() {
        String version1 = """
                {"type": "object", "properties": {
                    "lines": {"type": "array", "x-attribute-id": "L", "items": {
                        "type": "object", "properties": {
                            "qty": {"type": "integer", "x-attribute-id": "Q"},
                            "price": {"type": "number", "x-attribute-id": "P"}}}},
                    "status": {"type": "string", "x-attribute-id": "S"}}}""";
        String version2 = """
                {"type": "object", "properties": {
                    "items": {"type": "array", "x-attribute-id": "L", "items": {
                        "type": "object", "properties": {
                            "quantity": {"type": "integer", "x-attribute-id": "Q"},
                            "price": {"type": "number", "x-attribute-id": "P"}}}},
                    "status": {"type": "string", "x-attribute-id": "S"}}}""";
        // ANCHOR: rename
        try (Schema old = Schema.fromJson(version1);
                Schema current = Schema.fromJson(version2);
                LanguageService before = LanguageService.of(old);
                LanguageService after = LanguageService.of(current);
                Expression rule = Expression.compile(
                        "status = 'open' and $sum(lines.(qty * price)) > 100")) {
            // The table, from the two versions' fields matched by the application's key.
            Map<Object, String> byKey = new HashMap<>();
            for (ListedField field : after.fields()) {
                Object key = field.extensions().get("x-attribute-id");
                if (key != null) byKey.put(key, field.path());
            }
            Map<String, String> renames = new TreeMap<>();
            for (ListedField field : before.fields()) {
                String path = byKey.get(field.extensions().get("x-attribute-id"));
                if (path != null) renames.put(field.path(), path);
            }
            Renamed renamed = before.rename(rule, renames);
            assertEquals("status = 'open' and $sum(items.(quantity * price)) > 100",
                    renamed.text());
            assertEquals(List.of(), renamed.unsure());
            // The rewritten rule uses nothing the new version does not have.
            try (Expression migrated = Expression.compile(renamed.text())) {
                assertTrue(after.uses(migrated).input().values().stream()
                        .noneMatch(Use::unknown));
            }
        }
        // ANCHOR_END: rename
    }
}
