package io.github.thkprado.jlens;

import java.util.ArrayList;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletionStage;
import java.util.concurrent.Future;

/**
 * Runs host functions for the C API ({@code host.rs} in {@code jlens-capi}), and keeps what they
 * threw for one evaluation: the evaluation throws it again once it fails with it.
 *
 * <p>The C API calls {@link #call} back on the evaluating thread, which finds the evaluation's
 * host in {@link #CURRENT}, and the function by the context its {@link Bindings} were made with:
 * the host keeps the functions of its evaluation's bindings, which closing them during the
 * evaluation leaves it (0.37 #4). A host function may evaluate again: the host of that
 * evaluation holds the outer one, whose functions a {@link JsonataFunction} of the outer
 * evaluation may still call (0.38 #25).
 * An exception gets a number, which the error the evaluation fails with carries back ({@code
 * hostException}). The error of a function a host function called gets a number from the C API
 * ({@code failure}); when the host function lets it through, it replies with that number, so the
 * error keeps its code and position. A nested evaluation's host shares the outer one's
 * exceptions and failures, so that a number means one thing at every level: a host function of
 * any of them may run a function of another, and the C API takes a failure only in the
 * evaluation it belongs to, the rest of the reply elsewhere (0.39 #26).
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

    /** The context of the evaluation's bindings, and their functions; 0 and none without them. */
    private final long context;
    private final Bindings.Function[] functions;
    /** The host of the evaluation this one runs in, from a host function; null at the top. */
    private final Host outer;

    /** The exceptions the host functions threw, by their numbers; the outermost host's. */
    private final List<Throwable> exceptions;
    /**
     * The exceptions thrown by {@link JsonataFunction#call}, and the C API's numbers of their
     * errors; the outermost host's.
     */
    private final Map<Throwable, Long> failures;

    /** The host of an evaluation with {@code bindings}. */
    Host(Bindings bindings) {
        this.context = bindings.context;
        this.functions = bindings.hosted;
        this.outer = CURRENT.isBound() ? CURRENT.get() : null;
        this.exceptions = outer == null ? new ArrayList<>() : outer.exceptions;
        this.failures = outer == null ? new IdentityHashMap<>() : outer.failures;
    }

    private Host() {
        this.context = 0;
        this.functions = null;
        this.outer = null;
        this.exceptions = new ArrayList<>();
        this.failures = new IdentityHashMap<>();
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
        private final String name;
        private final Area area;
        private final Thread thread;
        private boolean live = true;

        private Call(String name, Area area, Thread thread) {
            this.name = name;
            this.area = area;
            this.thread = thread;
        }

        /** Calls argument {@code index}, a function, with {@code arguments}. */
        Object apply(int index, Object[] arguments) {
            if (thread != Thread.currentThread() || !live) throw JlensException.expired(name);
            long replied = Native.call(area.frame, index, area.write(Writer.arguments(arguments)));
            // In the area, unless the call was not found, which a reply of its own says.
            byte[] reply = (int) replied != 0 || replied == 0
                    ? Native.take(replied)
                    : area.read(replied >>> 32);
            try {
                return Native.values(reply, null);
            } catch (JlensException e) {
                if (!CURRENT.isBound()) throw e;
                throw CURRENT.get().raise(e);
            }
        }
    }

    /**
     * The C API's call back: runs function {@code index} of the bindings made with {@code
     * context}, with the arguments in the first {@code arguments} bytes of the call's area, the
     * {@code length} bytes at {@code address}, writes its reply at the area's start and returns
     * the reply's length. It never throws, since an exception cannot cross into Rust: a failure
     * is a reply, and 0 says that none could be written.
     */
    static long call(long context, int index, long frame, long address, long length,
            long arguments) {
        try {
            Host host = CURRENT.isBound() ? CURRENT.get() : new Host();
            Area area = new Area(frame, address, length);
            return area.write(host.run(context, index, area, arguments));
        } catch (Throwable e) {
            return 0;
        }
    }

    /**
     * Function {@code index} of the bindings made with {@code context}: of this evaluation or of
     * one it runs in, which keep them though their bindings were closed, or else of the bindings.
     */
    private Bindings.Function function(long context, int index) {
        for (Host host = this; host != null; host = host.outer) {
            if (host.functions != null && context == host.context) return host.functions[index];
        }
        return Bindings.function(context, index);
    }

    private byte[] run(long context, int index, Area area, long arguments) {
        try {
            Bindings.Function function = function(context, index);
            @SuppressWarnings("unchecked")
            List<Object> args = (List<Object>) Values.decode(area.read(arguments), 0);
            Call call = new Call(function.name(), area, Thread.currentThread());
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
            return Writer.value(REPLY_VALUES, result, "the result of $" + function.name());
        } catch (Throwable e) {
            return keep(e);
        }
    }

    /**
     * The reply of exception {@code e}: a new number for it, and the failure it stands for when
     * it is one. The C API keeps a failure while the outermost host function runs: one kept for
     * a later call is not found, and the reply is read as the exception (0.38 #7).
     */
    private byte[] keep(Throwable e) {
        Long failure = failures.get(e);
        exceptions.add(e);
        String code = e instanceof JlensException jlens ? jlens.code() : e.getClass().getSimpleName();
        if (code.isEmpty()) code = e.getClass().getName();
        String message = e.getMessage() == null ? "" : e.getMessage();
        return error("{" + (failure == null ? "" : "\"failure\":" + failure + ",")
                + "\"code\":" + Json.quote(code) + ",\"message\":" + Json.quote(message)
                + ",\"exception\":" + (exceptions.size() - 1) + "}");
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
        Throwable thrown = thrown(e);
        failures.put(thrown, e.failure());
        throw sneaky(thrown);
    }

    /** The exception a host function threw that {@code e} stands for, or {@code e}. */
    Throwable thrown(JlensException e) {
        int number = e.hostException();
        return number >= 0 && number < exceptions.size() ? exceptions.get(number) : e;
    }

    /** Throws {@code e} as it is, checked or not. */
    @SuppressWarnings("unchecked")
    static <T extends Throwable> RuntimeException sneaky(Throwable e) throws T {
        throw (T) e;
    }
}
