package io.github.thkprado.jlens;

/**
 * Converts a small document in the new JVM that {@link ThreadsTest#nativeMemoryFollowsWhatIsHeld}
 * starts, where no other test's memory is counted, and checks that {@link NativeMemory} reads
 * far less than one of mimalloc's own arenas. Where the system overcommits (Linux, macOS),
 * mimalloc commits each arena whole when it reserves it, 1 GiB by default; the library is built
 * with arenas of 64 MiB there (roadmap 0.40 #21).
 */
final class NativeMemoryProbe {
    private NativeMemoryProbe() {}

    public static void main(String[] args) {
        StringBuilder text = new StringBuilder("[");
        for (int i = 0; i < 1_000; i++) text.append("{\"id\":").append(i).append("},");
        text.append("{}]");
        try (Document document = Document.fromJson(text.toString())) {
            long held = document.memorySize();
            NativeMemory memory = NativeMemory.read();
            if (memory.current() < held || memory.peak() >= 256L << 20) {
                System.err.println("held " + held + ", " + memory);
                System.exit(1);
            }
        }
    }
}
