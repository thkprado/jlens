package io.github.thkprado.jlens;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

/**
 * Converts a small document in the new JVM that {@link ThreadsTest#nativeMemoryFollowsWhatIsHeld}
 * starts, where no other test's memory is counted, and checks that {@link NativeMemory} reads
 * little. mimalloc 2 counted an arena whole when it reserved it where the system overcommits
 * (Linux, macOS), 64 MiB or more, and 32 MiB at a time on Windows; mimalloc 3.7 counts what it
 * hands out (roadmap 0.41 #5).
 *
 * <p>It checks too that the library asks Linux for no large pages, which mimalloc 3.7 does for
 * all its memory, unless the environment has {@code MIMALLOC_ALLOW_THP=1}: with an argument, the
 * probe checks that it asks then, where the system gives them.
 */
final class NativeMemoryProbe {
    private NativeMemoryProbe() {}

    /** The least that mimalloc reserves at a time. */
    private static final long ARENA = 32L << 20;

    public static void main(String[] args) throws IOException {
        long before = largePagesAsked();
        StringBuilder text = new StringBuilder("[");
        for (int i = 0; i < 1_000; i++) text.append("{\"id\":").append(i).append("},");
        text.append("{}]");
        try (Document document = Document.fromJson(text.toString())) {
            long held = document.memorySize();
            NativeMemory memory = NativeMemory.read();
            if (memory.current() < held || memory.peak() >= 32L << 20) {
                System.err.println("held " + held + ", " + memory);
                System.exit(1);
            }
            long asked = largePagesAsked() - before;
            if (args.length == 0 ? asked >= ARENA : asked < ARENA && largePagesGiven()) {
                System.err.println("large pages asked for " + asked + " bytes");
                System.exit(1);
            }
        }
    }

    /** How many bytes of the process's memory Linux was asked to back by large pages. */
    private static long largePagesAsked() throws IOException {
        Path maps = Path.of("/proc/self/smaps");
        if (!Files.isReadable(maps)) return 0;
        long asked = 0;
        long size = 0;
        for (String line : Files.readAllLines(maps, StandardCharsets.ISO_8859_1)) {
            String[] words = line.split(" +");
            if (words[0].equals("Size:")) size = Long.parseLong(words[1]) << 10;
            if (words[0].equals("VmFlags:") && Arrays.asList(words).contains("hg")) asked += size;
        }
        return asked;
    }

    /** Whether the system gives large pages to a process that asks for them. */
    private static boolean largePagesGiven() throws IOException {
        Path setting = Path.of("/sys/kernel/mm/transparent_hugepage/enabled");
        return Files.isReadable(setting) && !Files.readString(setting).contains("[never]");
    }
}
