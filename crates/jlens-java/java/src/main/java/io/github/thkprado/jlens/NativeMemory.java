package io.github.thkprado.jlens;

/**
 * The native memory jlens holds in the process: what its allocator, mimalloc, has committed
 * from the operating system. The JVM does not see it: not the heap's limit ({@code -Xmx}), not
 * {@code MaxDirectMemorySize}, not its native memory tracking. A container's memory limit and the
 * process's resident size count it.
 *
 * {@snippet :
 * NativeMemory memory = NativeMemory.read();
 * long held = memory.current();
 * }
 *
 * <p>Memory that jlens has freed and the allocator keeps for its next allocations still counts.
 * On Linux and macOS it is the allocator's count of the memory it has made writable, which the
 * kernel backs page by page as it is written, so the resident size may be less; it makes
 * memory writable an arena at a time, so the count grows in steps of 64 MiB, larger past eight
 * arenas, and each thread that evaluates takes 32 MiB of them at least, however little it writes
 * there. On Windows the allocator commits memory a region of 32 MiB at a time, so the count
 * starts at 32 MiB and grows in such steps; a region it frees leaves the count at once, while
 * the system gets it back when the allocator next returns memory, so after threads end or
 * documents close the process may hold more than {@code current} for a while. Reading it costs
 * no evaluation anything: the allocator counts when it asks the operating system for memory,
 * not at each allocation.
 *
 * @param current the bytes held now
 * @param peak the most bytes held since the library was loaded
 */
public record NativeMemory(long current, long peak) {
    /**
     * Reads the allocator's counters.
     *
     * @return the native memory held now, and at most
     */
    public static NativeMemory read() {
        long current = Native.nativeMemory();
        // Read after, as the peak only grows; the allocator raises it just after the count, so a
        // thread that takes memory meanwhile may leave it behind.
        return new NativeMemory(current, Math.max(current, Native.nativeMemoryPeak()));
    }
}
