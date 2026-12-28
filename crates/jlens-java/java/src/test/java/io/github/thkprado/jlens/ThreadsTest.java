package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.CyclicBarrier;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.Test;

class ThreadsTest {
    /**
     * A buffer call that drops a freed document's conversion lets the garbage collector run
     * meanwhile (roadmap 0.37 #4): made {@code critical}, it held every other thread's safepoint
     * until the conversion was dropped.
     */
    @Test
    void aBufferCallThatSweepsHoldsNoGarbageCollection() throws Exception {
        StringBuilder text = new StringBuilder("[");
        for (int i = 0; i < 5_000_000; i++) text.append(i == 0 ? "" : ",").append("{\"a\":").append(i).append('}');
        text.append(']');
        long buffer = Native.buffer(new byte[] {1});
        Document document = Document.fromJson(text.toString());
        text = null;
        java.util.concurrent.CountDownLatch converted = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.CountDownLatch freed = new java.util.concurrent.CountDownLatch(1);
        java.util.concurrent.CountDownLatch calling = new java.util.concurrent.CountDownLatch(1);
        long[] sweep = new long[1];
        Thread worker = new Thread(() -> {
            try (Expression expression = Expression.compile("$count($)")) {
                assertEquals("5000000", expression.evaluateJson(document));
                converted.countDown();
                freed.await();
                calling.countDown();
                long start = System.nanoTime();
                // The first call since the free drops this thread's conversion.
                Native.bytes(buffer);
                sweep[0] = System.nanoTime() - start;
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
        });
        worker.start();
        converted.await();
        document.close();
        freed.countDown();
        calling.await();
        Thread.sleep(5);
        long start = System.nanoTime();
        System.gc();
        long gc = System.nanoTime() - start;
        worker.join();
        Native.free(buffer);
        org.junit.jupiter.api.Assumptions.assumeTrue(sweep[0] > 80_000_000L,
                "the sweep took " + sweep[0] / 1_000_000 + " ms, too short to tell");
        assertTrue(gc < sweep[0] / 2, "the collection took " + gc / 1_000_000
                + " ms, waiting for a sweep of " + sweep[0] / 1_000_000 + " ms");
    }

    @Test
    void virtualThreadsShareAnExpressionAndADocument() throws Exception {
        StringBuilder text = new StringBuilder("{\"items\":[");
        for (int i = 0; i < 100; i++) text.append(i == 0 ? "" : ",").append("{\"price\":").append(i).append('}');
        text.append("]}");
        try (Expression expression = Expression.compile("$count(items[price > 49])");
                Expression twice = Expression.compile("$ * 2");
                Document document = Document.fromJson(text.toString());
                ExecutorService threads = Executors.newVirtualThreadPerTaskExecutor()) {
            List<Future<Boolean>> results = new ArrayList<>();
            for (int t = 0; t < 1000; t++) {
                int n = t;
                results.add(threads.submit(() ->
                        twice.evaluateJson(Integer.toString(n)).equals(Integer.toString(2 * n))
                                && expression.evaluateJson(document).equals("50")));
            }
            for (Future<Boolean> result : results) assertTrue(result.get());
        }
    }

    /**
     * An evaluation on a thread with a small stack stops with {@code D1011} or succeeds, never
     * crashes the JVM (ADR 0021): the C API grows the stack it runs on as it does natively.
     */
    @Test
    void smallStacks() throws Exception {
        String loop = "($f := function($n) { $n = 0 ? 0 : 1 + $f($n - 1) }; $f(%d))";
        for (long stack : new long[] {128 << 10, 256 << 10, 1 << 20}) {
            for (int depth : new int[] {1_000, 10_000, 100_000}) {
                AtomicReference<String> outcome = new AtomicReference<>();
                Thread thread = new Thread(null, () -> {
                    try (Expression expression = Expression.compile(loop.formatted(depth))) {
                        outcome.set(expression.evaluateJson());
                    } catch (JlensException e) {
                        outcome.set(e.code());
                    } catch (Throwable e) {
                        outcome.set(e.toString());
                    }
                }, "small stack", stack);
                thread.start();
                thread.join();
                String expected = depth > 50_000 ? "D1011" : Integer.toString(depth);
                assertEquals(expected, outcome.get(), "stack " + stack + ", depth " + depth);
            }
        }
    }

    /** Set when {@link FirstLoaded} is initialized. */
    private static final java.util.concurrent.atomic.AtomicBoolean LOADED =
            new java.util.concurrent.atomic.AtomicBoolean();

    /** A class the host function loads, which nothing else loads first. */
    private static final class FirstLoaded {
        static final long VALUE;

        static {
            LOADED.set(true);
            VALUE = 7;
        }

        private FirstLoaded() {}
    }

    /** Evaluates {@code expression} against {@code input} on a thread of {@code stack} bytes. */
    private static String onThread(long stack, String expression, Object input, Bindings bindings)
            throws InterruptedException {
        AtomicReference<String> outcome = new AtomicReference<>();
        Thread thread = new Thread(null, () -> {
            try (Expression compiled = Expression.compile(expression)) {
                outcome.set(String.valueOf(compiled.evaluate(input, bindings)));
            } catch (JlensException e) {
                outcome.set(e.code() + (e.getMessage().contains("stack") ? " stack" : ""));
            } catch (Throwable e) {
                outcome.set(e.toString());
            }
        }, "small stack", stack);
        thread.start();
        thread.join();
        return outcome.get();
    }

    /**
     * Java runs only on the stack the JVM knows of (0.40 #38). Where too little of it is left, the
     * C API ran a host function, or the reader of a Java input, on a stack segment of its own: the
     * JVM threw {@code StackOverflowError} where it calls into Java itself, such as for a class
     * loaded for the first time, and ended the process when that was the first call of a host
     * function; a Java recursion there was a fatal error. Now such calls are refused. And on
     * Windows, a call back from a fresh thread ended the JVM with an access violation now and
     * then, as the JVM wrote below the part of the stack committed: the C API commits it first.
     */
    @Test
    void javaNeverRunsOnAStackTheJvmDoesNotKnow() throws Exception {
        try (Bindings bindings = Bindings.builder()
                .function("load", "<:n>", args -> FirstLoaded.VALUE)
                .build()) {
            assertEquals("U1001 stack", onThread(128 << 10, "$load()", null, bindings));
            assertFalse(LOADED.get());
            String deep = "($f := function($n) { $n = 0 ? $load() : 1 + $f($n - 1) }; $f(%d))";
            // About 4 KiB of stack for each level the function recurses.
            assertEquals("U1001 stack", onThread(1 << 20, deep.formatted(600), null, bindings));
            assertFalse(LOADED.get());
            assertEquals("17", onThread(1 << 20, deep.formatted(10), null, bindings));
            assertTrue(LOADED.get());
            // Some of such threads crashed, more once the JIT compiled the calls: 300 of them,
            // as 30 no longer met it. Among 300, mimalloc 3.3.2 also ended the JVM at a thread's
            // first allocation, on Windows, in every run (0.40 #39).
            for (int i = 0; i < 300; i++) {
                assertEquals("17", onThread(1 << 20, deep.formatted(10), null, bindings));
            }
        }
        // The reader of a Java input is refused the same way, with U1004: SourceTest.
    }

    /**
     * The package's own JSON and reads, 1,000 levels deep, on a thread of 128 KiB: read and
     * written without recursion, as values are (roadmap 0.37 #4).
     */
    @Test
    void deepJsonAndReadsOnASmallStack() throws Exception {
        int depth = 1_000;
        String array = "[".repeat(depth) + "]".repeat(depth);
        String object = "{\"a\":".repeat(depth) + "true" + "}".repeat(depth);
        // A document cut by a read, as deep as the C API takes one.
        int steps = 100;
        String path = "a" + ".a".repeat(steps - 1);
        String nested = "{\"a\":".repeat(steps) + "true" + "}".repeat(steps);
        AtomicReference<Throwable> failure = new AtomicReference<>();
        Thread thread = new Thread(null, () -> {
            try {
                assertEquals(array, Json.write(Json.parse(array)));
                assertEquals(object, Json.write(Json.parse(object)));
                assertEquals(java.util.Set.of("e"),
                        Json.members("{\"e\":" + array + "}").keySet());
                Read read = Read.fromJson(object);
                assertEquals(object, read.toJson());
                // Compared field by field (0.39 #47), down to the last level.
                assertFalse(read.equals(Read.fromJson("{\"a\":".repeat(depth) + "{}" + "}".repeat(depth))));
                // The analysis of an expression stops short of such depths; reads made by hand.
                Reads reads = Reads.fromJson("{\"input\":" + object + ",\"bindings\":{\"b\":" + object + "}}");
                Reads again = Reads.fromJson(reads.toJson());
                assertEquals(reads, again);
                assertEquals(reads.hashCode(), again.hashCode());
                assertFalse(reads.equals(Reads.fromJson("{\"input\":" + nested + ",\"bindings\":{}}")));
                assertTrue(reads.toString().length() > depth);
                try (Expression expression = Expression.compile(path);
                        Document document = Document.fromJson(nested, Read.fromJson(nested))) {
                    assertEquals("true", expression.evaluateJson(document));
                }
            } catch (Throwable e) {
                failure.set(e);
            }
        }, "small stack", 128 << 10);
        thread.start();
        thread.join();
        if (failure.get() != null) throw new AssertionError(failure.get());
    }

    /**
     * Without {@code --enable-native-access}, Java prints a warning at the package's first
     * native call, which the installation section of the Java chapter shows; with it, nothing.
     */
    @Test
    void nativeAccessWarning() throws Exception {
        assertTrue(stderr(NativeAccessProbe.class).contains("WARNING: A restricted method"), "warned without the flag");
        assertFalse(stderr(NativeAccessProbe.class, "--enable-native-access=ALL-UNNAMED").contains("WARNING"),
                "quiet with it");
    }

    /**
     * The library loaded on a thread that ends, then used on new threads. mimalloc 3.3.2 crashed
     * there on glibc, at the third thread (roadmap 0.25 #11). In a new JVM, since this one has
     * the library loaded already.
     */
    @Test
    void loadedOnAThreadThatEnds() throws Exception {
        stderr(EndedThreadProbe.class, "--enable-native-access=ALL-UNNAMED");
    }

    /** A reply whose copy fails frees its buffer all the same (roadmap 0.37 #4). */
    @Test
    void aReplyThatCannotBeCopiedIsFreed() throws Exception {
        stderr(ReplyFreedProbe.class, "--enable-native-access=ALL-UNNAMED", "-Xmx16m");
    }

    /** The native memory a small document holds, in a JVM of its own (roadmap 0.40 #21). */
    @Test
    void nativeMemoryFollowsWhatIsHeld() throws Exception {
        stderr(NativeMemoryProbe.class, "--enable-native-access=ALL-UNNAMED");
    }

    /**
     * Linux's large pages, for which the library asks when the application says so, by
     * mimalloc's own variable (roadmap 0.41 #5).
     */
    @Test
    void largePagesAreTheApplicationsChoice() throws Exception {
        stderr(Map.of("MIMALLOC_ALLOW_THP", "1"), List.of(NativeMemoryProbe.class.getName(), "large"),
                "--enable-native-access=ALL-UNNAMED");
    }

    /**
     * The documents' texts and conversions count against one limit for the process, in a JVM
     * of its own (roadmap 0.40 #2).
     */
    @Test
    void documentsCountAgainstOneLimit() throws Exception {
        stderr(MemoryLimitProbe.class, "--enable-native-access=ALL-UNNAMED");
    }

    private static String stderr(Class<?> probe, String... flags) throws IOException, InterruptedException {
        return stderr(Map.of(), List.of(probe.getName()), flags);
    }

    /** Runs a class and its arguments in a new JVM; what it wrote to its standard error. */
    private static String stderr(Map<String, String> environment, List<String> probe, String... flags)
            throws IOException, InterruptedException {
        List<String> command = new ArrayList<>();
        command.add(ProcessHandle.current().info().command().orElseThrow());
        command.addAll(List.of(flags));
        command.add("-cp");
        command.add(System.getProperty("jlens.test.classes") + File.pathSeparator
                + System.getProperty("jlens.test.testClasses"));
        command.addAll(probe);
        ProcessBuilder builder = new ProcessBuilder(command).redirectOutput(ProcessBuilder.Redirect.DISCARD);
        // mimalloc's options from the environment would change what the probes measure.
        builder.environment().keySet().removeIf(name -> name.startsWith("MIMALLOC_"));
        builder.environment().putAll(environment);
        Process process = builder.start();
        String stderr = new String(process.getErrorStream().readAllBytes(), StandardCharsets.UTF_8);
        assertEquals(0, process.waitFor(), stderr);
        return stderr;
    }

    @Test
    void threadsReadRepliesOfEverySizeEachFromItsOwnScratchBuffer() throws Exception {
        // Roadmap 0.40 #49: a reply is written in its thread's scratch buffer, which grows to
        // it, or comes in a buffer of its own past what a thread keeps: the sizes on both
        // sides of each, for each kind of input, on threads that share the expression and
        // the documents.
        int threads = 8;
        int[] sizes = {1, 3_000, 5_000, 20_000, 70_000};
        try (Expression pad = Expression.compile("$pad('', n, 'x')");
                ExecutorService executor = Executors.newFixedThreadPool(threads)) {
            List<Document> documents = new ArrayList<>();
            for (int size : sizes) documents.add(Document.fromJson("{\"n\":" + size + "}"));
            List<Future<Integer>> tasks = new ArrayList<>();
            for (int t = 0; t < threads; t++) {
                int seed = t;
                tasks.add(executor.submit(() -> {
                    Random random = new Random(seed);
                    for (int round = 0; round < 300; round++) {
                        int which = random.nextInt(sizes.length);
                        String expected = "x".repeat(sizes[which]);
                        assertEquals(expected, pad.evaluate(documents.get(which)));
                        assertEquals(expected, pad.evaluate(Map.of("n", sizes[which])));
                        assertEquals(expected,
                                pad.evaluateFromJson("{\"n\":" + sizes[which] + "}"));
                    }
                    return 0;
                }));
            }
            for (Future<Integer> task : tasks) task.get();
            for (Document document : documents) document.close();
        }
    }

    @Test
    void threadsEvaluateInputsOfEverySizeEachFromItsOwnScratchBuffer() throws Exception {
        // Roadmap 0.40 #48: JSON text and the levels of Java objects go in the evaluation's
        // scratch buffer, one a thread at a time, or in a buffer of their own past what it
        // holds: the sizes on both sides of each, on threads that share the expression.
        int threads = 8;
        int[] counts = {1, 150, 400, 2_500, 9_000};
        try (Expression sum = Expression.compile("$sum(items.n)");
                ExecutorService executor = Executors.newFixedThreadPool(threads)) {
            List<Future<Integer>> tasks = new ArrayList<>();
            for (int t = 0; t < threads; t++) {
                int seed = t;
                tasks.add(executor.submit(() -> {
                    Random random = new Random(seed);
                    for (int round = 0; round < 200; round++) {
                        int count = counts[random.nextInt(counts.length)];
                        List<Object> items = new ArrayList<>(count);
                        StringBuilder text = new StringBuilder("{\"items\":[");
                        for (int n = 0; n < count; n++) {
                            items.add(Map.of("n", n));
                            text.append(n == 0 ? "" : ",").append("{\"n\":").append(n).append('}');
                        }
                        long expected = (long) count * (count - 1) / 2;
                        assertEquals(expected, sum.evaluate(Map.of("items", items)));
                        assertEquals(expected, sum.evaluateFromJson(text.append("]}").toString()));
                    }
                    return 0;
                }));
            }
            for (Future<Integer> task : tasks) task.get();
        }
    }

    @Test
    void threadsOfOneSlotThatEvaluateAtOnceKeepAScratchBufferEach() throws Exception {
        // Roadmap 0.40 #50: the scratch buffers are kept in slots, by the thread's number, and
        // two threads of a slot that evaluated at once kept making a buffer that the other's
        // release freed, three locks of the table of buffers each time and seven more for a
        // reply of 5 KiB, which the new buffer was too small for: on the M1 four such threads
        // took 1.8 times what they take on slots of their own. A slot now keeps a buffer for
        // each of four threads: they make one each at most, and each grows once to its reply.
        int threads = Native.PLACES;
        int evaluations = 20_000;
        String note = "n".repeat(5_000);
        try (Expression rule = Expression.compile("flag ? 1 : note");
                Document document = Document.fromJson("{\"flag\":false,\"note\":\"" + note + "\"}")) {
            AtomicReference<Throwable> failed = new AtomicReference<>();
            CyclicBarrier together = new CyclicBarrier(threads);
            Runnable work = () -> {
                try {
                    together.await(60, TimeUnit.SECONDS);
                    for (int n = 0; n < evaluations; n++) assertEquals(note, rule.evaluate(document));
                } catch (Throwable e) {
                    failed.compareAndSet(null, e);
                }
            };
            // A thread's number is given when it is made: those that fall on the first's slot.
            List<Thread> list = new ArrayList<>();
            while (list.size() < threads) {
                Thread thread = Thread.ofPlatform().unstarted(work);
                if (list.isEmpty()
                        || (thread.threadId() - list.getFirst().threadId()) % Native.SLOTS == 0) {
                    list.add(thread);
                }
            }
            long before = Native.scratchesMade();
            for (Thread thread : list) thread.start();
            for (Thread thread : list) thread.join();
            if (failed.get() != null) throw new AssertionError(failed.get());
            long made = Native.scratchesMade() - before;
            assertTrue(made <= 2 * threads, made + " scratch buffers made by " + threads
                    + " threads in " + threads * evaluations + " evaluations");
        }
    }

    @Test
    void aThreadWhoseSlotIsInALongEvaluationMakesOneScratchBufferAtMost() throws Exception {
        // Roadmap 0.40 #50: while a thread's evaluation waits in a host function, with its
        // slot's buffer, another thread of the slot evaluates with one from the slot's other
        // places, or makes it once; both stay in the slot afterwards.
        CountDownLatch entered = new CountDownLatch(1);
        CountDownLatch leave = new CountDownLatch(1);
        try (Bindings bindings = Bindings.builder().function("wait", 0, args -> {
                    entered.countDown();
                    try {
                        leave.await();
                    } catch (InterruptedException e) {
                        throw new IllegalStateException(e);
                    }
                    return 1;
                }).build();
                Expression waits = Expression.compile("$wait()");
                Expression sum = Expression.compile("1 + 1")) {
            AtomicReference<Throwable> failed = new AtomicReference<>();
            long[] made = new long[3];
            Thread first = Thread.ofPlatform().unstarted(() -> {
                try {
                    assertEquals(1L, waits.evaluate(null, bindings));
                } catch (Throwable e) {
                    failed.compareAndSet(null, e);
                }
            });
            Runnable evaluations = () -> {
                try {
                    assertTrue(entered.await(60, TimeUnit.SECONDS), "the first thread's call");
                    long before = Native.scratchesMade();
                    assertEquals(2L, sum.evaluate());
                    made[0] = Native.scratchesMade() - before;
                    for (int n = 0; n < 100; n++) assertEquals(2L, sum.evaluate());
                    made[1] = Native.scratchesMade() - before;
                    leave.countDown();
                    first.join();
                    for (int n = 0; n < 100; n++) assertEquals(2L, sum.evaluate());
                    made[2] = Native.scratchesMade() - before;
                } catch (Throwable e) {
                    failed.compareAndSet(null, e);
                } finally {
                    leave.countDown();
                }
            };
            Thread second;
            do {
                second = Thread.ofPlatform().unstarted(evaluations);
            } while ((second.threadId() - first.threadId()) % Native.SLOTS != 0);
            first.start();
            second.start();
            second.join();
            first.join();
            if (failed.get() != null) throw new AssertionError(failed.get());
            assertTrue(made[0] <= 1, "made at first: " + made[0]);
            assertEquals(made[0], made[1], "the buffer stays in the slot");
            assertEquals(made[0], made[2], "and after the first thread's evaluation");
        }
    }

    @Test
    void anEvaluationInsideAHostFunctionKeepsAScratchBufferToo() throws Exception {
        // Roadmap 0.40 #50: the outer evaluation has its thread's slot's buffer, so the one
        // inside made a buffer and the outer's release freed it, three locks an outer
        // evaluation (0.40 #48 left them). The slot keeps both.
        try (Expression inner = Expression.compile("1 + 1");
                Bindings bindings = Bindings.builder()
                        .function("inner", 0, args -> inner.evaluate()).build();
                Expression outer = Expression.compile("$inner() + 1");
                ExecutorService executor = Executors.newSingleThreadExecutor()) {
            executor.submit(() -> {
                assertEquals(3L, outer.evaluate(null, bindings));
                long before = Native.scratchesMade();
                for (int n = 0; n < 1_000; n++) assertEquals(3L, outer.evaluate(null, bindings));
                assertEquals(before, Native.scratchesMade());
                return null;
            }).get();
        }
    }

    @Test
    void moreThreadsThanSlotsEachReadTheirOwnReply() throws Exception {
        // Roadmap 0.40 #50: a pool of 200 threads, several a slot of scratch buffers, and
        // virtual threads, one a task, which fall on any slot: each evaluation reads its own
        // text and its own reply, whichever buffer it found or made.
        try (Expression echo = Expression.compile("$")) {
            for (boolean virtual : new boolean[] {false, true}) {
                try (ExecutorService executor = virtual
                        ? Executors.newVirtualThreadPerTaskExecutor()
                        : Executors.newFixedThreadPool(200)) {
                    List<Future<Integer>> tasks = new ArrayList<>();
                    for (int k = 0; k < 2_000; k++) {
                        int task = k;
                        tasks.add(executor.submit(() -> {
                            for (int n = 0; n < 20; n++) {
                                // A text of its own length, 5 KiB now and then.
                                String text = "\"" + task + "-" + n
                                        + "x".repeat((task + n) % 50 == 0 ? 5_000 : task % 300) + "\"";
                                assertEquals(text, echo.evaluateJson(text));
                                assertEquals(text.length() - 2L,
                                        length(echo.evaluateFromJson(text)));
                            }
                            return 0;
                        }));
                    }
                    for (Future<Integer> task : tasks) task.get();
                }
            }
        }
    }

    private static long length(Object text) {
        return ((String) text).length();
    }
}
