package io.github.thkprado.jlens;

import java.io.IOException;
import java.io.InputStream;
import java.io.UncheckedIOException;
import java.lang.foreign.Arena;
import java.lang.foreign.FunctionDescriptor;
import java.lang.foreign.Linker;
import java.lang.foreign.MemorySegment;
import java.lang.foreign.SymbolLookup;
import java.lang.foreign.ValueLayout;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.lang.invoke.VarHandle;
import java.lang.ref.Cleaner;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.FileSystemException;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.PosixFileAttributes;
import java.nio.file.attribute.PosixFilePermission;
import java.nio.file.attribute.PosixFilePermissions;
import java.nio.file.attribute.UserPrincipal;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.EnumSet;
import java.util.HexFormat;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.atomic.AtomicReferenceArray;
import java.util.concurrent.atomic.LongAdder;
import java.util.stream.Stream;

/**
 * The C API of {@code jlens-capi} (ADR 0021), loaded at first use. Bytes cross in buffers owned
 * by Rust and known by handle: Java writes a buffer through the address Rust gives, and reads
 * the replies the same way.
 */
// The package's native access is the restricted methods it calls here (JEP 472).
@SuppressWarnings("restricted")
final class Native {
    private Native() {}

    private static final byte REPLY_UNDEFINED = 0;
    private static final byte REPLY_JSON = 1;
    private static final byte REPLY_ERROR = 2;
    private static final byte REPLY_HANDLE = 3;

    /** Frees the native objects that were never closed. */
    static final Cleaner CLEANER = Cleaner.create();

    private static final SymbolLookup LIBRARY = SymbolLookup.libraryLookup(library(), Arena.global());
    private static final ValueLayout.OfLong U64 = ValueLayout.JAVA_LONG;
    private static final ValueLayout.OfLong USIZE = ValueLayout.JAVA_LONG;
    private static final ValueLayout.OfInt U32 = ValueLayout.JAVA_INT;

    private static final MethodHandle BUFFER_NEW = function("jlens_buffer_new", U64, USIZE);
    // No downcall is critical (`Linker.Option.critical`), which would hold the garbage collector
    // off while it runs: every export may sweep the documents this thread converted after one
    // was closed, and the buffers' take a lock and free (roadmap 0.37 #4).
    private static final MethodHandle BUFFER_ADDRESS = function("jlens_buffer_address", USIZE, U64);
    private static final MethodHandle BUFFER_LEN = function("jlens_buffer_len", USIZE, U64);
    private static final MethodHandle BUFFER_FREE = function("jlens_buffer_free", U32, U64);
    private static final MethodHandle COMPILE = function("jlens_compile", U64, U64);
    private static final MethodHandle EXPRESSION_FREE = function("jlens_expression_free", U32, U64);
    private static final MethodHandle READS = function("jlens_reads", U64, U64, U64);
    private static final MethodHandle UNION_READS = function("jlens_union_reads", U64, U64);
    private static final MethodHandle UNION_READ = function("jlens_union_read", U64, U64);
    private static final MethodHandle BUILTINS = function("jlens_builtins", U64, U64);
    private static final MethodHandle OPTIONS_NEW = function("jlens_options_new", U64, U64);
    private static final MethodHandle OPTIONS_FREE = function("jlens_options_free", U32, U64);
    private static final MethodHandle DOCUMENT_TAKE = function("jlens_document_take", U64, U64, U64, U32);
    private static final MethodHandle DOCUMENT_FREE = function("jlens_document_free", U32, U64);
    private static final MethodHandle DOCUMENT_MEMORY = function("jlens_document_memory", U64, U64);
    private static final MethodHandle DOCUMENTS_LIMIT = function("jlens_documents_limit", U32, U64);
    private static final MethodHandle DOCUMENTS_HELD = function("jlens_documents_held", U64);
    private static final MethodHandle NATIVE_MEMORY = function("jlens_native_memory", U64);
    private static final MethodHandle NATIVE_MEMORY_PEAK = function("jlens_native_memory_peak", U64);
    private static final MethodHandle BINDINGS_NEW =
            function("jlens_bindings_new", U64, U64, U64, ValueLayout.ADDRESS, U64);
    private static final MethodHandle BINDINGS_FREE = function("jlens_bindings_free", U32, U64);
    private static final MethodHandle CALL = function("jlens_call", U64, U64, U32, U64);
    private static final MethodHandle AREA = function("jlens_area", USIZE, U64, USIZE);
    private static final MethodHandle EVALUATE =
            function("jlens_evaluate", U64, U64, U64, USIZE, U64, U64, U32, U64);
    private static final MethodHandle EVALUATE_DOCUMENT =
            function("jlens_evaluate_document", U64, U64, U64, U64, U64, U32, U64);
    private static final MethodHandle EVALUATE_DOCUMENT_WITH =
            function("jlens_evaluate_document_with", U64, U64, U64, U64, U64, U64, U32, U64);
    private static final MethodHandle EVALUATE_SOURCE = function("jlens_evaluate_source",
            U64, U64, U64, ValueLayout.ADDRESS, U64, U64, U64, U32, U64);
    private static final MethodHandle EVALUATE_AUDITED =
            function("jlens_evaluate_audited", U64, U64, U64, U64, U64, U64);
    private static final MethodHandle SCHEMA_NEW = function("jlens_schema_new", U64, U64, U64);
    private static final MethodHandle SCHEMA_REPORT = function("jlens_schema_report", U64, U64);
    private static final MethodHandle SCHEMA_FREE = function("jlens_schema_free", U32, U64);
    private static final MethodHandle SERVICE_NEW = function("jlens_service_new", U64, U64, U64);
    private static final MethodHandle SERVICE_FREE = function("jlens_service_free", U32, U64);
    private static final MethodHandle SERVICE_DIAGNOSTICS =
            function("jlens_service_diagnostics", U64, U64, U64);
    private static final MethodHandle SERVICE_RESULT_TYPE =
            function("jlens_service_result_type", U64, U64, U64);
    private static final MethodHandle SERVICE_USES =
            function("jlens_service_uses", U64, U64, U64);
    private static final MethodHandle SERVICE_FIELDS =
            function("jlens_service_fields", U64, U64);
    private static final MethodHandle SERVICE_RENAME =
            function("jlens_service_rename", U64, U64, U64, U64);
    private static final MethodHandle USES_CHANGES =
            function("jlens_uses_changes", U64, U64, U64);

