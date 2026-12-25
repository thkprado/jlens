package io.github.thkprado.jlens;

import java.util.Map;
import java.util.Objects;

/**
 * A schema that a load of a {@link Schema} read less closely than it is written. Its shape
 * repeats a part of its own (the positions of a closed tuple as its items, the other fields of
 * a branch of {@code allOf} beside each pattern), and the copies of those parts would pass the
 * load's budget, which is in proportion to the schema up to a limit: they are left out, and the
 * places they stood for are unknown, so that nothing is warned there.
 *
 * @param place where the schema is: the URI of its document, as it was given, and a JSON
 *     Pointer as its fragment ({@code #/properties/grid} in a schema given with no URI)
 */
public record Simplified(String place) {
    /** Checks that the place is not {@code null}. */
    public Simplified {
        Objects.requireNonNull(place, "place");
    }

    /** The schema of a parsed JSON object, as the C API replies with it. */
    static Simplified of(Object value) {
        Map<String, Object> members = Json.object(value, "a simplified schema");
        return new Simplified(Json.member(members, "place", String.class));
    }
}
