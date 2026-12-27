package io.github.thkprado.jlens;

import java.io.Serial;
import java.math.BigDecimal;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.OptionalInt;

/**
 * An error of jlens, with its JSONata code ({@code S0201}, {@code T2001}, {@code D1011}...) and,
 * when the error has them, the position and the range of the expression's source it concerns,
 * the token and the value. Offsets count UTF-16 code units, as Java strings and jsonata-js do.
 *
 * <p>Codes are the stable part: match on {@link #code()}, never on the message. The package's
 * own failures use {@code U} codes: {@code U1001} for a size limit, with the token {@code
 * documents} for the documents' ({@link Document#setMemoryLimit}), {@code U1004} for a map or a
 * list of the input that could not be read, whose {@link #getCause()} is the exception that it
 * threw, if any, {@code U1005} for a {@link JsonataFunction} called after its host function
 * returned, {@code U1006} for the step limit,
 * {@code U2001} for input that is not JSON, {@code U2005} for a read that is not in its form.
 */
public final class JlensException extends RuntimeException {
    @Serial
    private static final long serialVersionUID = 1L;

    private final String code;
    private final Integer position;
    private final Integer start;
    private final Integer end;
    private final String token;
    private final String value;
    /** The number the C API gave this error when a function a host function called failed. */
    private final transient long failure;
    /** The number of the host function's exception the error stands for, or -1. */
    private final transient int hostException;

    private JlensException(String code, String message, Integer position, Integer start,
            Integer end, String token, String value, long failure, int hostException) {
        super(message);
        this.code = code;
        this.position = position;
        this.start = start;
        this.end = end;
        this.token = token;
        this.value = value;
        this.failure = failure;
        this.hostException = hostException;
    }

    /** The {@code U1005} error of a function called after host function {@code name} returned. */
    static JlensException expired(String name) {
        return new JlensException("U1005", "A function passed to $" + name + " was called after $"
                + name + " returned", null, null, null, name, null, 0, -1);
    }

    /**
     * The {@code U1001} error of a value nested more than 1,000 levels deep, which {@link Writer}
     * finds before the C API does, in the C API's words.
     */
    static JlensException nested() {
        return new JlensException("U1001", NESTED, null, null, null, null, null, 0, -1);
    }

    /** The message of {@link #nested}. */
    static final String NESTED = "A value is nested more than 1000 levels deep";

    /** The exception of the C API's error envelope {@code envelope}. */
    static JlensException fromEnvelope(String envelope) {
        Map<String, String> members = Json.members(envelope);
        return new JlensException(
                (String) Json.parse(members.get("code")),
                (String) Json.parse(members.get("message")),
                integer(members.get("position")),
                integer(members.get("start")),
                integer(members.get("end")),
                members.containsKey("token") ? (String) Json.parse(members.get("token")) : null,
                members.get("value"),
                members.containsKey("failure")
                        ? ((BigDecimal) Json.parse(members.get("failure"))).longValueExact()
                        : 0,
                members.containsKey("hostException") ? integer(members.get("hostException")) : -1);
    }

    /**
     * Whether this is the documents' memory limit refusing a document, or a thread's conversion
     * of one before an evaluation ran. An error of an evaluation that ran has a position: a host
     * function named {@code documents} gives its errors that token too.
     */
    boolean ofDocumentsLimit() {
        return code.equals("U1001") && "documents".equals(token) && position == null;
    }

    /** Whether this error says what {@code other} does, its place included, and no more. */
    boolean says(JlensException other) {
        return code.equals(other.code)
                && Objects.equals(getMessage(), other.getMessage())
                && Objects.equals(position, other.position)
                && Objects.equals(start, other.start)
                && Objects.equals(end, other.end)
                && Objects.equals(token, other.token)
                && Objects.equals(value, other.value);
    }

    long failure() {
        return failure;
    }

    int hostException() {
        return hostException;
    }

    private static Integer integer(String json) {
        return json == null ? null : ((BigDecimal) Json.parse(json)).intValueExact();
    }

    /** {@return the JSONata error code, such as {@code S0201}} */
    public String code() {
        return code;
    }

    /** {@return the class, the code and the message} */
    @Override
    public String toString() {
        return getClass().getName() + ": " + code + ": " + getMessage();
    }

    /** {@return where in the expression's source the error was found, in UTF-16 code units} */
    public OptionalInt position() {
        return position == null ? OptionalInt.empty() : OptionalInt.of(position);
    }

    /** {@return the start of the range of the source the error concerns, in UTF-16 code units} */
    public OptionalInt start() {
        return start == null ? OptionalInt.empty() : OptionalInt.of(start);
    }

    /** {@return the end of the range of the source the error concerns, in UTF-16 code units} */
    public OptionalInt end() {
        return end == null ? OptionalInt.empty() : OptionalInt.of(end);
    }

    /** {@return the token the error concerns, such as a function's name or an unexpected symbol} */
    public Optional<String> token() {
        return Optional.ofNullable(token);
    }

    /** {@return the value the error concerns, as JSON text} */
    public Optional<String> valueJson() {
        return Optional.ofNullable(value);
    }
}
