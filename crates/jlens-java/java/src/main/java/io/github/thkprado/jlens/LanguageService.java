package io.github.thkprado.jlens;

import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.StringJoiner;
import java.util.TreeMap;

/**
 * Checks the text of expressions without evaluating them (ADR 0023): their syntax, the fields
 * they name against a {@link Schema}, and the functions and variables they use against what the
 * application declares. It also tells what an expression uses of its schemas ({@link
 * #uses(Expression)}), to compare when a schema changes.
 *
 * {@snippet :
 * try (Schema order = Schema.fromJson(orderSchema);
 *      Schema customer = Schema.fromJson(customerSchema);
 *      LanguageService service = LanguageService.builder()
 *              .schema(order)
 *              .variable("customer", customer)
 *              .function("discount", "<n:n>")
 *              .build()) {
 *     for (Diagnostic diagnostic : service.diagnostics("$discount(totl) > $customer.limit")) {
 *         // W0201, a warning: the schema has no field "totl"
 *     }
 * }
 * }
 *
 * <p>The builder also declares the types the result of the expressions must have, as the
 * conditions of a rules engine must give a boolean ({@link Builder#resultType(String...)}), and
 * the path whose items they are evaluated against ({@link Builder#contextPath(String)}), as
 * {@code jlens.json} declares them for an editor.
 *
 * <p>A service never changes once built, and can be shared between threads, virtual threads
 * included: calls on several threads proceed in parallel. It keeps what it needs of its schemas,
 * which can be closed as soon as it is built. A new version of a schema is a new service.
 *
 * <p>A service holds native memory: close it when done. One never closed is freed once it becomes
 * unreachable, by a {@link Cleaner}. Using a closed service throws an {@link
 * IllegalStateException}.
 */
public final class LanguageService implements AutoCloseable {
    private final long handle;
    private final Cleaner.Cleanable cleanable;
    private volatile boolean closed;

    private LanguageService(long handle) {
        this.handle = handle;
        this.cleanable = Native.cleanable(this, Native.SERVICE, handle);
    }

    /**
     * A service for expressions over the documents a schema describes, with no variable and no
     * host function declared.
     *
     * @param schema the schema of the input, {@code null} for none
     * @return the service
     * @throws IllegalStateException when the schema was closed
     */
    public static LanguageService of(Schema schema) {
        return builder().schema(schema).build();
    }

    /** {@return a builder of a service, with no schema and nothing declared} */
    public static Builder builder() {
        return new Builder();
    }

    /**
     * The problems of an expression's text: its syntax errors, and warnings for a field the
     * schema does not have ({@code W0201}), a function that is not known ({@code W0202}) or is
     * given the wrong number or types of arguments ({@code W0203}, {@code W0205}), a variable
     * that is not declared ({@code W0204}), a value compared with an enumeration that does not
     * list it ({@code W0206}), operands the operator cannot take ({@code W0207} to {@code
     * W0211}, {@code W0215}), a filter that is never evaluated ({@code W0216}) and, with a
     * result type declared, a result that never has it ({@code W0212}), may have another
     * ({@code W0213}) or may be undefined ({@code W0214}). So is a byte order mark at the text's
     * start ({@code W0104}), as one read from a file may have, which an evaluation reads as part of
     * the first name. A text with a syntax error is not a failure: its errors are diagnostics.
     *
     * @param text the expression's text
     * @return the diagnostics, which cannot be changed; empty when nothing was found
     * @throws IllegalStateException when the service was closed
     */
    public List<Diagnostic> diagnostics(String text) {
        long service = live();
        long buffer = Native.buffer(text);
        String json;
        try {
            json = Native.json(Native.serviceDiagnostics(service, buffer));
        } finally {
            Native.free(buffer);
            Reference.reachabilityFence(this);
        }
        return decode(json);
    }

