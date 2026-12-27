package io.github.thkprado.jlens;

import java.util.ArrayDeque;
import java.util.Deque;
import java.util.Iterator;
import java.util.List;
import java.util.concurrent.CompletionStage;
import java.util.concurrent.Future;

/**
 * Runs host functions for the C API ({@code host.rs} in {@code jlens-capi}), and keeps what they
 * threw for one evaluation: the evaluation throws it again once it fails with it.
 *
 * <p>The C API calls {@link #call} back on the evaluating thread, which finds the evaluation's
 * host in {@link #CURRENT}: every evaluation with host functions has one, which keeps those of
 * its {@link Bindings}, though they are closed during it (0.37 #4). A host function may evaluate
 * again, with a host of its own; a {@link JsonataFunction} of the outer evaluation called there
 * runs with the outer one's host (0.38 #25).
 *
 * <p>An exception gets a number, which the error it becomes carries back ({@code
 * hostException}), that of the evaluation or of the function's call it comes to first. The error
 * of a function a host function called gets a number from the C API ({@code failure}); when the
 * host function lets it through, it replies with that number, so the error keeps its code and
 * position. Each number is an evaluation's own, as the C API takes a failure only in the
 * evaluation it belongs to (0.39 #26). With one table for an evaluation and those nested in it,
 * an exception that a nested one threw again lost the number it had in the outer one, which then
 * failed at the host function's call (0.40 #58).
 *
 * <p>An evaluation has one error on its way at a time, so its host keeps the last exception
 * alone, and the last errors of its functions' calls, as many as the C API. All were kept, though
 * the host functions caught them: 400,000 took 400 MB of the heap (0.41 #15).
 *
 * <p>The bytes of a call cross in its {@link Area}, which is the C API's and this thread's: the
 * arguments are read there and the reply written there, and so are the arguments and the reply
 * of a function the host function calls, with no buffer made and no native call but for what
 * does not fit (0.40 #47).
 */
final class Host {
    /** The host of the evaluation running on this thread with host functions. */
    static final ScopedValue<Host> CURRENT = ScopedValue.newInstance();

    private static final byte REPLY_UNDEFINED = 0;
    private static final byte REPLY_ERROR = 2;
    private static final byte REPLY_VALUES = 4;

    /** The functions of the evaluation's bindings. */
    private final Bindings.Function[] functions;

    /** The reader of the evaluation's input, {@code null} when it is not Java objects. */
    private final Reader reader;

    /** How many errors of its functions' calls an evaluation keeps ({@code FAILURES}). */
    private static final int FAILURES = 8;

    /**
     * What a {@link JsonataFunction#call} threw and the C API's number of its error: an error of
     * the evaluation's {@code own}, or an exception of a host function's.
     */
    private record Failure(Throwable thrown, long number, boolean own) {}

    /** The last failures, {@code null} before the first. */
    private Deque<Failure> failures;

    /** The last exception that a host function threw, {@code null} before the first. */
    private Throwable thrown;

    /** Its number. */
    private int number;

    /** Whether it is an error of the evaluation's own, let through. */
    private boolean own;

    /** The host of an evaluation with {@code bindings}, whose input {@code reader} reads. */
    Host(Bindings bindings, Reader reader) {
        this.functions = bindings.hosted;
        this.reader = reader;
    }

    /**
     * The area of a host function's call: bytes of the C API that this thread reads and writes
     * while the call runs. It is as long as the C API made it, or as it was made since, here
     * or by the C API for a reply: whichever side makes it larger, this one asks where it is
     * then.
     */
    private static final class Area {
        private final long frame;
        private long address;
        private long length;

        private Area(long frame, long address, long length) {
            this.frame = frame;
            this.address = address;
            this.length = length;
        }

        /** Its first {@code size} bytes, which the C API wrote, making it larger if need be. */
        byte[] read(long size) {
            if (size > length) grow(size);
            return Native.bytesAt(address, size);
        }

        /** Writes {@code bytes} at its start, making it larger if need be: their length. */
        long write(byte[] bytes) {
            if (bytes.length > length) grow(bytes.length);
            Native.write(address, bytes);
            return bytes.length;
        }

        private void grow(long size) {
            address = Native.area(frame, size);
            length = size;
        }
    }

    /** A call of a host function in progress, which its {@link JsonataFunction}s call through. */
    static final class Call {
        /** The host of the evaluation the call is made in. */
        private final Host host;
        private final String name;
        private final Area area;
        private final Thread thread;
        private boolean live = true;

        private Call(Host host, String name, Area area, Thread thread) {
            this.host = host;
            this.name = name;
            this.area = area;
            this.thread = thread;
        }

        /**
         * Calls argument {@code index}, a function, with {@code arguments}. It runs in the
         * evaluation of this call, and so do the host functions it calls, though the host
         * function that calls it may be a nested evaluation's.
         */
        Object apply(int index, Object[] arguments) {
            if (thread != Thread.currentThread() || !live) throw JlensException.expired(name);
            if (CURRENT.isBound() && CURRENT.get() == host) return run(index, arguments);
            return ScopedValue.where(CURRENT, host).call(() -> run(index, arguments));
        }

