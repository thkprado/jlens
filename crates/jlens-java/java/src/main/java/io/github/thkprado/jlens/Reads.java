package io.github.thkprado.jlens;

import java.util.Collection;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.StringJoiner;
import java.util.TreeMap;
import java.util.TreeSet;

/**
 * What an expression reads of its input and of its bindings, given by {@link
 * Expression#reads()} (ADR 0016): an input cut down to {@link #input()} gives the same result.
 *
 * @param input what the expression reads of its input, {@code null} when it does not read it
 * @param bindings what it reads of each binding, by name (without the {@code $}), those that it
 *     may bind itself among them
 * @param locals the names of {@code bindings} that the expression binds itself wherever it reads
 *     them, though maybe not every time: a label ({@code @$o}) of a path that may end before
 *     it, a variable assigned in a branch. Where it is not bound, such a name is the
 *     application's variable: nothing, for an application that has none. The other names are of
 *     the application alone
 * @param everyBinding whether it may read any binding whole, as {@code $eval} can
 */
public record Reads(
        Read input, Map<String, Read> bindings, Set<String> locals, boolean everyBinding) {
    /**
     * Copies {@code bindings} and {@code locals}, sorted by name, without the locals that are not
     * among the bindings.
     *
     * @throws NullPointerException when {@code bindings} or {@code locals}, a name or a read in
     *     one is {@code null}
     */
    public Reads {
        bindings = Json.sorted(bindings, "bindings");
        locals.forEach(name -> Objects.requireNonNull(name, "a name of locals"));
        TreeSet<String> names = new TreeSet<>(locals);
        names.retainAll(bindings.keySet());
        locals = Collections.unmodifiableSortedSet(names);
    }

    /**
     * The reads of an expression that binds none of the names of {@code bindings} itself.
     *
     * @param input what it reads of its input, {@code null} when it does not read it
     * @param bindings what it reads of each binding, by name
     * @param everyBinding whether it may read any binding whole
     * @throws NullPointerException when {@code bindings}, a name or a read in it is {@code null}
     */
    public Reads(Read input, Map<String, Read> bindings, boolean everyBinding) {
        this(input, bindings, Set.of(), everyBinding);
    }

    /**
     * What any of several expressions reads: the read to keep for a {@link Document} that all
     * of them evaluate. A name is one of its {@link #locals()} where it is to each that reads it.
     *
     * @param reads the reads of each expression
     * @return their union
     */
    public static Reads union(Collection<Reads> reads) {
        StringJoiner json = new StringJoiner(",", "[", "]");
        reads.forEach(read -> json.add(read.toJson()));
        long buffer = Native.buffer(json.toString());
        try {
            return fromJson(Native.json(Native.unionReads(buffer)));
        } finally {
            Native.free(buffer);
        }
    }

    /**
     * The reads of their JSON form.
     *
     * @param json {@code {"input": Read, "bindings": {name: Read}, "locals": [name],
     *     "everyBinding": true}}
     * @return the reads
     * @throws IllegalArgumentException when {@code json} is not in that form: text that is not
     *     JSON, or is followed by more, a member of another name, or of another type
     */
    public static Reads fromJson(String json) {
        Map<String, Object> members = Json.object(Json.given(json), "reads");
        Json.only(members, "reads", "input", "bindings", "locals", "everyBinding");
        Read input = members.containsKey("input") ? read(members.get("input")) : null;
        Map<String, Read> bindings = new TreeMap<>();
        if (members.containsKey("bindings")) {
            if (!(read(members.get("bindings")) instanceof Read.Fields(var fields))) {
                throw new IllegalArgumentException("bindings must be an object");
            }
            bindings.putAll(fields);
        }
        Set<String> locals = new TreeSet<>();
        List<?> names = Json.member(members, "locals", List.class);
        for (Object name : names == null ? List.of() : names) {
            if (!(name instanceof String local)) {
                throw new IllegalArgumentException("locals must hold names, not " + name);
            }
            locals.add(local);
        }
        return new Reads(input, bindings, locals, Json.flag(members, "everyBinding"));
    }

    /** The read of a parsed JSON value. */
    private static Read read(Object value) {
        return Read.fromJson(Json.write(value));
    }

    /**
     * The JSON form.
     *
     * @return {@code {"input": Read, "bindings": {name: Read}, "locals": [name], "everyBinding":
     *     true}}, without {@code input} when the expression does not read it, without {@code
     *     locals} when it is empty and without {@code everyBinding} when it is false
     */
    public String toJson() {
        StringJoiner json = new StringJoiner(",", "{", "}");
        if (input != null) json.add("\"input\":" + input.toJson());
        json.add("\"bindings\":" + new Read.Fields(bindings).toJson());
        if (!locals.isEmpty()) json.add("\"locals\":" + Json.write(List.copyOf(locals)));
        if (everyBinding) json.add("\"everyBinding\":true");
        return json.toString();
    }
}
