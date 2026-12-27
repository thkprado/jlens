package io.github.thkprado.jlens;

import java.util.concurrent.FutureTask;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Checks the limit of the documents' memory (roadmap 0.40 #2) in the new JVM that {@link
 * ThreadsTest#documentsCountAgainstOneLimit} starts, since the limit is the process's and other
 * tests make documents.
 */
final class MemoryLimitProbe {
    private MemoryLimitProbe() {}

    public static void main(String[] args) throws Exception {
        StringBuilder text = new StringBuilder("{\"items\": [");
        for (int i = 0; i < 2_000; i++) {
            if (i > 0) text.append(',');
            text.append("{\"id\": ").append(i).append(", \"name\": \"item ").append(i).append("\"}");
        }
        String json = text.append("]}").toString();

        check(Document.memoryHeld() == 0, "nothing held at the start");
        try (Expression expression = Expression.compile("$count(items)");
                Document first = Document.fromJson(json)) {
            long one = Document.memoryHeld();
            check(one == first.memorySize(), "its text and one conversion: " + one);
            long conversion = one - json.length();

            // No room for another text, though this thread dropped its conversion: it keeps it.
            Document.setMemoryLimit(2L * json.length() - 1);
            check("U1001".equals(code(() -> Document.fromJson(json).close())), "a second document refused");
            check(Document.memoryHeld() == one, "a refused document holds nothing");

            // Room for a conversion on another thread, or for a second document in place of this
            // thread's conversion of the first (0.41 #14), which its next evaluation makes again.
            Document.setMemoryLimit(one + conversion + 100);
            try (Document _ = Document.fromJson(json)) {
                check(Document.memoryHeld() == one + json.length(), "one conversion for another");
            }
            check(((Number) expression.evaluate(first)).intValue() == 2_000, "converted again");
            check(Document.memoryHeld() == one, "its text and one conversion again");
            check(onAnotherThread(expression, first) == null, "a conversion on another thread");
            check(heldComesTo(one), "the thread's conversion given back as it ended");

            // Another thread's conversion is refused, as this one makes no call meanwhile: the
            // evaluation throws. This thread gives its own up if it calls soon enough after that.
            Document.setMemoryLimit(one + 100);
            check("U1001".equals(onAnotherThread(expression, first)), "a conversion refused");
            long held = Document.memoryHeld();
            check(held == one || held == json.length(), "a refused conversion holds nothing");
            check(((Number) expression.evaluate(first)).intValue() == 2_000, "this thread evaluates");
            check(Document.memoryHeld() == one, "its text and one conversion once more");

            // This thread gives its own up to it, at the next call to the library (0.41 #14).
            FutureTask<String> other = new FutureTask<>(() -> code(() -> expression.evaluate(first)));
            Thread thread = Thread.ofPlatform().start(other);
            while (!other.isDone()) NativeMemory.read();
            check(other.get() == null, "a conversion that this thread gives way to");
            thread.join();
            check(heldComesTo(json.length()), "this thread's conversion given up, the other's back");
            check(((Number) expression.evaluate(first)).intValue() == 2_000, "converted once more");

            try {
                Document.setMemoryLimit(-1);
                check(false, "a negative limit refused");
            } catch (IllegalArgumentException expected) {
                // As documented.
            }
            Document.setMemoryLimit(0);
        }
        check(Document.memoryHeld() == 0, "closing gives it all back");
    }

    /**
     * Whether what the documents hold comes to {@code bytes} within a few seconds: a thread's
     * conversion is given back as its OS thread exits, a moment after {@link Thread#join()}.
     */
    private static boolean heldComesTo(long bytes) throws InterruptedException {
        long deadline = System.nanoTime() + 10_000_000_000L;
        while (Document.memoryHeld() != bytes) {
            if (System.nanoTime() > deadline) return false;
            Thread.sleep(10);
        }
        return true;
    }

    /** Evaluates on a platform thread of its own, which drops its conversion when it ends. */
    private static String onAnotherThread(Expression expression, Document document) throws InterruptedException {
        AtomicReference<String> code = new AtomicReference<>();
        Thread thread = Thread.ofPlatform().start(() -> code.set(code(() -> expression.evaluate(document))));
        thread.join();
        return code.get();
    }

    /** The code of the exception {@code action} throws, or {@code null}. */
    private static String code(Runnable action) {
        try {
            action.run();
            return null;
        } catch (JlensException e) {
            return e.code();
        }
    }

    private static void check(boolean condition, String what) {
        if (!condition) {
            System.err.println("failed: " + what + " (held " + Document.memoryHeld() + ")");
            System.exit(1);
        }
    }
}