    /** The function the C API calls back to read Java objects: {@link Reader#read}. */
    static final MemorySegment READER;
    /** The function the C API calls back to run host functions: {@link Host#call}. */
    static final MemorySegment HOST;

    static {
        try {
            MethodHandle read = MethodHandles.lookup().findStatic(Reader.class, "read",
                    MethodType.methodType(long.class, long.class, int.class, int.class, long.class,
                            long.class, long.class));
            READER = Linker.nativeLinker().upcallStub(read,
                    FunctionDescriptor.of(U64, U64, U32, U32, U64, USIZE, USIZE), Arena.global());
            MethodHandle call = MethodHandles.lookup().findStatic(Host.class, "call",
                    MethodType.methodType(long.class, long.class, int.class, long.class, long.class,
                            long.class, long.class));
            HOST = Linker.nativeLinker().upcallStub(call,
                    FunctionDescriptor.of(U64, U64, U32, U64, USIZE, USIZE, USIZE), Arena.global());
        } catch (ReflectiveOperationException e) {
            throw new ExceptionInInitializerError(e);
        }
    }

    /** The result format of the evaluations: JSON text. */
    static final int JSON = 0;
    /** The result format of the evaluations: values ({@link Values}). */
    static final int VALUES = 1;

    private static final byte REPLY_VALUES = 4;

    private static MethodHandle function(String name, ValueLayout result, ValueLayout... arguments) {
        return Linker.nativeLinker().downcallHandle(symbol(name), FunctionDescriptor.of(result, arguments));
    }

    private static MemorySegment symbol(String name) {
        return LIBRARY.find(name)
                .orElseThrow(() -> new UnsatisfiedLinkError("jlens: no symbol " + name));
    }

    // The exports catch every panic, so these calls throw only when a downcall itself fails,
    // which `failed` turns into an Error.

