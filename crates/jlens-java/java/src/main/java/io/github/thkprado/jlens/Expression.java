package io.github.thkprado.jlens;

import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.function.Function;
import java.util.function.LongSupplier;
import java.util.function.Supplier;

/**
 * A compiled JSONata expression. Compile it once and evaluate it as often as needed, from any
 * number of threads, virtual ones included.
 *
 * {@snippet :
 * try (Expression expression = Expression.compile("$sum(items.price)")) {
 *     Object total = expression.evaluateFromJson("{\"items\": [{\"price\": 2}, {\"price\": 3.5}]}");
 *     // total is the Double 5.5
 *     String text = expression.evaluateJson("{\"items\": [{\"price\": 2}, {\"price\": 3}]}");
 *     // text is "5"
 * }
 * }
 *
 * <p>An expression holds native memory: close it when done. One never closed is freed once it
 * becomes unreachable, by a {@link Cleaner}. Evaluating a closed expression throws an {@link
 * IllegalStateException}.
 *
 * <p>The {@code evaluate} and {@code evaluateFromJson} methods return the result as Java
 * objects, built for each evaluation, which the caller may modify:
 *
 * <ul>
 *   <li>an object as a {@link java.util.LinkedHashMap}, its fields in their order;
 *   <li>an array as an {@link java.util.ArrayList};
 *   <li>a string as a {@link String};
 *   <li>a number as a {@link Long} when it is integral and in the range of a {@code long},
 *       and as a {@link Double} otherwise ({@code 1.5}, {@code 1e20});
 *   <li>a boolean as a {@link Boolean};
 *   <li>{@code null} as {@code null}.
 * </ul>
 *
 * <p>A result that is undefined (JSONata's "no match") is {@code null} too. The {@code
 * evaluateJson} methods tell them apart: they return the result as JSON text, {@code null} when
 * it is undefined and the text {@code "null"} for {@code null}.
 *
 * <p>Each method takes {@link Bindings} too, the variables and {@link HostFunction}s the
 * expression refers to as {@code $name}. An exception a host function throws ends the
 * evaluation, which throws it again, unchanged.
 */
public final class Expression implements AutoCloseable {
    private final String source;
    private final long handle;
    private final Cleaner.Cleanable cleanable;
    private volatile boolean closed;
    /** How many sets of host functions have a shape of their own in {@link #shapes}. */
    private static final int SETS = 4;
    /**
     * What the expression reads of Java objects as input, found at the first evaluation with each
     * of the first {@link #SETS} sets of host functions, and then once for any others: an
     * application has one set, or a few.
     */
    private volatile Shaped[] shapes = {};

    /**
     * What the expression reads of its input with the host functions {@code signatures} ({@link
     * Bindings#signatures}), {@code null} when it does not read it.
     */
    private record Shaped(String signatures, Reader.Shape shape) {}

    private Expression(String source, long handle) {
        this.source = source;
        this.handle = handle;
        this.cleanable = Native.cleanable(this, Native.EXPRESSION, handle);
    }

    /**
     * Compiles {@code source}.
     *
     * @param source the expression's text
     * @return the compiled expression
     * @throws JlensException when the source is not a valid expression ({@code S0xxx})
     */
    public static Expression compile(String source) {
        long buffer = Native.buffer(source);
        try {
            return new Expression(source, Native.handle(Native.compile(buffer)));
        } finally {
            Native.free(buffer);
        }
    }

    /**
     * The source the expression was compiled from.
     *
     * @return the source
     */
    public String source() {
        return source;
    }

