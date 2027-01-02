package io.github.thkprado.jlens;

import java.lang.invoke.MethodHandles;
import java.lang.invoke.VarHandle;
import java.lang.ref.Reference;
import java.lang.ref.Cleaner;
import java.nio.ByteOrder;
import java.util.Arrays;
import java.util.Map;
import java.util.Objects;

/**
 * JSON text parsed once, for evaluating several expressions, or one several times, against it.
 * It can be shared between threads: each OS thread converts it once, on its first evaluation,
 * and keeps that conversion while the document is open, or until another needs its room under
 * the documents' limit.
 *
 * {@snippet :
 * try (Expression expression = Expression.compile("items[0].name");
 *      Document document = Document.fromJson(text, expression.reads().input())) {
 *     Object name = expression.evaluate(document);
 * }
 * }
 *
 * <p>A document can keep only the fields some expressions read ({@link Expression#reads()},
 * {@link Reads#union}), which saves memory and the time of converting the rest.
 *
 * <p>A document can leave out the fields whose value is {@code null}, for an application whose
 * documents write {@code null} for "no value" ({@link DocumentOptions#dropNullFields()}).
 *
 * <p>A document is the value of a variable too, for an expression that reads more than one:
 * {@link Expression#evaluate(Document, Map)} binds documents by name, none of them copied.
 *
 * <p>A document holds native memory: close it when done. One never closed is freed by a {@link
 * Cleaner} once a collection finds it unreachable, and the JVM collects for its heap, where a
 * document is a few bytes whatever it holds. Once it is closed, each thread drops its conversion
 * at its next call into jlens; a thread that never calls jlens again keeps it until it exits.
 * {@link #memorySize()} says how much it holds, and {@link NativeMemory} how much the library
 * holds in all.
 *
 * <p>What the documents hold can be limited for the process ({@link #setMemoryLimit(long)}): their
 * texts, and each thread's conversion, counted before they allocate. The conversions that no
 * evaluation uses make room for others, and are made again when an evaluation needs them, and so
 * do the documents dropped without being closed. A document or a conversion that finds no room
 * fails with {@code U1001} on the thread that makes it, holding nothing, while the others go on.
 */
public final class Document implements AutoCloseable {
    private static final VarHandle I32 =
            MethodHandles.byteArrayViewVarHandle(int[].class, ByteOrder.LITTLE_ENDIAN);
    private static final VarHandle I64 =
            MethodHandles.byteArrayViewVarHandle(long[].class, ByteOrder.LITTLE_ENDIAN);

    private final long handle;
    private final Cleaner.Cleanable cleanable;
    private final Room.Open open;
    private volatile boolean closed;

    private Document(long handle) {
        this.handle = handle;
        this.cleanable = Native.document(this, handle);
        this.open = Room.opened(this, handle);
    }

    /**
     * Parses JSON text into a document.
     *
     * @param text the JSON text
     * @return the document
     * @throws JlensException when the text is not JSON ({@code U2001}), or when the document
     *     would pass the documents' memory limit ({@code U1001})
     */
    public static Document fromJson(String text) {
        return fromJson(text, null);
    }

    /**
     * Parses JSON text into a document, keeping only the fields {@code read} names.
     *
     * @param text the JSON text
     * @param read the fields to keep, {@code null} for all
     * @return the document
     * @throws JlensException when the text is not JSON ({@code U2001}), or when the document
     *     would pass the documents' memory limit ({@code U1001})
     */
    public static Document fromJson(String text, Read read) {
        return fromJson(Native.utf8(text), read);
    }

    /**
     * Parses UTF-8 JSON text into a document.
     *
     * @param text the JSON text, in UTF-8
     * @return the document
     * @throws JlensException when the text is not JSON or not UTF-8 ({@code U2001}), or when
     *     the document would pass the documents' memory limit ({@code U1001})
     */
    public static Document fromJson(byte[] text) {
        return fromJson(text, null);
    }