        private Object run(int index, Object[] arguments) {
            long replied = Native.call(area.frame, index, area.write(Writer.arguments(arguments)));
            // In the area, unless the call was not found, which a reply of its own says.
            byte[] reply = (int) replied != 0 || replied == 0
                    ? Native.take(replied)
                    : area.read(replied >>> 32);
            try {
                return Native.values(reply, null);
            } catch (JlensException e) {
                throw host.raise(e);
            }
        }
    }

    /**
     * The C API's call back: runs function {@code index} of the evaluation's bindings ({@code
     * context} is what they were made with, which tells nothing here), with the arguments in the
     * first {@code arguments} bytes of the call's area, the {@code length} bytes at {@code
     * address}, writes its reply at the area's start and returns the reply's length. It never
     * throws, since an exception cannot cross into Rust: a failure is a reply, and 0 says that
     * none could be written.
     */
    static long call(long context, int index, long frame, long address, long length,
            long arguments) {
        try {
            Area area = new Area(frame, address, length);
            return area.write(CURRENT.get().run(index, area, arguments));
        } catch (Throwable e) {
            return 0;
        }
    }

    private byte[] run(int index, Area area, long arguments) {
        try {
            Bindings.Function function = functions[index];
            @SuppressWarnings("unchecked")
            List<Object> args = (List<Object>) Values.decode(area.read(arguments), 0);
            Call call = new Call(this, function.name(), area, Thread.currentThread());
            for (int i = 0; i < args.size(); i++) {
                if (args.get(i) instanceof Values.Function f) {
                    args.set(i, new JsonataFunction(call, i, f.arity()));
                }
            }
            Object result;
            try {
                result = function.implementation().call(args);
            } finally {
                call.live = false;
            }
            if (result instanceof CompletionStage<?> || result instanceof Future<?>) {
                return error("{\"code\":\"U1002\",\"token\":" + Json.quote(function.name()) + "}");
            }
            if (result == null) return new byte[] {REPLY_UNDEFINED};
            byte[] reply = Writer.value(REPLY_VALUES, result, "the result of $" + function.name());
            // Nested too deep, an error of the evaluation's, with the position of the call: not
            // an exception of the host function's.
            return reply != null ? reply : error("{\"code\":\"U1001\",\"message\":"
                    + Json.quote(JlensException.NESTED) + "}");
        } catch (Throwable e) {
            return keep(e);
        }
    }

    /**
     * The reply of exception {@code e}: a new number for it, and that of the failure it stands
     * for when it is one of the last. An older one is read as an exception of the host function's
     * own.
     */
    private byte[] keep(Throwable e) {
        Failure failure = failure(e);
        thrown = e;
        number = number + 1 & Integer.MAX_VALUE;
        own = failure != null && failure.own();
        String code = e instanceof JlensException jlens ? jlens.code() : e.getClass().getSimpleName();
        if (code.isEmpty()) code = e.getClass().getName();
        String message = e.getMessage() == null ? "" : e.getMessage();
        return error("{" + (failure == null ? "" : "\"failure\":" + failure.number() + ",")
                + "\"code\":" + Json.quote(code) + ",\"message\":" + Json.quote(message)
                + ",\"exception\":" + number + "}");
    }

    /** The last failure that {@code e} was thrown for, {@code null} for none. */
    private Failure failure(Throwable e) {
        if (failures == null) return null;
        for (Iterator<Failure> last = failures.descendingIterator(); last.hasNext(); ) {
            Failure failure = last.next();
            if (failure.thrown() == e) return failure;
        }
        return null;
    }

    private static byte[] error(String envelope) {
        byte[] text = Native.utf8(envelope);
        byte[] reply = new byte[1 + text.length];
        reply[0] = REPLY_ERROR;
        System.arraycopy(text, 0, reply, 1, text.length);
        return reply;
    }

    /**
     * Throws what a {@link JsonataFunction} call failed with: the exception of a host function,
     * or {@code e}, remembering the C API's number of the error.
     */
    private RuntimeException raise(JlensException e) {
        if (reader != null) reader.explain(e);
        Throwable thrown = thrown(e);
        if (e.failure() != 0) {
            if (failures == null) failures = new ArrayDeque<>(FAILURES);
            if (failures.size() == FAILURES) failures.removeFirst();
            failures.addLast(new Failure(thrown, e.failure(), thrown == e || own));
        }
        throw sneaky(thrown);
    }

    /**
     * What {@code e}, the error of the evaluation or of a function's call, is thrown as: the
     * exception that a host function threw, or {@code e}. An error of the evaluation's own that
     * a host function let through is thrown again, the same object, unless {@code e} says more:
     * that of a function called with arguments its signature refuses has no place, and gets that
     * of the host function's call.
     */
    Throwable thrown(JlensException e) {
        if (thrown == null || e.hostException() != number) return e;
        return own && !e.says((JlensException) thrown) ? e : thrown;
    }

    /** Gives {@code e}, an audit's error, the host function's exception it stands for as cause. */
    void explain(JlensException e) {
        Throwable thrown = thrown(e);
        if (thrown != e && !own) e.initCause(thrown);
    }

    /** Throws {@code e} as it is, checked or not. */
    @SuppressWarnings("unchecked")
    static <T extends Throwable> RuntimeException sneaky(Throwable e) throws T {
        throw (T) e;
    }
}
