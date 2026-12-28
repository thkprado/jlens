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
 * <p>The count starts at a few MiB as the library loads and follows what jlens holds, by regions
 * of 64 KiB. Memory that jlens has freed and the allocator keeps for its next allocations still
 * counts. The allocator gives it back to the operating system from four seconds after it was
 * freed, as threads convert documents, evaluate against them or build results; a process that
 * does none of these any more, or evaluates small JSON texts alone, keeps it. On Linux and macOS
 * the kernel backs the memory page by page as it is written, so the resident size may be less.
 * The count costs the evaluations nothing, as the allocator counts when it asks the operating
 * system for memory and not at each allocation; a reading takes some 0.15 ms.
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