    /**
     * Parses UTF-8 JSON text into a document, keeping only the fields {@code read} names.
     *
     * @param text the JSON text, in UTF-8
     * @param read the fields to keep, {@code null} for all
     * @return the document
     * @throws JlensException when the text is not JSON or not UTF-8 ({@code U2001}), or when
     *     the document would pass the documents' memory limit ({@code U1001})
     */
    public static Document fromJson(byte[] text, Read read) {
        return fromJson(text, read, DocumentOptions.DEFAULTS);
    }

    /**
     * Parses JSON text into a document as {@code options} say, keeping only the fields {@code
     * read} names.
     *
     * @param text the JSON text
     * @param read the fields to keep, {@code null} for all
     * @param options how the text is read, such as without the members whose value is {@code
     *     null} ({@link DocumentOptions#dropNullFields()})
     * @return the document
     * @throws JlensException when the text is not JSON ({@code U2001}), or when the document
     *     would pass the documents' memory limit ({@code U1001})
     * @throws NullPointerException when {@code options} is {@code null}
     */
    public static Document fromJson(String text, Read read, DocumentOptions options) {
        Objects.requireNonNull(options, "options");
        return fromJson(Native.utf8(text), read, options);
    }

    /**
     * Parses UTF-8 JSON text into a document as {@code options} say, keeping only the fields
     * {@code read} names.
     *
     * @param text the JSON text, in UTF-8
     * @param read the fields to keep, {@code null} for all
     * @param options how the text is read, such as without the members whose value is {@code
     *     null} ({@link DocumentOptions#dropNullFields()})
     * @return the document
     * @throws JlensException when the text is not JSON or not UTF-8 ({@code U2001}), or when
     *     the document would pass the documents' memory limit ({@code U1001})
     * @throws NullPointerException when {@code options} is {@code null}
     */
    public static Document fromJson(byte[] text, Read read, DocumentOptions options) {
        int flags = options.flags();
        byte[] kept = read == null ? new byte[0] : Native.utf8(read.toJson());
        if ((long) text.length + kept.length <= Native.KEPT) {
            return Room.within(() -> new Document(Native.documentIn(text, kept, flags)));
        }
        long readBuffer = read == null ? 0 : Native.buffer(kept);
        try {
            // The document takes the buffer's bytes for its text, rather than a copy.
            return Room.within(() -> new Document(
                    Native.handle(Native.documentTake(Native.buffer(text), readBuffer, flags))));
        } finally {
            if (readBuffer != 0) Native.free(readBuffer);
        }
    }

    /**
     * Limits the native memory the documents hold in the process, together: the text of each,
     * counted when the document takes the copy of it in native memory, and each OS thread's
     * conversion of each, counted by the conversion before it allocates. A document that would
     * pass the limit is not made ({@link #fromJson(String)} throws a {@link JlensException} with
     * the code {@code U1001}); an evaluation whose thread's conversion would pass it throws the
     * same, and the thread converts the document again at its next evaluation. Nothing of what
     * failed stays held, and the other documents and evaluations go on. A conversion's bytes are
     * given back when its thread drops it, after the document is closed, and the text's when the
     * document is closed.
     *
     * <p>There is no limit until one is set. It does not replace the application's own
     * admission of documents, which knows their sizes before they are read: it turns an
     * underestimate of what they convert to into an exception instead of the end of the
     * process. The bytes are those jlens asks of its allocator, as {@link #memorySize()}
     * counts them; the allocator holds somewhat more ({@link NativeMemory}).
     *
     * <p>Before the limit refuses, others make room, in this order:
     * <ul>
     * <li>The thread drops its own conversions that no evaluation uses, those it used the longest
     *     ago first. It makes one again, from the text, when it next evaluates against that
     *     document: a limit with room for the conversions in use alone is slower, and works.
     * <li>The other threads drop some of theirs, each as a call of its own to jlens begins or
     *     ends, and this one waits for that: 50 ms while nothing changes, and a second at most. A
     *     thread that makes no more calls keeps its conversions until it ends, those of closed
     *     documents too, and they count. Have the idle threads of a pool end, or each of them
     *     call jlens once ({@link #memoryHeld()} will do), and a thread that only makes documents
     *     for others to use end once it has.
     * <li>The documents dropped without being closed are looked for: the JVM is asked for a
     *     collection ({@link System#gc}), those it found are freed, and the document or the
     *     conversion is tried once more. After a collection that made no room for it, no other is
     *     asked for during 20 times what it took; while they find no document at all, as in an
     *     application that closes its own, twice as long after each, up to 10 minutes.
     * </ul>
     *
     * <p>The error has the {@linkplain JlensException#token() token} {@code documents}, which
     * tells it from the other limits'.
     *
     * @param bytes the limit, in bytes; 0 removes it
     * @throws IllegalArgumentException when {@code bytes} is negative
     */
    public static void setMemoryLimit(long bytes) {
        if (bytes < 0) throw new IllegalArgumentException("jlens: a negative memory limit");
        Native.documentsLimit(bytes);
        Room.limit = bytes;
    }