    /**
     * What the typing knows of the result of an expression's text: the types it may have, and
     * whether it may be undefined or several values, with the operand that makes it so; with
     * {@link ResultType#check()} when the service expects a result type. A text with a syntax
     * error has unknown types: its errors are {@linkplain #diagnostics(String) diagnostics}.
     *
     * {@snippet :
     * try (LanguageService service = LanguageService.builder()
     *         .schema(order)
     *         .resultType("boolean")
     *         .build()) {
     *     ResultType result = service.resultType("$contains(customer.name, 'VIP')");
     *     // check MAYBE: undefined, at "customer", for an order without one
     * }
     * }
     *
     * @param text the expression's text
     * @return what the typing knows of its result
     * @throws IllegalStateException when the service was closed
     */
    public ResultType resultType(String text) {
        long service = live();
        long buffer = Native.buffer(text);
        String json;
        try {
            json = Native.json(Native.serviceResultType(service, buffer));
        } finally {
            Native.free(buffer);
            Reference.reachabilityFence(this);
        }
        return ResultType.of(json);
    }

    /**
     * What an expression uses of the schemas of this service: for each field it reads of its
     * input and of the variables declared, what the schema says there ({@link Use}). An
     * application keeps the answer beside the expression, as {@link Uses#toJson()} writes it,
     * and when a new version of the schema arrives compares it with the answer of the new
     * service ({@link Uses#changes(Uses)}).
     *
     * <p>The answer follows the fields the expression reads ({@link Expression#reads()}), an
     * upper bound: the fields it names, those of a predicate included, and the whole value
     * where the analysis cannot follow it ({@code *}, {@code **}, {@code $eval}, the call of a
     * function that is not declared), with every path the schema has under it. The call of a
     * host function declared to the service reads its arguments alone, as a {@link
     * HostFunction} receives nothing else: {@code $describe(items[0])} uses {@code items}.
     *
     * @param expression the expression
     * @return what it uses
     * @throws IllegalStateException when the service or the expression was closed
     */
    public Uses uses(Expression expression) {
        long service = live();
        try {
            return Uses.fromJson(Native.json(Native.serviceUses(service, expression.live())));
        } finally {
            Reference.reachabilityFence(expression);
            Reference.reachabilityFence(this);
        }
    }