    /**
     * Evaluates the expression with no input.
     *
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the evaluation fails
     */
    public Object evaluate() {
        return evaluateFromJson((byte[]) null, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document.
     *
     * @param input the document; {@code null} is JSON's {@code null}, as {@link
     *     #evaluate(Object)} reads it, since Java picks this method for {@code evaluate(null)}
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the evaluation fails
     */
    public Object evaluate(Document input) {
        return evaluate(input, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with options.
     *
     * @param input the document; {@code null} is JSON's {@code null}, as {@link
     *     #evaluate(Object, Options)} reads it, since Java picks this method for {@code
     *     evaluate(null, options)}
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the evaluation fails
     */
    public Object evaluate(Document input, Options options) {
        // A NullPointerException before 0.38 #7.
        if (input == null) return evaluate((Object) null, Bindings.NONE, options);
        return onDocument(input, Bindings.NONE, options, Native.VALUES,
                reply -> Native.values(reply, null));
    }

    /**
     * Evaluates the expression against a document, with other documents bound to variables:
     * each is the value of {@code $name}, read where it is, never copied nor made into Java
     * objects. Use it for an expression that reads more than one document, such as two versions
     * of a record, or a record and a table it refers to.
     *
     * {@snippet :
     * try (Expression grew = Expression.compile("total > $before.total");
     *      Document before = Document.fromJson(stored);
     *      Document after = Document.fromJson(received)) {
     *     Object answer = grew.evaluate(after, Map.of("before", before));
     * }
     * }
     *
     * <p>A name is given with or without its leading {@code $}. One document may be bound to
     * several names, and be the input too. The documents may each keep only the fields the
     * expression reads of its variable, which {@link #reads()} gives by name ({@link
     * Reads#bindings()}).
     *
     * @param input the document, {@code null} for no input: the expression then runs on its
     *     variables alone
     * @param documents the documents bound to variables, by name
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the evaluation fails
     * @throws IllegalStateException when the expression or a document was closed
     */
    public Object evaluate(Document input, Map<String, Document> documents) {
        return evaluate(input, documents, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with other documents bound to variables, as
     * {@link #evaluate(Document, Map)} does, and with bindings. A document takes the place of a
     * variable or a host function of the same name in the bindings, for this evaluation: the
     * bindings stay as they are, built once for every evaluation.
     *
     * @param input the document, {@code null} for no input
     * @param documents the documents bound to variables, by name
     * @param bindings the variables and host functions of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the evaluation fails
     * @throws IllegalStateException when the expression, a document or the bindings were closed
     */
    public Object evaluate(Document input, Map<String, Document> documents, Bindings bindings) {
        return evaluate(input, documents, bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with other documents bound to variables, as
     * {@link #evaluate(Document, Map, Bindings)} does, with bindings ({@link Bindings#NONE} for
     * none) and options.
     *
     * @param input the document, {@code null} for no input
     * @param documents the documents bound to variables, by name
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the evaluation fails
     * @throws IllegalStateException when the expression, a document or the bindings were closed
     */
    public Object evaluate(Document input, Map<String, Document> documents, Bindings bindings,
            Options options) {
        return onDocuments(input, documents, bindings, options, Native.VALUES,
                reply -> Native.values(reply, null));
    }

    /**
     * Evaluates the expression against Java objects, read as JSON values one level at a time as
     * the evaluation reaches them: a path reads one entry of a map, an index one item of a list.
     * The objects read are:
     *
     * <ul>
     *   <li>a {@link Map} with {@link String} keys, as an object, its fields in the map's order;
     *   <li>a {@link java.util.List}, as an array;
     *   <li>a {@link String}, a {@link Boolean} and {@code null}, as themselves;
     *   <li>an {@link Integer}, {@link Long}, {@link Short}, {@link Byte}, {@link Double}, {@link
     *       Float}, {@link java.math.BigInteger} or {@link java.math.BigDecimal}, as a number, a
     *       {@code double}; one that is not finite as {@code null}, as JSON has none.
     * </ul>
     *
     * <p>Any other object, a key that is not a string, a map or list inside itself, or one nested
     * more than 1,000 levels deep fails the evaluation with {@code U1004} when it is read, and so
     * does a map or list that throws an exception, which is then the error's cause. A string is a
     * JSON string, not JSON text: {@link #evaluateFromJson(String)} parses text. A {@link
     * Document} is evaluated as one.
     *
     * <p>A map or list of the input that the result holds unchanged is returned as itself, not
     * copied, as {@code $} returns the input: modifying it modifies the input. The objects must
     * not change during the evaluation.
     *
     * <p>A map or list may compute its values when it is asked for them. One of the application's
     * own class is asked only for what the evaluation reaches, once: a field with {@code get}
     * and {@code containsKey}, a map whole with {@code size} and {@code entrySet}, and the four
     * must agree; the length of a list with {@code size}, an item by its index with {@code get}
     * when the list is {@link java.util.RandomAccess} or extends {@link java.util.AbstractList},
     * and the list whole, in its order, otherwise. The JDK's maps and lists hold their values,
     * as do those of the classes that extend them and leave the way they are read as it is, and
     * the other maps that are {@link java.io.Serializable}: the fields that the expression reads
     * anywhere may be read of them ahead of the evaluation. One that computes its values may wait
     * for them, as a {@link HostFunction} may, on a virtual thread too.
     *
     * @param input the input
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input cannot be read ({@code U1004}) or the evaluation
     *     fails
     */
    public Object evaluate(Object input) {
        return evaluate(input, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against Java objects, with options, as {@link #evaluate(Object)}
     * does.
     *
     * @param input the input
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input cannot be read ({@code U1004}) or the evaluation
     *     fails
     */
    public Object evaluate(Object input, Options options) {
        return evaluate(input, Bindings.NONE, options);
    }

    /**
     * Evaluates the expression against Java objects, with bindings, as {@link #evaluate(Object)}
     * does.
     *
     * @param input the input
     * @param bindings the variables and host functions of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input cannot be read ({@code U1004}) or the evaluation
     *     fails
     */
    public Object evaluate(Object input, Bindings bindings) {
        return evaluate(input, bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against Java objects, with bindings and options, as {@link
     * #evaluate(Object)} does.
     *
     * @param input the input
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input cannot be read ({@code U1004}) or the evaluation
     *     fails
     */
    public Object evaluate(Object input, Bindings bindings, Options options) {
        if (input instanceof Document document) {
            return onDocument(document, bindings, options, Native.VALUES,
                    reply -> Native.values(reply, null));
        }
        long expression = live();
        long bound = bindings.live();
        Reader reader = new Reader(inputShape(bindings));
        try {
            return run(bindings, reader, 0,
                    () -> ScopedValue.where(Reader.CURRENT, reader).call(() -> options.evaluate(
                            o -> Native.evaluateSource(expression, reader, input, bound, o,
                                    Native.VALUES))),
                    reply -> Native.values(reply, reader.nodes()));
        } finally {
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(bindings);
        }
    }

    /**
     * Evaluates the expression against JSON text. Only the fields the expression reads with its
     * bindings are parsed, as {@link #reads(Bindings)} gives them.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(String input) {
        return evaluateFromJson(utf8(input), Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text, with options.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(String input, Options options) {
        return evaluateFromJson(utf8(input), Bindings.NONE, options);
    }

    /**
     * Evaluates the expression against JSON text, with bindings.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(String input, Bindings bindings) {
        return evaluateFromJson(utf8(input), bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text, with bindings and options.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(String input, Bindings bindings, Options options) {
        return evaluateFromJson(utf8(input), bindings, options);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(byte[] input) {
        return evaluateFromJson(input, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8, with options.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(byte[] input, Options options) {
        return evaluateFromJson(input, Bindings.NONE, options);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8, with bindings.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(byte[] input, Bindings bindings) {
        return evaluateFromJson(input, bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8, with bindings and options.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as Java objects, {@code null} when it is undefined or {@code null}
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public Object evaluateFromJson(byte[] input, Bindings bindings, Options options) {
        return onText(input, bindings, options, Native.VALUES, reply -> Native.values(reply, null));
    }

    /**
     * Evaluates the expression with no input.
     *
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     */
    public String evaluateJson() {
        return evaluateJson((byte[]) null, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text. Only the fields the expression reads with its
     * bindings are parsed, as {@link #reads(Bindings)} gives them.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(String input) {
        return evaluateJson(utf8(input), Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text, with options.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(String input, Options options) {
        return evaluateJson(utf8(input), Bindings.NONE, options);
    }

    /**
     * Evaluates the expression against JSON text, with bindings.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(String input, Bindings bindings) {
        return evaluateJson(utf8(input), bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text, with bindings and options.
     *
     * @param input the input as JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(String input, Bindings bindings, Options options) {
        return evaluateJson(utf8(input), bindings, options);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(byte[] input) {
        return evaluateJson(input, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8, with options.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(byte[] input, Options options) {
        return evaluateJson(input, Bindings.NONE, options);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8, with bindings.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(byte[] input, Bindings bindings) {
        return evaluateJson(input, bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against JSON text in UTF-8, with bindings and options.
     *
     * @param input the input as UTF-8 JSON text, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the input is not JSON ({@code U2001}) or the evaluation fails
     */
    public String evaluateJson(byte[] input, Bindings bindings, Options options) {
        return onText(input, bindings, options, Native.JSON, (byte[] reply) -> Native.json(reply));
    }

    /**
     * Evaluates the expression against a document.
     *
     * @param input the document
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     */
    public String evaluateJson(Document input) {
        return evaluateJson(input, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with options.
     *
     * @param input the document
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     */
    public String evaluateJson(Document input, Options options) {
        return evaluateJson(input, Bindings.NONE, options);
    }

    /**
     * Evaluates the expression against a document, with bindings.
     *
     * @param input the document
     * @param bindings the variables and host functions of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     */
    public String evaluateJson(Document input, Bindings bindings) {
        return evaluateJson(input, bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with bindings and options.
     *
     * @param input the document
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     */
    public String evaluateJson(Document input, Bindings bindings, Options options) {
        return onDocument(input, bindings, options, Native.JSON, (byte[] reply) -> Native.json(reply));
    }

    /**
     * Evaluates the expression against a document, with other documents bound to variables, as
     * {@link #evaluate(Document, Map)} does.
     *
     * @param input the document, {@code null} for no input
     * @param documents the documents bound to variables, by name
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     * @throws IllegalStateException when the expression or a document was closed
     */
    public String evaluateJson(Document input, Map<String, Document> documents) {
        return evaluateJson(input, documents, Bindings.NONE, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with other documents bound to variables and
     * with bindings, as {@link #evaluate(Document, Map, Bindings)} does.
     *
     * @param input the document, {@code null} for no input
     * @param documents the documents bound to variables, by name
     * @param bindings the variables and host functions of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     * @throws IllegalStateException when the expression, a document or the bindings were closed
     */
    public String evaluateJson(Document input, Map<String, Document> documents,
            Bindings bindings) {
        return evaluateJson(input, documents, bindings, Options.DEFAULTS);
    }

    /**
     * Evaluates the expression against a document, with other documents bound to variables,
     * with bindings ({@link Bindings#NONE} for none) and options, as {@link #evaluate(Document,
     * Map, Bindings)} does.
     *
     * @param input the document, {@code null} for no input
     * @param documents the documents bound to variables, by name
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @return the result as JSON text, {@code null} when it is undefined
     * @throws JlensException when the evaluation fails
     * @throws IllegalStateException when the expression, a document or the bindings were closed
     */
    public String evaluateJson(Document input, Map<String, Document> documents, Bindings bindings,
            Options options) {
        return onDocuments(input, documents, bindings, options, Native.JSON,
                (byte[] reply) -> Native.json(reply));
    }

    /**
     * Evaluates the expression against Java objects and records how the result was reached, at
     * {@link AuditLevel#DECISIONS}. The input is written whole first, as the audit hashes it; the
     * objects read are those of {@link #evaluate(Object)}. An error of the evaluation does not
     * throw: it is the result's {@link AuditResult#error()}.
     *
     * {@snippet :
     * try (Expression rule = Expression.compile("age >= 18 and country = 'BR'")) {
     *     AuditResult audited = rule.evaluateWithAudit(Map.of("age", 15, "country", "BR"));
     *     // audited.result() is false; audited.explanation().text() says why:
     *     // result: false
     *     // ✘ age >= 18 → false (15 >= 18)
     * }
     * }
     *
     * @param input the input, {@code null} for no input
     * @return the result, its audit and its explanation
     * @throws IllegalArgumentException when the input holds an object {@link #evaluate(Object)}
     *     does not read, a key that is not a string, or a map or list inside itself, or is a
     *     {@link Document}
     * @throws JlensException with the code {@code U1001} when the input is nested more than 1,000
     *     levels deep: it is refused before the evaluation, so no audit records it
     */
    public AuditResult evaluateWithAudit(Object input) {
        return evaluateWithAudit(input, Bindings.NONE, Options.DEFAULTS, AuditOptions.DEFAULTS);
    }

    /**
     * Evaluates the expression against Java objects and records how the result was reached, as
     * {@link #evaluateWithAudit(Object)} does, with audit options.
     *
     * @param input the input, {@code null} for no input
     * @param audit what the audit records, and within which limits
     * @return the result, its audit and its explanation
     * @throws IllegalArgumentException when the input cannot be written, as for {@link
     *     #evaluateWithAudit(Object)}
     * @throws JlensException with the code {@code U1001} when the input is too deep, as for
     *     {@link #evaluateWithAudit(Object)}
     */
    public AuditResult evaluateWithAudit(Object input, AuditOptions audit) {
        return evaluateWithAudit(input, Bindings.NONE, Options.DEFAULTS, audit);
    }

    /**
     * Evaluates the expression against Java objects and records how the result was reached, as
     * {@link #evaluateWithAudit(Object)} does, with bindings.
     *
     * @param input the input, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @return the result, its audit and its explanation
     * @throws IllegalArgumentException when the input cannot be written, as for {@link
     *     #evaluateWithAudit(Object)}
     * @throws JlensException with the code {@code U1001} when the input is too deep, as for
     *     {@link #evaluateWithAudit(Object)}
     */
    public AuditResult evaluateWithAudit(Object input, Bindings bindings) {
        return evaluateWithAudit(input, bindings, Options.DEFAULTS, AuditOptions.DEFAULTS);
    }

    /**
     * Evaluates the expression against Java objects and records how the result was reached, as
     * {@link #evaluateWithAudit(Object)} does, with bindings and audit options.
     *
     * @param input the input, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @param audit what the audit records, and within which limits
     * @return the result, its audit and its explanation
     * @throws IllegalArgumentException when the input cannot be written, as for {@link
     *     #evaluateWithAudit(Object)}
     * @throws JlensException with the code {@code U1001} when the input is too deep, as for
     *     {@link #evaluateWithAudit(Object)}
     */
    public AuditResult evaluateWithAudit(Object input, Bindings bindings, AuditOptions audit) {
        return evaluateWithAudit(input, bindings, Options.DEFAULTS, audit);
    }

    /**
     * Evaluates the expression against Java objects and records how the result was reached, as
     * {@link #evaluateWithAudit(Object)} does, with bindings, options and audit options. An
     * exception a host function throws does not throw either: the result's error has its code
     * and has it as its cause.
     *
     * @param input the input, {@code null} for no input
     * @param bindings the variables and host functions of the evaluation
     * @param options the options of the evaluation
     * @param audit what the audit records, and within which limits
     * @return the result, its audit and its explanation
     * @throws IllegalArgumentException when the input cannot be written, as for {@link
     *     #evaluateWithAudit(Object)}
     * @throws JlensException with the code {@code U1001} when the input is too deep, as for
     *     {@link #evaluateWithAudit(Object)}
     */
    public AuditResult evaluateWithAudit(Object input, Bindings bindings, Options options,
            AuditOptions audit) {
        if (input instanceof Document) {
            throw new IllegalArgumentException(
                    "jlens: an audit evaluates Java objects, not a Document");
        }
        byte[] values = input == null ? null : Writer.value(input, "the input");
        long expression = live();
        long bound = bindings.live();
        long buffer = 0;
        long auditBuffer = 0;
        try {
            if (values != null) buffer = Native.buffer(values);
            if (!audit.equals(AuditOptions.DEFAULTS)) auditBuffer = Native.buffer(audit.toJson());
            long in = buffer;
            long recorded = auditBuffer;
            LongSupplier evaluation = () -> options.<Long>evaluate(
                    o -> Native.evaluateAudited(expression, in, bound, o, recorded));
            Host host = bindings.functions ? new Host(bindings, null) : null;
            int text = values == null ? 0 : values.length;
            int at = host == null ? Carriers.NOWHERE : Carriers.enter(text);
            long reply;
            try {
                reply = host == null
                        ? evaluation.getAsLong()
                        : ScopedValue.where(Host.CURRENT, host).call(evaluation::getAsLong);
            } finally {
                Carriers.leave(at);
            }
            @SuppressWarnings("unchecked")
            Map<String, Object> decoded = (Map<String, Object>) Native.values(reply);
            return Audits.result(decoded, host);
        } finally {
            if (buffer != 0) Native.free(buffer);
            if (auditBuffer != 0) Native.free(auditBuffer);
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(bindings);
        }
    }

    /** Evaluates against UTF-8 JSON text, or no input, in {@code format}, and decodes the reply. */
    private <T> T onText(byte[] input, Bindings bindings, Options options, int format,
            Function<byte[], T> decode) {
        long expression = live();
        long bound = bindings.live();
        try {
            return run(bindings, null, input == null ? 0 : input.length,
                    () -> options.evaluate(o -> Native.evaluate(expression, input, bound, o, format)),
                    decode);
        } finally {
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(bindings);
        }
    }

    /** Evaluates against a document, in {@code format}, and decodes the reply. */
    private <T> T onDocument(Document input, Bindings bindings, Options options, int format,
            Function<byte[], T> decode) {
        long expression = live();
        long document = input.live();
        long bound = bindings.live();
        try {
            return run(bindings, null, 0,
                    () -> options.evaluate(
                            o -> Native.evaluateDocument(expression, document, bound, o, format)),
                    decode);
        } finally {
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(input);
            Reference.reachabilityFence(bindings);
        }
    }

    /**
     * Evaluates against a document, or no input, with {@code documents} bound to variables, in
     * {@code format}, and decodes the reply.
     */
    private <T> T onDocuments(Document input, Map<String, Document> documents, Bindings bindings,
            Options options, int format, Function<byte[], T> decode) {
        long expression = live();
        long document = input == null ? 0 : input.live();
        Document.Listed listed = Document.listed(documents);
        byte[] list = listed.bytes();
        long bound = bindings.live();
        try {
            return run(bindings, null, 0,
                    () -> options.evaluate(o -> Native.evaluateDocumentWith(expression, document,
                            list, bound, o, format)),
                    decode);
        } finally {
            Reference.reachabilityFence(this);
            Reference.reachabilityFence(input);
            // The documents themselves: the map may lose them while the evaluation runs.
            Reference.reachabilityFence(listed);
            Reference.reachabilityFence(bindings);
        }
    }

    /**
     * Runs {@code evaluation} and decodes its reply. With host functions, the evaluation runs
     * with a {@link Host}, and an error that stands for an exception of theirs throws it again.
     * One that the documents' memory limit refused runs again, once, when there may be room for
     * its conversions since: they are made before the expression runs, and so before any host
     * function. One that may call Java back, for a host function or for {@code reader} to read
     * its input, {@code null} for none, tells the {@link Carriers}, with the bytes of its JSON
     * {@code text}, 0 for none.
     */
    private static <T> T run(Bindings bindings, Reader reader, long text,
            Supplier<byte[]> evaluation, Function<byte[], T> decode) {
        Host host = bindings.functions ? new Host(bindings, reader) : null;
        boolean again = false;
        while (true) {
            byte[] reply;
            int at = reader != null || host != null ? Carriers.enter(text) : Carriers.NOWHERE;
            try {
                reply = host == null
                        ? evaluation.get()
                        : ScopedValue.where(Host.CURRENT, host).call(evaluation::get);
            } finally {
                Carriers.leave(at);
            }
            try {
                T result = decode.apply(reply);
                if (again) Room.served(true);
                return result;
            } catch (JlensException e) {
                if (!Room.made(e, again)) {
                    if (reader != null) reader.explain(e);
                    throw host == null ? e : Host.sneaky(host.thrown(e));
                }
                again = true;
            }
        }
    }

    private static byte[] utf8(String text) {
        return text == null ? null : Native.utf8(text);
    }

    /**
     * What the expression reads of its input and of its bindings (ADR 0016): the fields to keep
     * of a {@link Document} only this expression evaluates.
     *
     * <p>It holds for any bindings, so the call of a function that is not built in reads its
     * context whole, and so does one of a function of the expression's that may reach such a
     * function: {@link #reads(Bindings)} knows the host functions of the bindings.
     *
     * @return the reads
     * @throws IllegalStateException when the expression was closed
     */
    public Reads reads() {
        return reads(Bindings.NONE);
    }

    /**
     * What the expression reads of its input and of its bindings (ADR 0016) when it is evaluated
     * with {@code bindings}: as {@link #reads()}, except that a call to one of their host
     * functions, which receives its arguments and nothing else, reads its arguments alone, and
     * the context that a {@code -} of its signature may take. {@code $tax(price)} then reads
     * {@code price}, where {@link #reads()} reads the whole input. Any other variable is a value,
     * wherever the expression puts it. {@link Bindings#NONE} tells nothing of the functions, as
     * {@link #reads()}.
     *
     * @param bindings the bindings the expression is evaluated with, with all their host functions
     * @return the reads
     * @throws IllegalStateException when the expression or the bindings were closed
     */
    public Reads reads(Bindings bindings) {
        long expression = live();
        try {
            return Reads.fromJson(Native.json(Native.reads(expression, bindings.live())));
        } finally {
            Reference.reachabilityFence(bindings);
            Reference.reachabilityFence(this);
        }
    }

    /**
     * The built-in functions the expression names, without the {@code $}, sorted and each once:
     * an application that allows only some functions refuses the expressions that name others.
     *
     * <p>A name counts wherever it is a variable, called or not: {@code $map(xs, $string)}
     * names {@code string}, and {@code ($f := $max; $f(a))} names {@code max}. It counts also
     * where a variable of the expression's, or a binding, of the same name takes the built-in's
     * place. What a string given to {@code $eval} names is known only when it is evaluated: an
     * expression that names {@code eval} may call any built-in, which only a binding of the
     * built-in's name refuses there.
     *
     * @return the names, which cannot be changed
     * @throws IllegalStateException when the expression was closed
     */
    public List<String> builtins() {
        long expression = live();
        try {
            List<String> names = new ArrayList<>();
            for (Object name : (List<?>) Json.parse(Native.json(Native.builtins(expression)))) {
                names.add((String) name);
            }
            return List.copyOf(names);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /** Frees the native expression. Closing it again does nothing. */
    @Override
    public void close() {
        closed = true;
        cleanable.clean();
    }

    long live() {
        if (closed) throw new IllegalStateException("jlens: the expression was closed");
        return handle;
    }

    /**
     * What the expression reads of its input when it is evaluated with {@code bindings}, for the
     * {@link Reader} of Java objects. Of two threads that find it at once, one may keep it.
     */
    private Reader.Shape inputShape(Bindings bindings) {
        Shaped[] known = shapes;
        for (Shaped one : known) {
            if (Objects.equals(one.signatures, bindings.signatures)) return one.shape;
        }
        if (known.length > SETS) return known[SETS].shape;
        Shaped found;
        if (known.length == SETS) {
            // The last one, which holds for any bindings and is found by no signatures.
            found = new Shaped("", Reader.Shape.of(reads().input()));
        } else if (bindings == Bindings.NONE) {
            // Of which `reads` would say what holds for any.
            try (Bindings none = Bindings.builder().build()) {
                found = new Shaped(null, Reader.Shape.of(reads(none).input()));
            }
        } else {
            found = new Shaped(bindings.signatures, Reader.Shape.of(reads(bindings).input()));
        }
        Shaped[] more = Arrays.copyOf(known, known.length + 1);
        more[known.length] = found;
        shapes = more;
        return found.shape;
    }

    @Override
    public String toString() {
        return "Expression[" + source + "]";
    }
}
