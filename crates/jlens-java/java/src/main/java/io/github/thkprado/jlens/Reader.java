package io.github.thkprado.jlens;

import java.lang.foreign.MemorySegment;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.VarHandle;
import java.math.BigDecimal;
import java.math.BigInteger;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.AbstractList;
import java.util.AbstractSequentialList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.RandomAccess;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Reads an evaluation's input, Java objects, one level at a time as the C API asks for it
 * ({@code source.rs} in {@code jlens-capi}): a whole map or list, one field of a map, the length
 * of a list or one of its items. Each map and list met is numbered, so that the C API asks for it
 * by its number and a result can give it back unchanged.
 *
 * <p>A map or list that is a value of the level written is written with its contents, so that
 * the C API reads it without calling back: a small one whole when the expression reads it whole,
 * a map with the fields the expression reads (its {@link Shape}, from {@link
 * Expression#reads(Bindings)}) when it reads some. The C API calls back for any other field, so that a result never depends
 * on the fields written. Only a map or list that holds its values is ({@link Stored}): one that
 * may compute them is asked for a value when the evaluation reaches it, and once, its answer
 * kept for the next time the expression reads it (0.41 #14).
 *
 * <p>A reader serves one evaluation, on the thread that runs it: the C API calls back on that
 * thread, which finds its reader in {@link #CURRENT}, or among the readers it runs inside, by its
 * number. {@link Native#READER} is the function the C API calls, {@link #read}.
 *
 * <p>The levels are copied into the evaluation's scratch buffer, which the C API reads each
 * from before it asks for the next, and replies into last: a buffer its thread keeps, so that
 * reading the input makes none and takes the lock of no table (0.40 #48). A level that does not
 * fit goes in a buffer of the reader's own, which {@link Native#evaluateSource} keeps as the
 * thread's scratch buffer, or frees.
 */
final class Reader {
    /** The reader of the evaluation running on this thread. */
    static final ScopedValue<Reader> CURRENT = ScopedValue.newInstance();

    // The operations of the C API's reader.
    private static final int READ = 0;
    private static final int FIELD = 1;
    private static final int LENGTH = 2;
    private static final int ITEM = 3;

    // The kinds of a level.
    private static final byte VALUES = 0;
    private static final byte FIELDS = 1;
    private static final byte FAILED = 2;
    private static final byte DECLINED = 3;

    // The tags of a map or list written with its contents, or some of them.
    private static final byte ARRAY_WITH = 11;
    private static final byte OBJECT_WITH = 12;
    private static final byte OBJECT_SOME = 13;
    /** The most entries of a map or list written with its contents, or fields with some. */
    private static final int SMALL = 16;

    private static final VarHandle I32 =
            MethodHandles.byteArrayViewVarHandle(int[].class, ByteOrder.LITTLE_ENDIAN);
    private static final VarHandle I64 =
            MethodHandles.byteArrayViewVarHandle(long[].class, ByteOrder.LITTLE_ENDIAN);
    private static final VarHandle F64 =
            MethodHandles.byteArrayViewVarHandle(double[].class, ByteOrder.LITTLE_ENDIAN);

    /**
     * The maps and lists met, by their numbers, the number of the level each is in, and what the
     * expression reads of each ({@code null}: nothing).
     */
    private Object[] nodes = new Object[16];
    private int[] parents = new int[16];
    private Shape[] shapes = new Shape[16];
    private int count;

    /**
     * What the maps and lists that may compute their values answered, but for the maps and
     * lists among their answers, which the core keeps: it reads a string or a number again from
     * its map each time the expression does. {@code null} until there is one.
     */
    private Map<Asked, Object> answers;

    /** Field, item or length {@code what} of map or list {@code node}, by its number. */
    private record Asked(int node, Object what) {}

    /** What is asked of a list for its length, and no field's name nor item's index. */
    private static final Object LENGTH_OF = new Object();

    /** The answer of a map without the field asked for. */
    private static final Object ABSENT = new Object();

    /**
     * The class of the last map or list met that holds its values and is not one of the most
     * common: those that follow most often are of it too.
     */
    private Class<?> stored;

    /** What the expression reads of the input, {@code null} when it does not read it. */
    private final Shape input;

    /** The level being written, then copied into {@link #buffer}. */
    private byte[] out = new byte[256];
    private int at;

    /** The evaluation's scratch buffer, which the levels that fit are copied into. */
    private long scratch;
    private MemorySegment scratchBytes;

    /**
     * A buffer of the reader's own, larger, made when a level did not fit: the levels are
     * copied into it from then on. 0 for none.
     */
    private long own;
    private MemorySegment ownBytes;

    private static final AtomicLong NUMBERS = new AtomicLong();

    /** The reader's number, which the C API gives back as the context of its calls. */
    final long id = NUMBERS.incrementAndGet();

    /**
     * The reader of the evaluation this one's runs inside, on the same thread, if any: a
     * function of that evaluation may be called from this one's, and reads that one's input.
     */
    private final Reader outer;

    /**
     * What the application's map or list threw when the last level was asked for, {@code null}
     * when it did not fail so.
     */
    private Throwable failure;

    /** A reader of an input of which the expression reads {@code input}. */
    Reader(Shape input) {
        this.input = input;
        this.outer = CURRENT.isBound() ? CURRENT.get() : null;
    }

    /** The maps and lists met, by their numbers: what a result's {@code INPUT} values name. */
    Object[] nodes() {
        return nodes;
    }

    /**
     * Writes the input, a level of one value, and returns the buffer that holds it: {@code
     * scratch}, the evaluation's scratch buffer, whose bytes are {@code bytes}, when it fits.
     */
    long input(Object input, long scratch, MemorySegment bytes) {
        this.scratch = scratch;
        this.scratchBytes = bytes;
        try {
            start(VALUES, 1);
            value(input, -1, this.input, true);
        } catch (Throwable e) {
            // As in `read`: of any class, since a map or a number of the application's throws
            // what it likes, a checked exception too (0.41 #14).
            fail(e);
        }
        return publish();
    }

    /**
     * The C API's call back: a level, or a length. It never throws, since an exception cannot
     * cross into Rust: a failure is written as a level the evaluation fails with ({@code U1004}).
     */
    static long read(long context, int op, int node, long index, long key, long keyLength) {
        Reader reader;
        try {
            // The reader numbered `context`: the current one, or one it runs inside, when a
            // function of an outer evaluation is called from a nested one (0.38 #7). Looked up
            // inside a `try`, as an error (a `StackOverflowError`) may come from anywhere.
            reader = CURRENT.isBound() ? CURRENT.get() : null;
            while (reader != null && reader.id != context) reader = reader.outer;
        } catch (Throwable e) {
            return 0;
        }
        if (reader == null) return 0;
        reader.failure = null;
        try {
            return reader.answer(op, node, index, key, keyLength);
        } catch (Throwable e) {
            // A length is a number, not a level: one that cannot be told has the list read
            // whole, which asks for it again and fails with the error.
            if (op == LENGTH) return -1;
            try {
                reader.fail(e);
                return reader.publish();
            } catch (Throwable again) {
                return 0;
            }
        }
    }

    private long answer(int op, int node, long index, long key, long keyLength) {
        switch (op) {
            case READ -> whole(node, shapes[node]);
            case FIELD -> field(node, shapes[node],
                    new String(Native.bytesAt(key, keyLength), StandardCharsets.UTF_8));
            case LENGTH -> {
                return (int) ask(node, LENGTH_OF);
            }
            case ITEM -> item(node, shapes[node], index);
            default -> throw new IllegalStateException("no operation " + op);
        }
        return publish();
    }

    /** Map or list {@code node}, read as {@code shape}, whole. */
    private void whole(int node, Shape shape) {
        if (nodes[node] instanceof Map<?, ?> map) {
            start(FIELDS, map.size());
            fields(map, node, shape, true);
        } else {
            List<?> list = (List<?>) nodes[node];
            start(VALUES, list.size());
            items(list, node, shape, true);
        }
    }

    /** Field {@code name} of map {@code node}, read as {@code shape}: a value, or none. */
    private void field(int node, Shape shape, String name) {
        Object found = ask(node, name);
        if (found == ABSENT) {
            start(VALUES, 0);
        } else {
            start(VALUES, 1);
            value(found, node, Shape.field(shape, name), true);
        }
    }

    /**
     * Item {@code index} of list {@code node}, read as {@code shape}: a value, or none past the
     * end. A list that is not read by its indexes declines, and is read whole, in its order.
     */
    private void item(int node, Shape shape, long index) {
        if (!indexed((List<?>) nodes[node])) {
            at = 4;
            room(1);
            out[at++] = DECLINED;
        } else if (index < (int) ask(node, LENGTH_OF)) {
            start(VALUES, 1);
            value(ask(node, (int) index), node, shape, true);
        } else {
            start(VALUES, 0);
        }
    }

    /**
     * What map or list {@code node} answers for {@code what}: a field's name, an item's index or
     * {@link #LENGTH_OF}. One that may compute its values is asked once.
     */
    private Object ask(int node, Object what) {
        Object of = nodes[node];
        if (holds(of)) return answer(of, what);
        if (answers == null) answers = new HashMap<>();
        Asked asked = new Asked(node, what);
        Object known = answers.get(asked);
        if (known == null && !answers.containsKey(asked)) {
            known = answer(of, what);
            if (!(known instanceof Map<?, ?> || known instanceof List<?>)) answers.put(asked, known);
        }
        return known;
    }

    /** Whether map or list {@code value} holds its values ({@link Stored}). */
    private boolean holds(Object value) {
        Class<?> type = value.getClass();
        if (Stored.common(type) || type == stored) return true;
        if (!Stored.holds(type)) return false;
        stored = type;
        return true;
    }

    private static Object answer(Object of, Object what) {
        if (of instanceof Map<?, ?> map) {
            Object found = map.get(what);
            return found == null && !map.containsKey(what) ? ABSENT : found;
        }
        List<?> list = (List<?>) of;
        return what == LENGTH_OF ? list.size() : list.get((int) what);
    }

    /**
     * Whether an item of {@code list} is read by its index: when the list says so, or when it is
     * one of the application's that extends {@link AbstractList}, which stands on {@code get}.
     * The JDK's own say so when they are, and a list read in its order ({@link
     * AbstractSequentialList}, {@code LinkedList}) would be walked again for each item.
     */
    private static boolean indexed(List<?> list) {
        return list instanceof RandomAccess
                || list instanceof AbstractList<?> && !(list instanceof AbstractSequentialList<?>)
                        && list.getClass().getClassLoader() != null;
    }

    /** Starts a level of {@code kind} holding {@code count} values or fields. */
    private void start(byte kind, int count) {
        at = 4;
        room(5);
        out[at++] = kind;
        I32.set(out, at, count);
        at += 4;
    }

    /**
     * Gives {@code e} its cause, the exception that a map or list threw, when it is the error of
     * a level that could not be read. That level is the last one asked for: the core asks for
     * none after it.
     */
    void explain(JlensException e) {
        if (failure != null && e.code().equals("U1004") && e.hostException() < 0) {
            e.initCause(failure);
        }
    }

    /** Replaces the level being written with the failure {@code e}. */
    private void fail(Throwable e) {
        if (!(e instanceof Unreadable)) failure = e;
        at = 4;
        byte[] message = Native.utf8(e instanceof Unreadable ? e.getMessage() : e.toString());
        room(1 + message.length);
        out[at++] = FAILED;
        System.arraycopy(message, 0, out, at, message.length);
        at += message.length;
    }

    /** The fields of {@code map}, node {@code node} read as {@code shape}, after their count. */
    private void fields(Map<?, ?> map, int node, Shape shape, boolean with) {
        for (Map.Entry<?, ?> field : map.entrySet()) {
            if (!(field.getKey() instanceof String name)) {
                throw new Unreadable("a key of type " + typeName(field.getKey())
                        + " is not a string");
            }
            text(name);
            value(field.getValue(), node, Shape.field(shape, name), with);
        }
    }

    /** The items of {@code list}, node {@code node} read as {@code shape}, after their count. */
    private void items(List<?> list, int node, Shape shape, boolean with) {
        for (Object item : list) value(item, node, shape, with);
    }

    /**
     * A value of level {@code parent}, read as {@code shape}. A map or list the expression reads
     * is written {@code with} its contents, or some of them, when it is a value of the level
     * itself, not of the contents of another, and holds its values. Contents that cannot be
     * written, a value that is not JSON or a cycle among them, leave the map or list to be read
     * alone, so that only what the evaluation reads fails.
     */
    private void value(Object value, int parent, Shape shape, boolean with) {
        if (with && shape != null && (value instanceof Map<?, ?> || value instanceof List<?>)
                && holds(value)) {
            int start = at;
            int nodesBefore = count;
            try {
                contents(value, parent, shape);
                return;
            } catch (Throwable e) {
                at = start;
                count = nodesBefore;
            }
        }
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
                out[at++] = Values.OBJECT;
                I32.set(out, at, node(map, parent, shape));
                at += 4;
            }
            case List<?> list -> {
                out[at++] = Values.ARRAY;
                I32.set(out, at, node(list, parent, shape));
                at += 4;
            }
            default -> throw new Unreadable("an object of type " + typeName(value)
                    + " is not a JSON value");
        }
    }

    /**
     * Writes map or list {@code value}, read as {@code shape}: a map with the fields read when
     * there are few, a map read whole or a list with its contents when it is small, a reference
     * otherwise; throws when the contents cannot be written.
     */
    private void contents(Object value, int parent, Shape shape) {
        room(9);
        if (value instanceof Map<?, ?> map && shape.keys != null && shape.keys.length <= SMALL) {
            out[at] = OBJECT_SOME;
            int node = node(map, parent, shape);
            I32.set(out, at + 1, node);
            I32.set(out, at + 5, shape.keys.length);
            at += 9;
            for (int i = 0; i < shape.keys.length; i++) {
                key(shape.keys[i]);
                Object found = map.get(shape.names[i]);
                if (found == null && !map.containsKey(shape.names[i])) {
                    room(1);
                    out[at++] = Values.UNDEFINED;
                } else {
                    value(found, node, shape.shapes[i], false);
                }
            }
        } else if (value instanceof Map<?, ?> map && shape.keys == null && map.size() <= SMALL) {
            out[at] = OBJECT_WITH;
            int node = node(map, parent, shape);
            I32.set(out, at + 1, node);
            I32.set(out, at + 5, map.size());
            at += 9;
            fields(map, node, shape, false);
        } else if (value instanceof List<?> list && list.size() <= SMALL) {
            out[at] = ARRAY_WITH;
            int node = node(list, parent, shape);
            I32.set(out, at + 1, node);
            I32.set(out, at + 5, list.size());
            at += 9;
            items(list, node, shape, false);
        } else {
            value(value, parent, shape, false);
        }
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
        key(Native.utf8(s));
    }

    /** A text already in UTF-8. */
    private void key(byte[] utf8) {
        room(4L + utf8.length);
        I32.set(out, at, utf8.length);
        at += 4;
        System.arraycopy(utf8, 0, out, at, utf8.length);
        at += utf8.length;
    }

    /**
     * The number of map or list {@code value}, in level {@code parent}, read as {@code shape}: a
     * new one, since a value read again from its level is a new node. A value inside itself
     * fails, as {@code json.dumps} does.
     */
    private int node(Object value, int parent, Shape shape) {
        for (int up = parent; up >= 0; up = parents[up]) {
            if (nodes[up] == value) throw new Unreadable("Circular reference detected");
        }
        if (count == nodes.length) {
            int length = Writer.longer(count, count + 1L);
            nodes = Arrays.copyOf(nodes, length);
            parents = Arrays.copyOf(parents, length);
            shapes = Arrays.copyOf(shapes, length);
        }
        nodes[count] = value;
        parents[count] = parent;
        shapes[count] = shape;
        return count++;
    }

    /**
     * Makes room for {@code more} bytes of the level. A level past the longest array cannot be
     * written: the contents that made it so are left to be read alone ({@link #value}).
     */
    private void room(long more) {
        if (more <= out.length - at) return;
        if (at + more > Writer.LONGEST) {
            throw new Unreadable("the values of a map or list take more than 2 GiB");
        }
        out = Arrays.copyOf(out, Writer.longer(out.length, at + more));
    }

    /**
     * Copies the level into the scratch buffer, or into the reader's own buffer once it has
     * one, made, or made larger, when the level does not fit. A buffer that could not be made
     * leaves the reader none of its own: the failure published next, a short level, goes in the
     * scratch buffer, or asks for the size it needs, not the one that failed (0.40 #31).
     */
    private long publish() {
        I32.set(out, 0, at - 4);
        MemorySegment bytes = own == 0 ? scratchBytes : ownBytes;
        if (bytes.byteSize() < at) {
            long size = Math.max(at, bytes.byteSize() * 2);
            if (own != 0) Native.free(own);
            own = 0;
            ownBytes = null;
            long made = Native.bufferNew(size);
            try {
                ownBytes = Native.bufferBytes(made, size);
            } catch (Throwable e) {
                Native.free(made);
                throw e;
            }
            own = made;
            bytes = ownBytes;
        }
        MemorySegment.copy(out, 0, bytes, ValueLayout.JAVA_BYTE, 0, at);
        return own == 0 ? scratch : own;
    }

    /** The reader's own buffer, 0 when every level fit the scratch buffer. */
    long own() {
        return own;
    }

    /** The bytes of the reader's own buffer, {@code null} for none. */
    MemorySegment ownBytes() {
        return ownBytes;
    }

    private static String typeName(Object value) {
        return value == null ? "null" : value.getClass().getName();
    }

    /**
     * What an expression reads of a value, a {@link Read} made ready for writing levels: whole,
     * or some fields, their keys in UTF-8. {@code null} stands for a value not read.
     */
    static final class Shape {
        /** A value read whole. */
        static final Shape WHOLE = new Shape(null, null, null);

        /** The names of the fields read, their UTF-8 and their shapes; {@code null} when whole. */
        final String[] names;
        final byte[][] keys;
        final Shape[] shapes;
        private final Map<String, Shape> byName = new HashMap<>();

        private Shape(String[] names, byte[][] keys, Shape[] shapes) {
            this.names = names;
            this.keys = keys;
            this.shapes = shapes;
            if (names != null) {
                for (int i = 0; i < names.length; i++) byName.put(names[i], shapes[i]);
            }
        }

        /** The shape of {@code read}, {@code null} for a value not read. */
        static Shape of(Read read) {
            return switch (read) {
                case null -> null;
                case Read.Whole _ -> WHOLE;
                case Read.Fields(Map<String, Read> fields) -> {
                    int n = fields.size();
                    String[] names = fields.keySet().toArray(new String[n]);
                    byte[][] keys = new byte[n][];
                    Shape[] shapes = new Shape[n];
                    for (int i = 0; i < n; i++) {
                        keys[i] = Native.utf8(names[i]);
                        shapes[i] = of(fields.get(names[i]));
                    }
                    yield new Shape(names, keys, shapes);
                }
            };
        }

        /** The shape of field {@code name} of a map read as {@code shape}. */
        static Shape field(Shape shape, String name) {
            if (shape == null || shape == WHOLE) return shape;
            return shape.byName.get(name);
        }
    }

    /** A value that is not one the reader reads, its message the error's. */
    private static final class Unreadable extends RuntimeException {
        @java.io.Serial
        private static final long serialVersionUID = 1L;

        Unreadable(String message) {
            super(message, null, false, false);
        }
    }
}
