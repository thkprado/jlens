package io.github.thkprado.jlens;

import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * What a schema says of one value an expression reads: an entry of {@link Uses}, by its path.
 *
 * <p>A value of an enumeration is a JSON value: a {@code String}, a {@link
 * java.math.BigDecimal}, a {@code Boolean}, {@code null}, or a {@code List} or a {@code Map} of
 * such values.
 *
 * @param unknown the schema says nothing of this path: there is no schema for the value, or the
 *     field is not one of those it declares; nothing else is set then, but {@code whole}, and
 *     {@code required} for a field that the object may have all the same
 * @param whole the expression reads the value whole ({@code *}, {@code **}, {@code $eval}, an
 *     operand, the result), not only some of its fields: every path the schema has under this
 *     one is in the answer too
 * @param types the types the schema gives the value, as JSON Schema names them ({@code
 *     string}, {@code number}, {@code integer}, {@code boolean}, {@code null}, {@code object},
 *     {@code array}); empty when it gives none
 * @param enumeration the values the schema lists for it, {@code null} when it lists none
 * @param closed the enumeration is closed: declared, not inferred from samples, and with no
 *     open domain, so that a value outside it is warned about ({@code W0206})
 * @param domain the open domain of the value ({@code x-jlens-domain}), or {@code null}
 * @param format the string format of the value, or {@code null}
 * @param required whether the object that holds the field requires it: {@code false} for one
 *     that the schema does not name and the object may have. {@code null} for a field that the
 *     object does not have ({@code W0201}), and for a path that is not a field: the value
 *     itself, the items of an array. A field is always there only when the fields on its way,
 *     which have their own paths, are required too, and the arrays among them always have an
 *     item
 * @param minItems the fewest items the array has; {@code null} when it may be empty, or is not one
 * @param omitted what is left out of this entry, as an answer that says at each path what a
 *     definition says once may be much larger than the schema: the components, by their names in
 *     JSON ({@code enum}, {@code domain}, {@code format}), each with a digest of what it says. Two
 *     entries with the same digest say the same. At {@code $}, {@code paths} tells that not every
 *     path is in the answer, with a digest of the whole schema. Empty when nothing is left out
 */
public record Use(
        boolean unknown,
        boolean whole,
        List<String> types,
        List<Object> enumeration,
        boolean closed,
        String domain,
        String format,
        Boolean required,
        Long minItems,
        Map<String, String> omitted) {
    /** Copies {@code types}, {@code enumeration} and {@code omitted}. */
    public Use {
        omitted = Json.sorted(omitted, "omitted");
        types = List.copyOf(types);
        // An enumeration may list `null`, which `List.copyOf` refuses.
        if (enumeration != null) {
            enumeration = Collections.unmodifiableList(new ArrayList<>(enumeration));
        }
    }

    /** The use of a parsed JSON object. */
    static Use of(Object value) {
        Map<String, Object> members = Json.object(value, "what the schema says of a path");
        Json.only(members, "what the schema says of a path", "unknown", "whole", "types", "enum",
                "closed", "domain", "format", "required", "minItems", "omitted");
        List<String> types = new ArrayList<>();
        List<?> listed = Json.member(members, "types", List.class);
        if (listed != null) {
            for (Object type : listed) {
                if (!(type instanceof String name)) {
                    throw new IllegalArgumentException("a type must be a string, not " + type);
                }
                types.add(name);
            }
        }
        List<?> enumeration = Json.member(members, "enum", List.class);
        return new Use(
                Json.flag(members, "unknown"),
                Json.flag(members, "whole"),
                types,
                enumeration == null ? null : new ArrayList<>(enumeration),
                Json.flag(members, "closed"),
                Json.member(members, "domain", String.class),
                Json.member(members, "format", String.class),
                Json.member(members, "required", Boolean.class),
                items(Json.member(members, "minItems", BigDecimal.class)),
                omitted(members));
    }

    /** What an entry with these {@code members} leaves out, by name. */
    static Map<String, String> omitted(Map<String, Object> members) {
        Map<String, String> omitted = new LinkedHashMap<>();
        if (members.containsKey("omitted")) {
            Json.object(members.get("omitted"), "omitted").forEach((name, digest) -> {
                if (!(digest instanceof String text)) {
                    throw new IllegalArgumentException("a digest must be a string, not " + digest);
                }
                omitted.put(name, text);
            });
        }
        return omitted;
    }

    /** A number of items as {@code minItems} has it, {@code null} when it is absent. */
    static Long items(BigDecimal least) {
        if (least == null) return null;
        try {
            return least.longValueExact();
        } catch (ArithmeticException e) {
            throw new IllegalArgumentException("minItems must be a whole number, not " + least);
        }
    }

    /** The JSON form as a value: the members that are set, in the order every package writes. */
    Map<String, Object> tree() {
        Map<String, Object> members = new LinkedHashMap<>();
        if (unknown) members.put("unknown", true);
        if (whole) members.put("whole", true);
        if (!types.isEmpty()) members.put("types", types);
        if (enumeration != null) members.put("enum", enumeration);
        if (closed) members.put("closed", true);
        if (domain != null) members.put("domain", domain);
        if (format != null) members.put("format", format);
        if (required != null) members.put("required", required);
        if (minItems != null) members.put("minItems", minItems);
        if (!omitted.isEmpty()) members.put("omitted", omitted);
        return members;
    }

    /** The uses of a parsed JSON object from paths to uses, sorted by path. */
    static Map<String, Use> paths(Object value) {
        Map<String, Use> paths = new java.util.TreeMap<>();
        Json.object(value, "the paths").forEach((path, use) -> paths.put(path, of(use)));
        return paths;
    }

    /** The JSON form of a map from paths to uses, as a value. */
    static Map<String, Object> tree(Map<String, Use> paths) {
        Map<String, Object> members = new LinkedHashMap<>();
        paths.forEach((path, use) -> members.put(path, use.tree()));
        return members;
    }
}
