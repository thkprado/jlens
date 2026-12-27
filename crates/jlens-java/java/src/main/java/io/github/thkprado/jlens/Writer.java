package io.github.thkprado.jlens;

import java.lang.invoke.MethodHandles;
import java.lang.invoke.VarHandle;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.ByteOrder;
import java.util.Arrays;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;

/**
 * Writes Java objects as values for the C API ({@code values.rs} in {@code jlens-capi}), the
 * encoding {@link Values} decodes: the variables of {@link Bindings}, the results of host
 * functions and the arguments of the {@link JsonataFunction}s they call. The objects written are
 * those {@link Expression#evaluate(Object)} reads; any other, a key that is not a string, or a
 * map or list inside itself throws an {@link IllegalArgumentException}. The walk keeps its own
 * stack, so a deep value writes on a thread with a small stack. It stops at a value nested more
 * than 1,000 levels deep, as the C API would ({@code U1001}): a view that makes its maps as they
 * are asked for, of entities that refer to each other, nests without end and never holds the
 * same map twice (0.41 #14).
 */
final class Writer {
    private static final byte UNDEFINED = Values.UNDEFINED;

    private static final VarHandle I32 =
            MethodHandles.byteArrayViewVarHandle(int[].class, ByteOrder.LITTLE_ENDIAN);
    private static final VarHandle I64 =
            MethodHandles.byteArrayViewVarHandle(long[].class, ByteOrder.LITTLE_ENDIAN);
    private static final VarHandle F64 =
            MethodHandles.byteArrayViewVarHandle(double[].class, ByteOrder.LITTLE_ENDIAN);

    /** What is written, for the messages of its failures. */
    private final String what;
    private byte[] out = new byte[64];
    private int at;
    private final Map<String, Integer> keys = new HashMap<>();

    // The maps and lists being written: their iterators, where their counts go, their counts so
    // far, and for a map the key of the value being written, written after it.
    private Object[] containers = new Object[8];
    private Iterator<?>[] iterators = new Iterator<?>[8];
    private int[] countAt = new int[8];
    private int[] counts = new int[8];
    private String[] pending = new String[8];
    private int depth;
    /**
     * The open maps and lists, past {@link #SCAN} of them: a cycle is then found in constant
     * time per level, where looking through the stack took {@code O(depth²)} (0.40 #10).
     */
    private IdentityHashMap<Object, Boolean> open;

    /**
     * The most maps and lists around a value, as many as the C API reads ({@code MAX_NESTING} in
     * {@code values.rs}).
     */
    private static final int DEEPEST = 1_000;

    /** The levels that are not of the value: the map around the variables of bindings. */
    private final int around;

    /** The longest array every JVM can make, as the JDK's own collections count it. */
    static final int LONGEST = Integer.MAX_VALUE - 8;

    /** The depth to which a cycle is looked for in the stack, with no set. */
    private static final int SCAN = 32;

    private Writer(String what, int around) {
        this.what = what;
        this.around = around;
    }

    /**
     * {@code first}, then {@code value}; {@code null} for a value nested too deep, which the
     * caller tells in its own way.
     */
    static byte[] value(byte first, Object value, String what) {
        Writer writer = new Writer(what, 0);
        writer.out[writer.at++] = first;
        return writer.write(value) ? writer.bytes() : null;
    }

    /** {@code value}, alone. */
    static byte[] value(Object value, String what) {
        return new Writer(what, 0).whole(value);
    }

    /** The variables of bindings, a map in which each is a value of its own (0.39 #47). */
    static byte[] variables(Map<String, Object> variables) {
        return new Writer("the bindings", 1).whole(variables);
    }

    private byte[] whole(Object value) {
        if (!write(value)) throw JlensException.nested();
        return bytes();
    }

    /**
     * The arguments of a call: an array in which {@code null} and a {@link JsonataFunction} are
     * undefined.
     */
    static byte[] arguments(Object[] arguments) {
        Writer writer = new Writer("the arguments of the function", 0);
        writer.room(5);
        writer.out[writer.at++] = Values.ARRAY;
        writer.u32(arguments.length);
        for (int i = 0; i < arguments.length; i++) {
            Object argument = arguments[i];
            if (argument == null || argument instanceof JsonataFunction) {
                writer.room(1);
                writer.out[writer.at++] = UNDEFINED;
            } else if (!writer.write(argument)) {
                throw JlensException.nested();
            }
        }
        return writer.bytes();
    }

    private byte[] bytes() {
        return Arrays.copyOf(out, at);
    }

