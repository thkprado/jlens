package io.github.thkprado.jlens;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Evaluates one expression, in the JVMs that {@link ThreadsTest#nativeAccessWarning} and
 * {@link LoaderTest} start. Given the argument {@code alphabet}, it first moves the temporary
 * directory to one whose name no code page of Windows's has whole, which a command line, in that
 * code page too, would not carry. Given {@code interrupted}, it evaluates on a thread that was
 * interrupted, which stays so.
 */
final class NativeAccessProbe {
    private NativeAccessProbe() {}

    public static void main(String[] args) throws IOException {
        if (args.length > 0 && args[0].equals("alphabet")) {
            Path temporary = Path.of(System.getProperty("java.io.tmpdir"), "\u0141ukasz \u65E5\u672C");
            System.setProperty("java.io.tmpdir", Files.createDirectories(temporary).toString());
        }
        boolean interrupted = args.length > 0 && args[0].equals("interrupted");
        if (interrupted) Thread.currentThread().interrupt();
        try (Expression expression = Expression.compile("1 + 1")) {
            if (!"2".equals(expression.evaluateJson())) System.exit(1);
        }
        if (Thread.interrupted() != interrupted) System.exit(2);
    }
}
