package io.github.thkprado.jlens;

import java.lang.ref.ReferenceQueue;
import java.lang.ref.WeakReference;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.function.Supplier;

/**
 * Makes room under the documents' memory limit ({@link Document#setMemoryLimit(long)}), by having
 * the JVM collect the documents dropped without being closed (0.41 #14), once the threads'
 * conversions have made none: the C API has them do so before it refuses ({@code documents.rs}).
 *
 * <p>A document's object is a few bytes of the heap over what may be hundreds of megabytes of
 * native memory: the heap never fills up for its sake, so nothing asks for the collection that
 * would free it, and the limit would refuse every new document for the sake of those that no one
 * can reach. So what the limit refuses asks for a collection and is tried again, once, as the JDK
 * does for its direct buffers. The documents it found are freed here, at once: the {@link
 * java.lang.ref.Cleaner}'s thread frees the others some time after they are found, and tells no
 * one when it is done.
 *
 * <p>An application that closes its documents, and has the limit refuse those there is no room
 * for, gains nothing from a collection, which stops all its threads. So after one that found no
 * document, none is asked for during {@link #REST} times what it took, and twice as long after
 * each such one that follows it, up to {@link #LONGEST}. After one that found some, but too few
 * for anything that the limit had refused, the wait is {@link #REST} times what it took and does
 * not grow: an application that drops documents needs the next one.
 */
final class Room {
    /** How many times what a collection took no other is asked for, when it made no room. */
    private static final int REST = 20;
    /** The longest time during which none is asked for, in nanoseconds. */
    private static final long LONGEST = TimeUnit.MINUTES.toNanos(10);

    /** The documents' memory limit as last set, 0 for none. */
    static volatile long limit;

    /** The documents open, and those dropped that no collection found yet. */
    private static final Set<Open> OPEN = ConcurrentHashMap.newKeySet();
    /** Those that one did, which leave {@link #OPEN} when the next document is made. */
    private static final ReferenceQueue<Document> CLEARED = new ReferenceQueue<>();

    /** The collections asked for. */
    private static volatile int collections;
    // Written with the class's lock:
    /** What the last collection took, in nanoseconds. */
    private static long took;
    /** Whether it found documents. */
    private static boolean found;
    /** Whether anything that the limit had refused was given since. */
    private static boolean served;
    /** The rest after it when it found none, in nanoseconds. */
    private static long rest;
    /** The time from which one may be asked for, as {@link System#nanoTime} tells it. */
    private static long next = System.nanoTime();

    private Room() {}

    /** An open document, weakly: the collection that finds it dropped clears this itself. */
    static final class Open extends WeakReference<Document> {
        private final long handle;

        private Open(Document document, long handle) {
            super(document, CLEARED);
            this.handle = handle;
        }

        /** Of the handle, one document's alone; the JVM's own takes longer to make. */
        @Override
        public int hashCode() {
            return Long.hashCode(handle);
        }
    }

    /** Has {@code document}, of {@code handle}, found by {@link #collect} once it is dropped. */
    static Open opened(Document document, long handle) {
        for (Object cleared; (cleared = CLEARED.poll()) != null; ) OPEN.remove(cleared);
        Open open = new Open(document, handle);
        OPEN.add(open);
        return open;
    }

    /** Forgets a document that is closed. */
    static void closed(Open document) {
        OPEN.remove(document);
    }

    /**
     * What {@code call}, which makes a document or converts one, returns; called again, once, when
     * the limit refused it and there may be room since.
     */
    static <T> T within(Supplier<T> call) {
        for (boolean again = false; ; again = true) {
            try {
                T result = call.get();
                if (again) served(true);
                return result;
            } catch (JlensException e) {
                if (!made(e, again)) throw e;
            }
        }
    }

    /**
     * Whether {@code error} is the refusal of the documents' limit, and a collection asked for
     * since freed documents: what was refused is then asked for {@code again}, once, and {@link
     * #served} told what came of it, here when it failed.
     */
    static boolean made(JlensException error, boolean again) {
        boolean refused = error.ofDocumentsLimit();
        if (again) served(!refused);
        if (again || !refused) return false;
        int before = collections;
        synchronized (Room.class) {
            // One collection serves the threads that were refused before it ended.
            if (collections != before) return found;
            long start = System.nanoTime();
            if (start - next < 0) return false;
            long dropped = Native.documentsDropped();
            collect();
            found = Native.documentsDropped() != dropped;
            long end = System.nanoTime();
            took = end - start;
            served = false;
            rest = found ? 0 : Math.min(Math.max(REST * took, 2 * rest), LONGEST);
            next = end + rest;
            collections++;
            return found;
        }
    }

    /**
     * Tells whether what the limit had refused was {@code given}, asked for again after a
     * collection.
     */
    static void served(boolean given) {
        synchronized (Room.class) {
            served |= given;
            next = System.nanoTime() + (served ? 0 : REST * took);
        }
    }

    /** Has the JVM collect, and frees the documents it found. */
    private static void collect() {
        WeakReference<Object> canary = new WeakReference<>(new Object());
        // Twice when the first only waited for a collection already under way, which looks for
        // nothing dropped since it began (`-XX:+ExplicitGCInvokesConcurrent`). An application may
        // have the JVM ignore both (`-XX:+DisableExplicitGC`).
        for (int i = 0; i < 2 && !canary.refersTo(null); i++) System.gc();
        for (Open document : OPEN) {
            if (document.refersTo(null)) {
                Native.documentDropped(document.handle);
                OPEN.remove(document);
            }
        }
    }

    /** The collections asked for, for the tests. */
    static int collections() {
        return collections;
    }

    /** Lets a collection be asked for at once, for the tests. */
    static void rested() {
        synchronized (Room.class) {
            rest = 0;
            next = System.nanoTime();
        }
    }
}