    /** Writes {@code root}: {@code false} when a value in it is nested too deep. */
    private boolean write(Object root) {
        Object value = root;
        while (true) {
            if (depth - around > DEEPEST) return false;
            if (!open(value)) written();
            // The next value: the next entry of the innermost container not done yet.
            value = null;
            boolean next = false;
            while (depth > 0) {
                int top = depth - 1;
                Iterator<?> iterator = iterators[top];
                if (iterator.hasNext()) {
                    Object entry = iterator.next();
                    counts[top]++;
                    if (containers[top] instanceof Map<?, ?>) {
                        Map.Entry<?, ?> field = (Map.Entry<?, ?>) entry;
                        if (!(field.getKey() instanceof String key)) {
                            throw fail("a key of type " + typeName(field.getKey())
                                    + " is not a string");
                        }
                        pending[top] = key;
                        value = field.getValue();
                    } else {
                        value = entry;
                    }
                    next = true;
                    break;
                }
                I32.set(out, countAt[top], counts[top]);
                if (open != null) open.remove(containers[top]);
                containers[top] = null;
                iterators[top] = null;
                depth--;
                written();
            }
            if (!next) return true;
        }
    }

    /** After a value: its key, when it is a field. */
    private void written() {
        if (depth == 0 || !(containers[depth - 1] instanceof Map<?, ?>)) return;
        String key = pending[depth - 1];
        Integer index = keys.get(key);
        room(4);
        if (index != null) {
            u32(index);
        } else {
            u32(keys.size());
            keys.put(key, keys.size());
            text(key);
        }
    }

    /** Writes a scalar, or opens a map or list: {@code true} when one was opened. */
    private boolean open(Object value) {
        room(9);
        switch (value) {
            case null -> out[at++] = Values.NULL;
            case String s -> {
                out[at++] = Values.STRING;
                text(s);
            }
            case Boolean b -> out[at++] = b ? Values.TRUE : Values.FALSE;
            case Integer n -> integer(n);
            case Long n -> integer(n);
            case Short n -> integer(n);
            case Byte n -> integer(n);
            case Double n -> number(n);
            case Float n -> number(n);
            case BigInteger n -> number(n.doubleValue());
            case BigDecimal n -> number(n.doubleValue());
            case Map<?, ?> map -> {
                push(map, map.entrySet().iterator(), Values.OBJECT);
                return true;
            }
            case List<?> list -> {
                push(list, list.iterator(), Values.ARRAY);
                return true;
            }
            default -> throw fail("an object of type " + typeName(value) + " is not a JSON value");
        }
        return false;
    }

    private void push(Object container, Iterator<?> iterator, byte tag) {
        if (open == null) {
            for (int up = 0; up < depth; up++) {
                if (containers[up] == container) throw fail("Circular reference detected");
            }
            if (depth == SCAN) {
                open = new IdentityHashMap<>();
                for (int up = 0; up < depth; up++) open.put(containers[up], Boolean.TRUE);
                open.put(container, Boolean.TRUE);
            }
        } else if (open.put(container, Boolean.TRUE) != null) {
            throw fail("Circular reference detected");
        }
        if (depth == containers.length) {
            int size = depth * 2;
            containers = Arrays.copyOf(containers, size);
            iterators = Arrays.copyOf(iterators, size);
            countAt = Arrays.copyOf(countAt, size);
            counts = Arrays.copyOf(counts, size);
            pending = Arrays.copyOf(pending, size);
        }
        out[at++] = tag;
        containers[depth] = container;
        iterators[depth] = iterator;
        countAt[depth] = at;
        counts[depth] = 0;
        depth++;
        at += 4;
    }

    private void integer(long n) {
        out[at++] = Values.INTEGER;
        I64.set(out, at, n);
        at += 8;
    }

    /** A number; one that is not finite becomes {@code null} in the C API, as JSON has none. */
    private void number(double n) {
        out[at++] = Values.FLOAT;
        F64.set(out, at, n);
        at += 8;
    }

    private void text(String s) {
        byte[] utf8 = Native.utf8(s);
        room(4L + utf8.length);
        u32(utf8.length);
        System.arraycopy(utf8, 0, out, at, utf8.length);
        at += utf8.length;
    }

    private void u32(int n) {
        I32.set(out, at, n);
        at += 4;
    }

    private void room(long more) {
        if (more > out.length - at) out = Arrays.copyOf(out, longer(out.length, at + more));
    }

    /**
     * The length of the array that takes the place of one of {@code length} items and holds
     * {@code needed}: at least twice as long, up to {@link #LONGEST}. In {@code int}, the sums
     * passed 2 GiB as negative numbers, and the array did not grow (0.40 #63).
     *
     * @throws OutOfMemoryError when no array holds as many
     */
    static int longer(int length, long needed) {
        if (needed > LONGEST) {
            throw new OutOfMemoryError("jlens: an array of " + needed + " items, past the longest");
        }
        return (int) Math.max(needed, Math.min(length * 2L, LONGEST));
    }

    private IllegalArgumentException fail(String message) {
        return new IllegalArgumentException(what + ": " + message);
    }

    private static String typeName(Object value) {
        return value == null ? "null" : value.getClass().getName();
    }
}