    /**
     * The fields of the schema of this service's input, and the other values it describes,
     * each with what completion and hover tell of it, in the order of their paths: what an
     * application needs to build its own list of attributes, or to match the fields of two
     * versions of a schema, without walking it. A hidden field ({@code x-jlens-hidden}) and
     * what is under it are left out; a recursive schema is listed down to where it repeats.
     * The paths are those of {@link #uses(Expression)}.
     *
     * {@snippet :
     * for (ListedField field : service.fields()) {
     *     Object key = field.extensions().get("x-attribute-id");   // the application's own
     *     System.out.println(field.path() + ": " + field.typeSummary());
     * }
     * }
     *
     * @return the fields; empty for a service with no schema
     * @throws IllegalStateException when the service was closed
     */
    public List<ListedField> fields() {
        long service = live();
        try {
            return ListedField.list(Native.json(Native.serviceFields(service)));
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /**
     * Renames fields of the input in an expression: given a table of paths, each old path to its
     * new one, written as {@link Uses} writes them ({@code lines[].sku}), it replaces each step
     * that reads a renamed field, found as {@link #uses(Expression)} finds the fields an
     * expression reads, and keeps the rest of the text as it is written. A relative path in a
     * predicate and a parent kept in a variable are renamed; the same name under another parent
     * is left alone. An entry renames the last name of its path; a field under a renamed parent
     * follows it, and an entry for it gives it under the new parent. A table built from the two
     * versions' {@link #fields()}, matched by a key of the application's in {@link
     * ListedField#extensions()}, fits.
     *
     * <p>{@link #fields()} does not list every place of a field: one under a definition that refers
     * to itself is listed once, and one in an object that the schema describes without naming it
     * is not. A step that reads the field at a place without an entry keeps the old name, and
     * {@link Renamed#unsure()} does not tell it: what the new text uses of the new version does, as
     * {@link Use#unknown()}.
     *
     * <p>Where it cannot be sure, the text is left as it is and the place listed ({@link
     * Renamed#unsure()}): a value holding a renamed field used whole ({@code $keys}, {@code *},
     * a function of the application), a renamed field named by a string given to {@code
     * $lookup}, a step that reads a renamed field and another. Variables' fields are not renamed.
     *
     * {@snippet :
     * Renamed renamed = service.rename(expression, Map.of(
     *         "lines", "items", "lines[].qty", "items[].quantity"));
     * String text = renamed.text();
     * }
     *
     * @param expression the expression
     * @param renames each old path to its new one
     * @return the rewritten expression, with its edits and the places it cannot be sure of
     * @throws JlensException with {@code U2005} when the table is not one of renames: a path it
     *     cannot read, a field moved to another parent, renamed twice, two renamed to the same
     *     path, a name holding a backquote
     * @throws IllegalStateException when the service or the expression was closed
     */
    public Renamed rename(Expression expression, Map<String, String> renames) {
        long service = live();
        long table = Native.buffer(Json.write(new TreeMap<>(renames)));
        try {
            long reply = Native.serviceRename(service, expression.live(), table);
            return Renamed.fromJson(Native.json(reply));
        } finally {
            Native.free(table);
            Reference.reachabilityFence(expression);
            Reference.reachabilityFence(this);
        }
    }

    /** The diagnostics of the JSON array the C API replies with. */
    private static List<Diagnostic> decode(String json) {
        if (!(Json.parse(json) instanceof List<?> items)) throw malformed(json);
        List<Diagnostic> diagnostics = new ArrayList<>(items.size());
        for (Object item : items) {
            if (!(item instanceof Map<?, ?> fields
                    && fields.get("code") instanceof String code
                    && fields.get("message") instanceof String message
                    && fields.get("span") instanceof Map<?, ?> span
                    && span.get("start") instanceof BigDecimal start
                    && span.get("end") instanceof BigDecimal end)) {
                throw malformed(json);
            }
            Diagnostic.Severity severity = switch (fields.get("severity")) {
                case String name when name.equals("error") -> Diagnostic.Severity.ERROR;
                case String name when name.equals("warning") -> Diagnostic.Severity.WARNING;
                default -> throw malformed(json);
            };
            diagnostics.add(new Diagnostic(severity, code, message,
                    new Span(start.intValueExact(), end.intValueExact())));
        }
        return List.copyOf(diagnostics);
    }

    private static IllegalStateException malformed(String json) {
        return new IllegalStateException("jlens: unexpected diagnostics from the C API: " + json);
    }

    /** Frees the native service. Closing it again does nothing. */
    @Override
    public void close() {
        closed = true;
        cleanable.clean();
    }

    private long live() {
        if (closed) throw new IllegalStateException("jlens: the service was closed");
        return handle;
    }

    /**
     * Builds a {@link LanguageService}. A name is given with or without its leading {@code $};
     * declaring one again replaces what it declared.
     */
    public static final class Builder {
        private Schema schema;
        /** The schema of each variable's value, {@code null} for none, by name. */
        private final Map<String, Schema> variables = new LinkedHashMap<>();
        /** The signature of each host function, {@code null} for none, by name. */
        private final Map<String, String> functions = new LinkedHashMap<>();
        /** The types the result is expected to have, {@code null} for none. */
        private List<String> resultType;
        /** The path whose items the expressions are evaluated against, {@code null} for none. */
        private String contextPath;

        /** The names of the JSON types, as JSON Schema writes them. */
        private static final Set<String> TYPES =
                Set.of("null", "boolean", "integer", "number", "string", "array", "object");

        private Builder() {}

        /**
         * Sets the schema of the documents the expressions are evaluated against. Without one,
         * no field is unknown.
         *
         * @param schema the schema, {@code null} for none
         * @return this builder
         */
        public Builder schema(Schema schema) {
            this.schema = schema;
            return this;
        }

        /**
         * Declares a variable the expressions are evaluated with, whose value has no schema:
         * nothing is warned under it. Once a variable is declared, a variable that is neither
         * declared nor assigned by the expression is warned about ({@code W0204}).
         *
         * @param name the name
         * @return this builder
         */
        public Builder variable(String name) {
            return variable(name, null);
        }

        /**
         * Declares a variable the expressions are evaluated with, and the schema of its value,
         * which its fields are checked against.
         *
         * @param name the name
         * @param schema the schema of its value, {@code null} for none
         * @return this builder
         */
        public Builder variable(String name, Schema schema) {
            String key = key(name);
            variables.remove(key);
            variables.put(key, schema);
            return this;
        }

        /**
         * Declares a host function with no signature: a call to it is known, and its arguments
         * are not checked.
         *
         * @param name the name
         * @return this builder
         */
        public Builder function(String name) {
            String key = key(name);
            functions.remove(key);
            functions.put(key, null);
            return this;
        }

        /**
         * Declares a host function with its signature, such as {@code <n-n?:n>}, the one {@link
         * Bindings.Builder#function(String, String, HostFunction)} binds it with: the number
         * and the types of a call's arguments are checked against it.
         *
         * @param name the name
         * @param signature the signature
         * @return this builder
         */
        public Builder function(String name, String signature) {
            String key = key(name);
            functions.remove(key);
            functions.put(key, Objects.requireNonNull(signature, "signature"));
            return this;
        }

        /**
         * Declares the types the result of the expressions is expected to have, as JSON Schema
         * names them ({@code "boolean"}): {@link LanguageService#diagnostics(String)} then warns
         * about a result that never has one of them ({@code W0212}), may have another ({@code
         * W0213}) or may be undefined ({@code W0214}). {@code "number"} accepts an integer too.
         *
         * @param types the types, at least one
         * @return this builder
         * @throws IllegalArgumentException when there is none, or one is not a JSON type's name
         */
        public Builder resultType(String... types) {
            if (types.length == 0) {
                throw new IllegalArgumentException("jlens: a result type needs at least one type");
            }
            for (String type : types) {
                if (!TYPES.contains(Objects.requireNonNull(type, "type"))) {
                    throw new IllegalArgumentException("jlens: not a JSON type: " + type);
                }
            }
            this.resultType = List.of(types);
            return this;
        }

        /**
         * Declares the path whose items the expressions are evaluated against, as the body of a
         * step over it: {@code items[]}, or {@code orders[].items[]}, as {@link Use} paths are
         * written. The item is then their context, and {@code %} its parent. A path the schema
         * does not have gives an unknown context, where no field is warned about; {@link #build()}
         * refuses one that is not written as a path.
         *
         * @param path the path, {@code null} for the document
         * @return this builder
         */
        public Builder contextPath(String path) {
            this.contextPath = path;
            return this;
        }

        private static String key(String name) {
            return name.startsWith("$") ? name.substring(1) : name;
        }

        /**
         * Builds the service, which shares its schemas and keeps them: one may be closed at once.
         *
         * @return the service
         * @throws JlensException {@code U2005} when the context path is not written as a path
         * @throws IllegalStateException when a schema was closed
         */
        public LanguageService build() {
            long input = schema == null ? 0 : schema.live();
            StringJoiner members = new StringJoiner(",", "{", "}");
            if (!variables.isEmpty()) {
                StringJoiner json = new StringJoiner(",", "\"variables\":{", "}");
                // A handle is an unsigned number, which a `long` may hold as a negative one.
                // Each name with its `$`, which the C API takes off, one at most: `$$x` is `$x`.
                variables.forEach((name, value) -> json.add(Json.quote("$" + name) + ":"
                        + (value == null ? "null" : Long.toUnsignedString(value.live()))));
                members.add(json.toString());
            }
            if (!functions.isEmpty()) {
                StringJoiner json = new StringJoiner(",", "\"functions\":[", "]");
                functions.forEach((name, signature) -> json.add("{\"name\":" + Json.quote("$" + name)
                        + (signature == null ? "" : ",\"signature\":" + Json.quote(signature))
                        + "}"));
                members.add(json.toString());
            }
            if (resultType != null) {
                StringJoiner json = new StringJoiner(",", "\"resultType\":[", "]");
                resultType.forEach(type -> json.add(Json.quote(type)));
                members.add(json.toString());
            }
            if (contextPath != null) {
                members.add("\"contextPath\":" + Json.quote(contextPath));
            }
            long declarations = members.length() == 2 ? 0 : Native.buffer(members.toString());
            try {
                return new LanguageService(Native.handle(Native.serviceNew(input, declarations)));
            } finally {
                if (declarations != 0) Native.free(declarations);
                Reference.reachabilityFence(schema);
                Reference.reachabilityFence(variables);
            }
        }
    }
}