    static long compile(long source) {
        try {
            return (long) COMPILE.invokeExact(source);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static void expressionFree(long expression) {
        try {
            int _ = (int) EXPRESSION_FREE.invokeExact(expression);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static long reads(long expression, long bindings) {
        try {
            return (long) READS.invokeExact(expression, bindings);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static long builtins(long expression) {
        try {
            return (long) BUILTINS.invokeExact(expression);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static long unionReads(long reads) {
        try {
            return (long) UNION_READS.invokeExact(reads);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static long unionRead(long reads) {
        try {
            return (long) UNION_READ.invokeExact(reads);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static long optionsNew(long options) {
        try {
            return (long) OPTIONS_NEW.invokeExact(options);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static void optionsFree(long options) {
        try {
            int _ = (int) OPTIONS_FREE.invokeExact(options);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Makes a document from buffer {@code text}, which the call frees, whatever it replies,
     * read as {@code flags} say ({@link DocumentOptions#flags()}).
     */
    static long documentTake(long text, long read, int flags) {
        try {
            return (long) DOCUMENT_TAKE.invokeExact(text, read, flags);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static void documentFree(long document) {
        try {
            int _ = (int) DOCUMENT_FREE.invokeExact(document);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * The bytes a document holds in native memory. A closed document throws an {@link
     * IllegalStateException}, and this thread's conversion past the documents' memory limit a
     * {@link JlensException} ({@code U1001}).
     */
    static long documentMemory(long document) {
        long reply;
        try {
            reply = (long) DOCUMENT_MEMORY.invokeExact(document);
        } catch (Throwable e) {
            throw failed(e);
        }
        return Long.parseLong(json(reply));
    }

    /** Sets the limit of the documents' native memory, in bytes; 0 removes it. */
    static void documentsLimit(long limit) {
        try {
            int _ = (int) DOCUMENTS_LIMIT.invokeExact(limit);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** The bytes the documents hold against their limit now. */
    static long documentsHeld() {
        try {
            return (long) DOCUMENTS_HELD.invokeExact();
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** The native memory the library's allocator holds now, in bytes. */
    static long nativeMemory() {
        try {
            return (long) NATIVE_MEMORY.invokeExact();
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** The most native memory the library's allocator has held, in bytes. */
    static long nativeMemoryPeak() {
        try {
            return (long) NATIVE_MEMORY_PEAK.invokeExact();
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** Makes bindings: a reply with their handle. Their host functions run through {@link #HOST}. */
    static long bindingsNew(long functions, long variables, long context) {
        try {
            return (long) BINDINGS_NEW.invokeExact(functions, variables, HOST, context);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static void bindingsFree(long bindings) {
        try {
            int _ = (int) BINDINGS_FREE.invokeExact(bindings);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Calls argument {@code index}, a function, of host function call {@code frame}, with the
     * arguments in the first {@code arguments} bytes of that call's area. The reply is at the
     * start of the area when the low half of what it returns is 0, the high half its length; in
     * a buffer of its own otherwise ({@link #take}).
     */
    static long call(long frame, int index, long arguments) {
        try {
            return (long) CALL.invokeExact(frame, index, arguments);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * The address of the area of host function call {@code frame}, made at least {@code size}
     * bytes first, with the bytes it held: valid until the next such call, or the next {@link
     * #call}, for the frame.
     */
    static long area(long frame, long size) {
        try {
            long address = (long) AREA.invokeExact(frame, size);
            if (address == 0) throw new OutOfMemoryError("jlens: no area of " + size + " bytes");
            return address;
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Evaluates against the JSON text {@code input} ({@code null} for none): the reply's bytes.
     * The text goes at the start of the scratch buffer, which the C API reads before it replies
     * there, so that an evaluation makes no buffer and takes the lock of no table (0.40 #48);
     * a text longer than the scratch buffer a thread keeps goes in a buffer of its own.
     */
    static byte[] evaluate(long expression, byte[] input, long bindings, long options, int format) {
        int slot = slot();
        Scratch scratch = acquire(slot, input == null ? 0 : input.length);
        Scratch kept = scratch;
        long own = 0;
        try {
            long text = 0;
            long length = 0;
            if (input != null) {
                length = input.length;
                if (length > scratch.bytes().byteSize()) {
                    own = buffer(input);
                } else {
                    MemorySegment.copy(input, 0, scratch.bytes(), ValueLayout.JAVA_BYTE, 0, input.length);
                }
                text = own == 0 ? scratch.handle() : own;
            }
            byte[] reply = reply((long) EVALUATE.invokeExact(expression, text, length, bindings,
                    options, format, scratch.handle()), scratch);
            kept = fitting(scratch, reply.length);
            return reply;
        } catch (Throwable e) {
            throw failed(e);
        } finally {
            if (own != 0) free(own);
            release(slot, kept);
        }
    }

    /** Evaluates against a document: the reply's bytes. */
    static byte[] evaluateDocument(long expression, long document, long bindings, long options,
            int format) {
        int slot = slot();
        Scratch scratch = acquire(slot, 0);
        Scratch kept = scratch;
        try {
            byte[] reply = reply((long) EVALUATE_DOCUMENT.invokeExact(expression, document,
                    bindings, options, format, scratch.handle()), scratch);
            kept = fitting(scratch, reply.length);
            return reply;
        } catch (Throwable e) {
            throw failed(e);
        } finally {
            release(slot, kept);
        }
    }

    /**
     * Evaluates against a document (0 for no input), with the documents that {@code list} names
     * bound to variables ({@link Document#listed}): the reply's bytes. The list goes at the
     * start of the scratch buffer, which the C API reads before it replies there, so that it
     * costs no call; one that does not fit goes in a buffer of its own.
     */
    static byte[] evaluateDocumentWith(long expression, long document, byte[] list,
            long bindings, long options, int format) {
        int slot = slot();
        Scratch scratch = acquire(slot, list.length);
        Scratch kept = scratch;
        long own = 0;
        try {
            if (list.length > scratch.bytes().byteSize()) {
                own = buffer(list);
            } else {
                MemorySegment.copy(list, 0, scratch.bytes(), ValueLayout.JAVA_BYTE, 0, list.length);
            }
            long listed = own == 0 ? scratch.handle() : own;
            byte[] reply = reply((long) EVALUATE_DOCUMENT_WITH.invokeExact(expression, document,
                    listed, bindings, options, format, scratch.handle()), scratch);
            kept = fitting(scratch, reply.length);
            return reply;
        } catch (Throwable e) {
            throw failed(e);
        } finally {
            if (own != 0) free(own);
            release(slot, kept);
        }
    }

    /**
     * Evaluates against the Java objects {@code input}, which {@code reader} reads: it writes
     * the input's level, and the C API reads the rest through {@link #READER}, which it gives
     * the reader's number. The reply's bytes. The levels go in the scratch buffer too, each
     * read before the next is written and all before the reply, so that an evaluation makes no
     * buffer and takes the lock of no table (0.40 #48). A level that does not fit goes in a
     * buffer of the reader's own, which takes the scratch buffer's place on this thread once
     * the evaluation is over, when it is no larger than a thread keeps and larger than the one
     * the reply left there.
     */
    static byte[] evaluateSource(long expression, Reader reader, Object input, long bindings,
            long options, int format) {
        int slot = slot();
        Scratch scratch = acquire(slot, 0);
        Scratch kept = scratch;
        try {
            long level = reader.input(input, scratch.handle(), scratch.bytes());
            byte[] reply = reply((long) EVALUATE_SOURCE.invokeExact(expression, level, READER,
                    reader.id, bindings, options, format, scratch.handle()), scratch);
            kept = fitting(scratch, reply.length);
            return reply;
        } catch (Throwable e) {
            throw failed(e);
        } finally {
            long own = reader.own();
            if (own == 0) {
                release(slot, kept);
            } else if (reader.ownBytes().byteSize() > KEPT
                    || reader.ownBytes().byteSize() <= kept.bytes().byteSize()) {
                free(own);
                release(slot, kept);
            } else {
                free(kept.handle());
                release(slot, new Scratch(own, reader.ownBytes()));
            }
        }
    }

    /**
     * A buffer the evaluations reply into when the reply fits, so that reading it takes no call
     * (roadmap 0.26 #10), and that holds what they read first: the JSON text, the levels of
     * Java objects, the list of the documents bound to variables (0.40 #48). One evaluation
     * uses it at a time. A reply that does not fit comes in a buffer of its own: made, asked
     * its address and its length, and freed, four locks of the table of buffers, at which
     * threads wait for one another, so the scratch buffer grows to the replies too (0.40 #49).
     */
    private record Scratch(long handle, MemorySegment bytes) {}

    /** The bytes of a new scratch buffer. Larger replies come in a buffer of their own. */
    private static final int SCRATCH = 4096;

    /**
     * The most bytes of a scratch buffer a thread keeps: one grows to the inputs its thread's
     * evaluations wrote there and to their replies, and an input or a reply past this goes in a
     * buffer of its own, made and freed by its evaluation.
     */
    private static final int KEPT = 64 * 1024;

    /** The slots of the pool of scratch buffers, by thread. */
    static final int SLOTS = 64;

    /**
     * The buffers a slot keeps, one beside the other: as many of its threads evaluate at once
     * and each finds one (0.40 #50).
     */
    static final int PLACES = 4;

    /**
     * Slots this many entries apart, so that threads on different slots share no cache line,
     * whichever of a slot's places they use and wherever the array's lines start.
     */
    private static final int STRIDE = 32;

    /**
     * The scratch buffers not in use. An evaluation takes one of its thread's slot's, the first
     * place's when it is there, or makes one when the slot's places are all empty (more threads
     * of the slot in evaluations than it has buffers, or an evaluation of a host function's on
     * this thread), and puts it back in the slot's first empty place, or frees it when there is
     * none. Two threads of a slot that evaluate at once so keep a buffer each: with one place
     * a slot, each kept making a buffer the other's release then freed, three locks of the
     * table of buffers and seven more for a reply that the new buffer was too small for (0.40
     * #50). The buffers kept, 4 KiB each or as large as an input written there or a reply, at
     * most 16 MiB in all, live as long as the process; a slot has as many as its threads that
     * were in evaluations at once.
     */
    private static final AtomicReferenceArray<Scratch> POOL = new AtomicReferenceArray<>(SLOTS * STRIDE);

    private static int slot() {
        return ((int) Thread.currentThread().threadId() & (SLOTS - 1)) * STRIDE;
    }

    /**
     * The scratch buffer of an evaluation that writes {@code need} bytes of input there: one of
     * the slot's, or a new one when the slot is empty or its buffer too small for an input a
     * thread keeps room for, of the next power of two.
     */
    private static Scratch acquire(int slot, long need) {
        Scratch scratch = POOL.getAndSet(slot, null);
        if (scratch == null) scratch = beside(slot);
        long size = need > SCRATCH && need <= KEPT ? Long.highestOneBit(need - 1) << 1 : SCRATCH;
        if (scratch != null) {
            if (scratch.bytes().byteSize() >= size) return scratch;
            free(scratch.handle());
        }
        return scratch(size);
    }

    /** The scratch buffers made since the package was loaded. */
    private static final LongAdder MADE = new LongAdder();

    /**
     * The scratch buffers made so far, each of them two locks of the table of buffers, and one
     * more when a buffer is freed for it: for the tests (0.40 #50).
     */
    static long scratchesMade() {
        return MADE.sum();
    }

    /**
     * A buffer of the places beside the slot's first, which another thread of the slot has
     * emptied; {@code null} when they hold none.
     */
    private static Scratch beside(int slot) {
        for (int place = slot + 1; place < slot + PLACES; place++) {
            if (POOL.get(place) == null) continue;
            Scratch scratch = POOL.getAndSet(place, null);
            if (scratch != null) return scratch;
        }
        return null;
    }

    /** A new scratch buffer of {@code size} bytes. */
    private static Scratch scratch(long size) {
        return held(bufferNew(size), size);
    }

    /** The scratch buffer that the new buffer {@code handle}, of {@code size} bytes, is. */
    private static Scratch held(long handle, long size) {
        MADE.increment();
        try {
            return new Scratch(handle, bufferBytes(handle, size));
        } catch (Throwable e) {
            free(handle);
            throw e;
        }
    }

    /**
     * The scratch buffer a thread keeps after an evaluation that used {@code scratch} replied
     * {@code length} bytes: {@code scratch}, or, when the reply did not fit it and is no longer
     * than a thread keeps, a new one of the next power of two in its place, so that the next
     * such reply is written there. A buffer that the C API cannot make, which it tells by no
     * handle, leaves {@code scratch}: the evaluation has its reply. Nothing is caught for it,
     * an {@code OutOfMemoryError} of Java's heap least of all (0.40 #50).
     */
    private static Scratch fitting(Scratch scratch, int length) {
        if (length <= scratch.bytes().byteSize() || length > KEPT) return scratch;
        long size = Long.highestOneBit(length - 1) << 1;
        long handle = bufferOrNone(size);
        if (handle == 0) return scratch;
        Scratch larger = held(handle, size);
        free(scratch.handle());
        return larger;
    }

    /**
     * The bytes of the scratch buffer this thread's slot holds in its first place now, 0 for
     * none: for the tests.
     */
    static long scratchSize() {
        Scratch scratch = POOL.get(slot());
        return scratch == null ? 0 : scratch.bytes().byteSize();
    }

    /** Puts the buffer in the slot's first empty place, or frees it when the slot is full. */
    private static void release(int slot, Scratch scratch) {
        if (!POOL.compareAndSet(slot, null, scratch)) rest(slot, scratch);
    }

    /**
     * Puts the buffer in an empty place beside the slot's first, or frees it when there is
     * none: apart from {@link #release}, which every evaluation runs, as {@link #beside} is
     * from {@link #acquire}.
     */
    private static void rest(int slot, Scratch scratch) {
        for (int place = slot + 1; place < slot + PLACES; place++) {
            if (POOL.compareAndSet(place, null, scratch)) return;
        }
        free(scratch.handle());
    }

    /**
     * The bytes of the reply an evaluation returned: in {@code scratch} when the low half of
     * {@code replied} is 0 and the high half its length, in a buffer of its own otherwise.
     */
    private static byte[] reply(long replied, Scratch scratch) {
        if ((int) replied != 0 || replied == 0) return take(replied);
        byte[] bytes = new byte[(int) (replied >>> 32)];
        MemorySegment.copy(scratch.bytes(), ValueLayout.JAVA_BYTE, 0, bytes, 0, bytes.length);
        return bytes;
    }

    /**
     * Evaluates against the values in buffer {@code input} (0 for none), recording an audit with
     * the options in buffer {@code audit} (0 for the defaults).
     */
    static long evaluateAudited(long expression, long input, long bindings, long options,
            long audit) {
        try {
            return (long) EVALUATE_AUDITED.invokeExact(expression, input, bindings, options, audit);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Reads the JSON Schema text in buffer {@code text}, with its URI and its other documents
     * as buffer {@code sources} gives them (JSON text, 0 for none): a reply with the schema's
     * handle.
     */
    static long schemaNew(long text, long sources) {
        try {
            return (long) SCHEMA_NEW.invokeExact(text, sources);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** What the load of schema {@code schema} did not read: a reply with JSON. */
    static long schemaReport(long schema) {
        try {
            return (long) SCHEMA_REPORT.invokeExact(schema);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static void schemaFree(long schema) {
        try {
            int _ = (int) SCHEMA_FREE.invokeExact(schema);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Makes a language service of schema {@code schema} (0 for none) and the declarations in
     * buffer {@code declarations} (JSON text, 0 for none): a reply with the service's handle.
     */
    static long serviceNew(long schema, long declarations) {
        try {
            return (long) SERVICE_NEW.invokeExact(schema, declarations);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    static void serviceFree(long service) {
        try {
            int _ = (int) SERVICE_FREE.invokeExact(service);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** The diagnostics of the expression in buffer {@code text}: a reply with a JSON array. */
    static long serviceDiagnostics(long service, long text) {
        try {
            return (long) SERVICE_DIAGNOSTICS.invokeExact(service, text);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** What the typing knows of the result of the expression in buffer {@code text}: JSON. */
    static long serviceResultType(long service, long text) {
        try {
            return (long) SERVICE_RESULT_TYPE.invokeExact(service, text);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** What expression {@code expression} uses of the schemas of a service: a reply with JSON. */
    static long serviceUses(long service, long expression) {
        try {
            return (long) SERVICE_USES.invokeExact(service, expression);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** The fields of the schema of a service's input: a reply with JSON. */
    static long serviceFields(long service) {
        try {
            return (long) SERVICE_FIELDS.invokeExact(service);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Expression {@code expression} with the fields of its input renamed by the JSON table in
     * buffer {@code renames}: a reply with JSON.
     */
    static long serviceRename(long service, long expression, long renames) {
        try {
            return (long) SERVICE_RENAME.invokeExact(service, expression, renames);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * What changed between the two answers of {@link #serviceUses} in buffers {@code old} and
     * {@code current}: a reply with JSON.
     */
    static long usesChanges(long old, long current) {
        try {
            return (long) USES_CHANGES.invokeExact(old, current);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** A new buffer of {@code size} bytes: its handle, which the caller frees. */
    static long bufferNew(long size) {
        long buffer = bufferOrNone(size);
        if (buffer == 0) throw new OutOfMemoryError("jlens: no buffer of " + size + " bytes");
        return buffer;
    }

    /** A new buffer of {@code size} bytes, or 0 when the C API cannot make it. */
    private static long bufferOrNone(long size) {
        try {
            return (long) BUFFER_NEW.invokeExact(size);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** The {@code size} bytes of buffer {@code buffer}, valid until it is freed. */
    static MemorySegment bufferBytes(long buffer, long size) {
        try {
            long address = (long) BUFFER_ADDRESS.invokeExact(buffer);
            return MemorySegment.ofAddress(address).reinterpret(size);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** A copy of the bytes of buffer {@code buffer}, which stays live. */
    static byte[] bytes(long buffer) {
        try {
            long address = (long) BUFFER_ADDRESS.invokeExact(buffer);
            long len = (long) BUFFER_LEN.invokeExact(buffer);
            return MemorySegment.ofAddress(address).reinterpret(len).toArray(ValueLayout.JAVA_BYTE);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** A copy of the {@code length} bytes at {@code address}, which the C API gave. */
    static byte[] bytesAt(long address, long length) {
        return MemorySegment.ofAddress(address).reinterpret(length).toArray(ValueLayout.JAVA_BYTE);
    }

    /** Copies {@code bytes} to {@code address}, which the C API gave with room for them. */
    static void write(long address, byte[] bytes) {
        MemorySegment.copy(bytes, 0, MemorySegment.ofAddress(address).reinterpret(bytes.length),
                ValueLayout.JAVA_BYTE, 0, bytes.length);
    }

    /** A new buffer holding {@code bytes}: its handle, which the caller frees. */
    static long buffer(byte[] bytes) {
        try {
            long buffer = (long) BUFFER_NEW.invokeExact((long) bytes.length);
            if (buffer == 0) throw new OutOfMemoryError("jlens: no buffer of " + bytes.length + " bytes");
            try {
                long address = (long) BUFFER_ADDRESS.invokeExact(buffer);
                MemorySegment.copy(bytes, 0, MemorySegment.ofAddress(address).reinterpret(bytes.length),
                        ValueLayout.JAVA_BYTE, 0, bytes.length);
                return buffer;
            } catch (Throwable e) {
                free(buffer);
                throw e;
            }
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /** A new buffer holding {@code text} in UTF-8, as {@link #utf8} writes it. */
    static long buffer(String text) {
        return buffer(utf8(text));
    }

    /**
     * {@code text} in UTF-8, each lone surrogate, which UTF-8 cannot hold, as U+FFFD, as the rest
     * of jlens reads it: {@code getBytes} writes {@code '?'} for it (0.38 #33). With no {@code '?'}
     * among the bytes, which {@link #mark} finds eight at a time, there is none; in a text whose
     * UTF-8 is as long as it is ASCII but for such marks, each byte is the char of its index;
     * otherwise any surrogate makes it look for lone ones. Scanning every char cost 7% of
     * evaluating a JSON text of 10 MB.
     */
    static byte[] utf8(String text) {
        byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
        int at = mark(bytes, 0);
        if (at < 0) return bytes;
        if (bytes.length == text.length()) {
            for (; at >= 0; at = mark(bytes, at + 1)) {
                if (Character.isSurrogate(text.charAt(at))) return replaced(text);
            }
            return bytes;
        }
        for (int i = 0; i < text.length(); i++) {
            if (Character.isSurrogate(text.charAt(i))) return replaced(text);
        }
        return bytes;
    }

    private static final VarHandle LONGS =
            MethodHandles.byteArrayViewVarHandle(long[].class, ByteOrder.LITTLE_ENDIAN);
    private static final long MARKS = 0x3F3F_3F3F_3F3F_3F3FL;
    private static final long LOW_BITS = 0x7F7F_7F7F_7F7F_7F7FL;

    /** The index of the first {@code '?'} of {@code bytes} from {@code from}, or -1. */
    private static int mark(byte[] bytes, int from) {
        int i = from;
        for (; i <= bytes.length - 8; i += 8) {
            long zeros = (long) LONGS.get(bytes, i) ^ MARKS;
            // The high bit of each byte that is 0, exactly: no carry crosses a byte.
            long found = ~(((zeros & LOW_BITS) + LOW_BITS) | zeros | LOW_BITS);
            if (found != 0) return i + (Long.numberOfTrailingZeros(found) >>> 3);
        }
        for (; i < bytes.length; i++) {
            if (bytes[i] == '?') return i;
        }
        return -1;
    }

    /** {@code text} in UTF-8, with U+FFFD for each lone surrogate. */
    private static byte[] replaced(String text) {
        return Json.wellFormed(text).getBytes(StandardCharsets.UTF_8);
    }

    static void free(long buffer) {
        try {
            int _ = (int) BUFFER_FREE.invokeExact(buffer);
        } catch (Throwable e) {
            throw failed(e);
        }
    }

    /**
     * Reads and frees reply {@code reply}: the JSON text it holds, or {@code null} when it is
     * undefined. A reply holding an error throws it.
     */
    static String json(long reply) {
        return json(take(reply));
    }

    /**
     * The JSON text that reply {@code bytes} holds, or {@code null} when it is undefined. A reply
     * holding an error throws it.
     */
    static String json(byte[] bytes) {
        return switch (bytes[0]) {
            case REPLY_UNDEFINED -> null;
            case REPLY_JSON -> new String(bytes, 1, bytes.length - 1, StandardCharsets.UTF_8);
            case REPLY_ERROR -> throw error(bytes);
            default -> throw unexpected(bytes);
        };
    }

    /**
     * Reads and frees reply {@code reply}: the result it holds as values, decoded, or {@code null}
     * when it is undefined. A reply holding an error throws it.
     */
    static Object values(long reply) {
        return values(reply, null);
    }

    /**
     * Reads and frees reply {@code reply} as {@link #values(long)} does, its arrays and objects of
     * the input taken from {@code input}, by their numbers.
     */
    static Object values(long reply, Object[] input) {
        return values(take(reply), input);
    }

    /**
     * The result that reply {@code bytes} holds as values, decoded, its arrays and objects of the
     * input taken from {@code input}; {@code null} when it is undefined. A reply holding an error
     * throws it.
     */
    static Object values(byte[] bytes, Object[] input) {
        return switch (bytes[0]) {
            case REPLY_UNDEFINED -> null;
            case REPLY_VALUES -> Values.decode(bytes, 1, input);
            case REPLY_ERROR -> throw error(bytes);
            default -> throw unexpected(bytes);
        };
    }

    /** Reads and frees reply {@code reply}: the handle it holds. A reply holding an error throws it. */
    static long handle(long reply) {
        byte[] bytes = take(reply);
        return switch (bytes[0]) {
            case REPLY_HANDLE -> {
                long handle = 0;
                for (int i = 8; i >= 1; i--) handle = (handle << 8) | (bytes[i] & 0xff);
                yield handle;
            }
            case REPLY_ERROR -> throw error(bytes);
            default -> throw unexpected(bytes);
        };
    }

    /** A copy of the bytes of reply {@code reply}, which is freed, even when the copy fails. */
    static byte[] take(long reply) {
        if (reply == 0) throw new OutOfMemoryError("jlens: no buffer for a reply");
        try {
            return bytes(reply);
        } finally {
            free(reply);
        }
    }

    /**
     * The exception of an error reply. {@code U2002}, a handle that names no live object, means
     * that a Java object was closed while in use; one a host function threw is its own, thrown
     * again as itself (0.38 #7).
     */
    private static RuntimeException error(byte[] bytes) {
        JlensException error = JlensException.fromEnvelope(
                new String(bytes, 1, bytes.length - 1, StandardCharsets.UTF_8));
        if (error.code().equals("U2002") && error.hostException() < 0) {
            return new IllegalStateException("jlens: the " + error.token().orElse("object")
                    + " was closed", error);
        }
        return error;
    }

    private static IllegalStateException unexpected(byte[] bytes) {
        return new IllegalStateException("jlens: unexpected reply " + bytes[0]);
    }

    private static RuntimeException failed(Throwable e) {
        return switch (e) {
            case RuntimeException runtime -> runtime;
            case Error error -> throw error;
            default -> new IllegalStateException("jlens: a native call failed", e);
        };
    }

    /**
     * The path of the native library: the system property {@code jlens.library} when it is set,
     * or the host platform's library in the JAR, copied to the temporary directory once per user
     * and content. Several JVMs can start at once: each writes its own file, then moves it in
     * place. The directory must be this user's alone, or another user could put a library of
     * their own there for this one to load.
     */
    private static Path library() {
        String given = System.getProperty("jlens.library");
        if (given != null) return Path.of(given);
        String name = System.mapLibraryName("jlens_capi");
        String resource = "native/" + platform() + "/" + name;
        byte[] bytes;
        try (InputStream in = Native.class.getResourceAsStream(resource)) {
            if (in == null) {
                throw new UnsatisfiedLinkError("jlens: no native library for " + platform()
                        + " in the JAR (" + resource + ")");
            }
            bytes = in.readAllBytes();
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        try {
            Path temporary = Path.of(System.getProperty("java.io.tmpdir"));
            String user = System.getProperty("user.name", "").replaceAll("[^A-Za-z0-9._-]", "_");
            Path directory = temporary.resolve("jlens-" + user + "-" + digest(bytes));
            own(temporary, directory);
            Path library = directory.resolve(name);
            if (Files.isRegularFile(library, LinkOption.NOFOLLOW_LINKS)
                    && Files.size(library) == bytes.length) {
                return library;
            }
            Path part = Files.createTempFile(directory, name, ".part");
            Files.write(part, bytes);
            try {
                Files.move(part, library, StandardCopyOption.ATOMIC_MOVE);
            } catch (FileSystemException e) {
                // On Windows, a file another JVM moved in first and holds open cannot be
                // replaced; it has the same bytes.
                Files.deleteIfExists(part);
                if (!Files.isRegularFile(library, LinkOption.NOFOLLOW_LINKS)
                        || Files.size(library) != bytes.length) {
                    throw e;
                }
            }
            return library;
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }

    /**
     * Makes {@code directory}, only its owner allowed in, or checks that it is so: a directory
     * of this user's, not a link, that no one else may write to. Where files have no POSIX
     * permissions (Windows), the temporary directory is the user's own.
     */
    private static void own(Path temporary, Path directory) throws IOException {
        if (!FileSystems.getDefault().supportedFileAttributeViews().contains("posix")) {
            Files.createDirectories(directory);
            return;
        }
        try {
            Files.createDirectory(directory,
                    PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")));
            return;
        } catch (FileAlreadyExistsException e) {
            // Made before, by this JVM's user or not: checked below.
        }
        Path probe = Files.createTempFile(temporary, "jlens-", ".owner");
        UserPrincipal self;
        try {
            self = Files.getOwner(probe);
        } finally {
            Files.deleteIfExists(probe);
        }
        PosixFileAttributes attributes =
                Files.readAttributes(directory, PosixFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        Set<PosixFilePermission> others = EnumSet.of(PosixFilePermission.GROUP_WRITE,
                PosixFilePermission.OTHERS_WRITE);
        others.retainAll(attributes.permissions());
        if (!attributes.isDirectory() || !attributes.owner().equals(self) || !others.isEmpty()) {
            throw new UnsatisfiedLinkError("jlens: " + directory + " is not a directory of this"
                    + " user's alone; remove it, or set java.io.tmpdir or jlens.library");
        }
    }

    /**
     * The host platform, as the JAR's directories name it: {@code windows-x86_64},
     * {@code linux-x86_64-musl} and so on.
     */
    static String platform() {
        String os = System.getProperty("os.name").toLowerCase(Locale.ROOT);
        String arch = System.getProperty("os.arch").toLowerCase(Locale.ROOT);
        String system = os.startsWith("windows") ? "windows"
                : os.startsWith("mac") ? "macos"
                : os.startsWith("linux") ? "linux"
                : os.replace(' ', '_');
        String machine = switch (arch) {
            case "amd64", "x86_64" -> "x86_64";
            case "aarch64", "arm64" -> "aarch64";
            default -> arch;
        };
        return system + "-" + machine + (system.equals("linux") && musl() ? "-musl" : "");
    }

    /**
     * Whether this JVM runs on musl, as on Alpine Linux: musl's dynamic loader is mapped into the
     * process. Files on disk do not tell, as a glibc system can have musl installed too.
     */
    private static boolean musl() {
        try (Stream<String> maps =
                Files.lines(Path.of("/proc/self/maps"), StandardCharsets.ISO_8859_1)) {
            return maps.anyMatch(line -> line.contains("/ld-musl-"));
        } catch (IOException | UncheckedIOException e) {
            return false;
        }
    }

    private static String digest(byte[] bytes) {
        try {
            byte[] digest = MessageDigest.getInstance("SHA-256").digest(bytes);
            return HexFormat.of().formatHex(digest, 0, 8);
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }
}
