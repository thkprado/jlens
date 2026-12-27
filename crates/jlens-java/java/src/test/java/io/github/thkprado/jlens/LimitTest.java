package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertInstanceOf;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import java.util.Map;
import java.util.concurrent.Callable;
import java.util.concurrent.FutureTask;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.Supplier;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

/**
 * What the documents' memory limit refuses while documents dropped without being closed hold the
 * memory (0.41 #14): their Java objects are a few bytes of the heap, which never asks for the
 * collection that would free them.
 */
class LimitTest {
    /** About 100 KB of text, and as much again of a conversion. */
    private static final String TEXT = "[" + "\"some text\",".repeat(8_000) + "1]";

    /** The limit is the process's: removed for the other tests. */
    @AfterEach
    void removeTheLimit() {
        Document.setMemoryLimit(0);
    }

    /** Sets a limit with room for {@code documents} documents of {@link #TEXT} more. */
    private static void limit(int documents) {
        long one;
        try (Document document = Document.fromJson(TEXT)) {
            one = document.memorySize();
        }
        Document.setMemoryLimit(Document.memoryHeld() + one * documents + one / 2);
    }

    /**
     * Waits until the tests before this one hold next to nothing, for a limit of less than they
     * did: a thread that ended gives its conversions back once the system is done with it.
     */
    private static void settled() throws InterruptedException {
        for (int i = 0; i < 500 && Document.memoryHeld() > 1_000; i++) {
            System.gc();
            Thread.sleep(10);
        }
    }

    private static <T> T onAnotherThread(Callable<T> call) throws Exception {
        FutureTask<T> task = new FutureTask<>(call);
        Thread.ofPlatform().start(task);
        return task.get();
    }

    /** With room for one, each takes the last one's, free once the collection ends. */
    @Test
    void theDocumentsDroppedMakeRoomForNewOnes() {
        for (int room : new int[] {1, 4}) {
            limit(room);
            Room.rested();
            for (int i = 0; i < 40; i++) Document.fromJson(TEXT);
            Document.setMemoryLimit(0);
        }
    }

    @Test
    void anInterruptedThreadHasTheDocumentsDroppedMakeRoomToo() {
        limit(4);
        Room.rested();
        boolean interrupted;
        Thread.currentThread().interrupt();
        try {
            for (int i = 0; i < 60; i++) Document.fromJson(TEXT);
        } finally {
            interrupted = Thread.interrupted();
        }
        assertTrue(interrupted);
    }

    @Test
    void theDocumentsDroppedMakeRoomForConversions() throws Exception {
        AtomicInteger calls = new AtomicInteger();
        try (Document kept = Document.fromJson(TEXT);
                Expression count = Expression.compile("$count($)");
                Expression both = Expression.compile("$count($) + $count($other)");
                Expression counted = Expression.compile("$counted($count($))");
                Bindings bindings = Bindings.builder().function("counted", 1, arguments -> {
                    calls.incrementAndGet();
                    return arguments.get(0);
                }).build()) {
            // Each asks for the document's conversion on a thread of its own, which has none.
            for (Callable<Object> conversion : List.<Callable<Object>>of(
                    () -> count.evaluate(kept),
                    () -> both.evaluate(kept, Map.of("other", kept)),
                    () -> counted.evaluate(kept, Map.of(), bindings),
                    kept::memorySize)) {
                limit(3);
                Room.rested();
                for (int i = 0; i < 3; i++) Document.fromJson(TEXT);
                assertInstanceOf(Long.class, onAnotherThread(conversion));
            }
            assertEquals(1, calls.get());
        }
    }

    @Test
    void aRefusalThatNoCollectionHelpsAsksForFew() {
        try (Document kept = Document.fromJson(TEXT)) {
            // Less than any document takes, whatever a collection finds: the first may find those
            // that the tests before this one dropped.
            Document.setMemoryLimit(1);
            Room.rested();
            int before = Room.collections();
            for (int i = 0; i < 200; i++) {
                JlensException e = assertThrows(JlensException.class, () -> Document.fromJson(TEXT));
                assertEquals("U1001", e.code());
                assertEquals("documents", e.token().orElseThrow());
            }
            int asked = Room.collections() - before;
            assertTrue(asked >= 1 && asked <= 10, asked + " collections");
            assertTrue(kept.memorySize() > TEXT.length());
        }
    }

    @Test
    void aCollectionThatFreesTooLittleHasOthersWait() throws InterruptedException {
        settled();
        // The limit is less than the text refused takes, whatever a collection finds.
        Document.setMemoryLimit(TEXT.length() / 2);
        Room.rested();
        int before = Room.collections();
        for (int i = 0; i < 100; i++) {
            Document.fromJson("[1]");
            assertThrows(JlensException.class, () -> Document.fromJson(TEXT));
        }
        int asked = Room.collections() - before;
        assertTrue(asked >= 1 && asked <= 20, asked + " collections");
    }

    @Test
    void anEvaluationThatRanIsNotTheLimitsRefusal() {
        // An error of a host function has its name for a token, here the refusal's.
        JlensException refused = failed(() -> {
            throw assertThrows(JlensException.class, () -> Document.fromJson("[]"));
        });
        assertEquals("documents", refused.token().orElseThrow());
        JlensException nested = failed(() -> {
            List<Object> value = List.of();
            for (int i = 0; i < 1_001; i++) value = List.of(value);
            return value;
        });
        assertEquals("documents", nested.token().orElseThrow());
        assertEquals("U1001", nested.code());
    }

    /** What an evaluation fails with, whose host function, called once, does {@code outcome}. */
    private static JlensException failed(Supplier<Object> outcome) {
        AtomicInteger calls = new AtomicInteger();
        try (Expression expression = Expression.compile("$documents()");
                Bindings bindings = Bindings.builder().function("documents", 0, arguments -> {
                    calls.incrementAndGet();
                    try {
                        return outcome.get();
                    } finally {
                        // Something for a collection to find, were one asked for.
                        Document.setMemoryLimit(0);
                        Document.fromJson("[]");
                        Document.setMemoryLimit(1);
                        Room.rested();
                    }
                }).build()) {
            Document.setMemoryLimit(1);
            JlensException error = assertThrows(JlensException.class,
                    () -> expression.evaluate(null, bindings));
            assertEquals(1, calls.get());
            return error;
        }
    }
}