    /**
     * The bytes the documents hold now, as their limit counts them ({@link
     * #setMemoryLimit(long)}): their texts and their conversions, with the room conversions
     * under way have set aside, 64 KiB each at most. They are counted whether a limit is set or
     * not.
     *
     * @return the bytes held
     */
    public static long memoryHeld() {
        return Native.documentsHeld();
    }

    /**
     * The documents an evaluation binds to variables: the list the C API reads, and the
     * documents it names, which the caller keeps reachable until the evaluation returns, since
     * the map may lose them meanwhile (0.40 #31).
     */
    record Listed(byte[] bytes, Document[] documents) {}

    /**
     * The list of the documents an evaluation binds to variables, as the C API reads it ({@code
     * documents.rs} in {@code jlens-capi}): their number, then the handle of each and its name,
     * without the leading {@code $}, in UTF-8; and the documents it names.
     *
     * @throws IllegalStateException when a document was closed
     * @throws NullPointerException when a name or a document is {@code null}
     */
    static Listed listed(Map<String, Document> documents) {
        byte[] list = new byte[64];
        Document[] named = new Document[documents.size()];
        int at = 4;
        int count = 0;
        for (Map.Entry<String, Document> entry : documents.entrySet()) {
            String key = entry.getKey();
            byte[] name = Native.utf8(key.startsWith("$") ? key.substring(1) : key);
            Document document = entry.getValue();
            long handle = document.live();
            long end = at + 12L + name.length;
            if (end > list.length) list = Arrays.copyOf(list, Writer.longer(list.length, end));
            I64.set(list, at, handle);
            I32.set(list, at + 8, name.length);
            System.arraycopy(name, 0, list, at + 12, name.length);
            if (count == named.length) named = Arrays.copyOf(named, count * 2 + 1);
            named[count] = document;
            at = (int) end;
            count++;
        }
        I32.set(list, 0, count);
        return new Listed(Arrays.copyOf(list, at), named);
    }

    /**
     * The bytes the document holds in native memory: its text, and its conversion on each OS
     * thread that keeps one. The conversion is the same on every thread, and counted as it was
     * made; this call converts the document on this thread first if it has none, as an evaluation
     * would.
     *
     * <p>The bytes are those jlens asks its allocator for, which rounds each allocation up and
     * keeps freed memory for reuse, so {@link NativeMemory} grows by somewhat more.
     *
     * @return the bytes the document holds
     * @throws IllegalStateException when the document was closed
     * @throws JlensException when this thread's conversion would pass the documents' memory
     *     limit ({@code U1001}), as an evaluation would; the next call converts it again
     */
    public long memorySize() {
        long document = live();
        try {
            return Room.within(() -> Native.documentMemory(document));
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    /** Frees the native document. Closing it again does nothing. */
    @Override
    public void close() {
        closed = true;
        Room.closed(open);
        cleanable.clean();
    }

    long live() {
        if (closed) throw new IllegalStateException("jlens: the document was closed");
        return handle;
    }
}
