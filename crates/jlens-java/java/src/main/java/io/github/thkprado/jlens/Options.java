package io.github.thkprado.jlens;

import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.time.Duration;
import java.time.Instant;
import java.util.Iterator;
import java.util.Map;
import java.util.StringJoiner;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicLong;

/**
 * The options of an evaluation: its limits, the clock and the seed. A component left
 * {@code null} keeps its default. Build them with {@link #builder()}:
 *
 * {@snippet :
 * Options options = Options.builder().timeout(Duration.ofSeconds(1)).maxSteps(1_000_000).build();
 * }
 *
 * @param timeout how long the evaluation may run before it fails with {@code D1012}
 * @param maxDepth how deep the evaluation may nest before it fails with {@code D1011}
 *     (50,000 by default)
 * @param maxSteps how many steps the evaluation may take before it fails with {@code U1006}
 * @param maxStringLength the longest string the evaluation may build ({@code U1001})
 * @param maxArrayLength the longest array the evaluation may build ({@code U1001})
 * @param maxResultSize the largest result, in bytes of JSON text ({@code U1001})
 * @param maxBacktrackStack the most entries the backtrack stack of a regular expression's match
 *     may hold ({@code U1001}; 7,864,320 by default, about five a character for
 *     {@code ^(a|b)*$})
 * @param now the time {@code $now()} and {@code $millis()} return, the clock's by default,
 *     within 8.64e15 ms of 1970, as a JavaScript date
 * @param seed the seed of {@code $random()} and {@code $shuffle()}, random by default
 */
public record Options(
        Duration timeout,
        Integer maxDepth,
        Long maxSteps,
        Integer maxStringLength,
        Integer maxArrayLength,
        Integer maxResultSize,
        Integer maxBacktrackStack,
        Instant now,
        Long seed) {

    /** The range of a JavaScript date: 100,000,000 days on either side of 1970. */
    private static final Instant EARLIEST = Instant.ofEpochMilli(-8_640_000_000_000_000L);
    private static final Instant LATEST = Instant.ofEpochMilli(8_640_000_000_000_000L);

    /** The defaults: every component {@code null}. */
    public static final Options DEFAULTS = new Options(null, null, null, null, null, null, null, null, null);

    /** Checks that no limit is negative, and that {@code now} is a JavaScript date. */
    public Options {
        if (timeout != null && timeout.isNegative()) throw negative("timeout");
        if (maxDepth != null && maxDepth < 0) throw negative("maxDepth");
        if (maxSteps != null && maxSteps < 0) throw negative("maxSteps");
        if (maxStringLength != null && maxStringLength < 0) throw negative("maxStringLength");
        if (maxArrayLength != null && maxArrayLength < 0) throw negative("maxArrayLength");
        if (maxResultSize != null && maxResultSize < 0) throw negative("maxResultSize");
        if (maxBacktrackStack != null && maxBacktrackStack < 0) throw negative("maxBacktrackStack");
        if (now != null && (now.isBefore(EARLIEST) || now.isAfter(LATEST))) {
            // toEpochMilli failed at the first evaluation, or the core read a time no date has
            // (0.38 #7).
            throw new IllegalArgumentException("now must lie within 8.64e15 ms of 1970, as a"
                    + " JavaScript date does: " + now);
        }
    }

    private static IllegalArgumentException negative(String name) {
        return new IllegalArgumentException(name + " must not be negative");
    }

    /** {@return a builder starting from the defaults} */
    public static Builder builder() {
        return new Builder(DEFAULTS);
    }

    /** {@return a builder starting from these options} */
    public Builder toBuilder() {
        return new Builder(this);
    }

    /** The options as the C API reads them: JSON text with the WebAssembly package's names. */
    String toJson() {
        StringJoiner json = new StringJoiner(",", "{", "}");
        if (timeout != null) {
            json.add("\"timeout\":" + (timeout.getSeconds() * 1000.0 + timeout.getNano() / 1e6));
        }
        if (maxDepth != null) json.add("\"maxDepth\":" + maxDepth);
        if (maxSteps != null) json.add("\"maxSteps\":" + maxSteps);
        if (maxStringLength != null) json.add("\"maxStringLength\":" + maxStringLength);
        if (maxArrayLength != null) json.add("\"maxArrayLength\":" + maxArrayLength);
        if (maxResultSize != null) json.add("\"maxResultSize\":" + maxResultSize);
        if (maxBacktrackStack != null) json.add("\"maxBacktrackStack\":" + maxBacktrackStack);
        if (now != null) json.add("\"now\":" + now.toEpochMilli());
        if (seed != null) json.add("\"seed\":" + Long.toUnsignedString(seed));
        return json.toString();
    }

    /**
     * The most options kept as native objects. Options are usually a handful of constants, so
     * each is made once. Past this count, as when {@code now} changes with each evaluation, the
     * options not used since the last look are let go, so that those used again stay (roadmap
     * 0.37 #4).
     */
    private static final int KEPT = 64;

    private static final ConcurrentHashMap<Options, Kept> NATIVE = new ConcurrentHashMap<>();
    private static final AtomicLong MADE = new AtomicLong();

    /**
     * A native object of options, freed by the {@link Native#CLEANER} once neither {@link
     * #NATIVE} nor an evaluation holds it, so that letting it go never frees it during an
     * evaluation on another thread.
     */
    private static final class Kept {
        final long handle;
        final Cleaner.Cleanable cleanable;
        /**
         * Whether it was used again since it was made or since the last look for options to let
         * go: options used once, such as a {@code now} per call, are let go first.
         */
        volatile boolean used;

        Kept(long handle) {
            this.handle = handle;
            this.cleanable = Native.CLEANER.register(this, new Free(handle));
        }
    }

    /** Frees native options; never refers to the {@link Kept}. */
    private record Free(long handle) implements Runnable {
        @Override
        public void run() {
            Native.optionsFree(handle);
        }
    }

    /** The number of native objects of options made so far, for the tests. */
    static long made() {
        return MADE.get();
    }

    /**
     * Runs {@code evaluation} with the handle of these options' native object, 0 for the
     * defaults.
     */
    <T> T evaluate(java.util.function.LongFunction<T> evaluation) {
        if (equals(DEFAULTS)) return evaluation.apply(0);
        Kept kept = NATIVE.get(this);
        if (kept == null) {
            kept = keep();
        } else if (!kept.used) {
            kept.used = true;
        }
        try {
            return evaluation.apply(kept.handle);
        } finally {
            Reference.reachabilityFence(kept);
        }
    }

    /** Makes the native object of these options and keeps it, letting another go when full. */
    private Kept keep() {
        Kept made = new Kept(make());
        MADE.incrementAndGet();
        Kept raced = NATIVE.putIfAbsent(this, made);
        if (raced != null) {
            made.cleanable.clean();
            return raced;
        }
        // `OptionsTest.concurrentMissesLetGoOnlyWhatIsPastTheCount` holds its misses at both
        // calls of `hold`: after keeping, so that all are kept before any counts, and after
        // counting, so that all count before any lets go. Moving or removing either leaves the
        // test to chance, where it may pass with the bug it guards against (0.40 #10).
        Runnable held = hold;
        if (held != null) held.run();
        if (NATIVE.size() > KEPT) {
            if (held != null) held.run();
            letGo(made);
        }
        return made;
    }

    /**
     * Run by a miss, for the tests, between keeping its object and counting those kept, and
     * again before letting others go: the tests hold concurrent misses at both; {@code null}
     * otherwise.
     */
    static volatile Runnable hold;

    /** The number of native objects of options kept, for the tests. */
    static int kept() {
        return NATIVE.size();
    }

    /** Lets every kept object go, for the tests; evaluations running keep theirs. */
    static void forget() {
        synchronized (HAND) {
            NATIVE.clear();
            hand = null;
        }
    }

    /**
     * Where the last look for options to let go stopped, its next one starting there: a look
     * that started over from the first entries cleared their marks each time, and let options
     * used between every few evaluations go while those it never reached stayed (0.38 #7).
     * Guarded by {@link #HAND}; the map's iterators are weakly
     * consistent, so that one outlives the changes made since it began.
     */
    private static Iterator<Map.Entry<Options, Kept>> hand;
    private static final Object HAND = new Object();

    /**
     * Lets kept objects go while more than {@link #KEPT} are kept, counted under the lock:
     * misses running at once each found the count past it after all had kept their own, and
     * each let one go, down to fewer than {@link #KEPT} (0.40 #10).
     */
    private static void letGo(Kept made) {
        synchronized (HAND) {
            while (NATIVE.size() > KEPT && letOneGo(made)) {
                // One let go each turn.
            }
        }
    }

    /**
     * Removes one kept object not used since the hand last passed it, other than {@code made},
     * clearing the mark of those used meanwhile: each gets a second chance, a turn of the hand
     * after the last. Returns whether one was removed. Called with {@link #HAND} held.
     */
    private static boolean letOneGo(Kept made) {
        for (int step = 0, steps = 2 * NATIVE.size() + 2; step < steps; step++) {
            if (hand == null || !hand.hasNext()) hand = NATIVE.entrySet().iterator();
            if (!hand.hasNext()) return false;
            Map.Entry<Options, Kept> entry = hand.next();
            Kept kept = entry.getValue();
            if (kept == made) continue;
            if (kept.used) {
                kept.used = false;
            } else if (NATIVE.remove(entry.getKey(), kept)) {
                return true;
            }
        }
        return false;
    }

    private long make() {
        long text = Native.buffer(toJson());
        try {
            return Native.handle(Native.optionsNew(text));
        } finally {
            Native.free(text);
        }
    }

    /** Builds {@link Options}, one component at a time. */
    public static final class Builder {
        private Duration timeout;
        private Integer maxDepth;
        private Long maxSteps;
        private Integer maxStringLength;
        private Integer maxArrayLength;
        private Integer maxResultSize;
        private Integer maxBacktrackStack;
        private Instant now;
        private Long seed;

        private Builder(Options from) {
            timeout = from.timeout;
            maxDepth = from.maxDepth;
            maxSteps = from.maxSteps;
            maxStringLength = from.maxStringLength;
            maxArrayLength = from.maxArrayLength;
            maxResultSize = from.maxResultSize;
            maxBacktrackStack = from.maxBacktrackStack;
            now = from.now;
            seed = from.seed;
        }

        /**
         * Sets {@link Options#timeout()}.
         *
         * @param timeout the timeout, {@code null} for none
         * @return this builder
         */
        public Builder timeout(Duration timeout) {
            this.timeout = timeout;
            return this;
        }

        /**
         * Sets {@link Options#maxDepth()}.
         *
         * @param maxDepth the limit, {@code null} for the default
         * @return this builder
         */
        public Builder maxDepth(Integer maxDepth) {
            this.maxDepth = maxDepth;
            return this;
        }

        /**
         * Sets {@link Options#maxSteps()}.
         *
         * @param maxSteps the limit, {@code null} for none
         * @return this builder
         */
        public Builder maxSteps(Long maxSteps) {
            this.maxSteps = maxSteps;
            return this;
        }

        /**
         * Sets {@link Options#maxSteps()}.
         *
         * @param maxSteps the limit
         * @return this builder
         */
        public Builder maxSteps(long maxSteps) {
            this.maxSteps = maxSteps;
            return this;
        }

        /**
         * Sets {@link Options#maxStringLength()}.
         *
         * @param maxStringLength the limit, {@code null} for none
         * @return this builder
         */
        public Builder maxStringLength(Integer maxStringLength) {
            this.maxStringLength = maxStringLength;
            return this;
        }

        /**
         * Sets {@link Options#maxArrayLength()}.
         *
         * @param maxArrayLength the limit, {@code null} for none
         * @return this builder
         */
        public Builder maxArrayLength(Integer maxArrayLength) {
            this.maxArrayLength = maxArrayLength;
            return this;
        }

        /**
         * Sets {@link Options#maxResultSize()}.
         *
         * @param maxResultSize the limit, {@code null} for none
         * @return this builder
         */
        public Builder maxResultSize(Integer maxResultSize) {
            this.maxResultSize = maxResultSize;
            return this;
        }

        /**
         * Sets {@link Options#maxBacktrackStack()}.
         *
         * @param maxBacktrackStack the limit, {@code null} for the default
         * @return this builder
         */
        public Builder maxBacktrackStack(Integer maxBacktrackStack) {
            this.maxBacktrackStack = maxBacktrackStack;
            return this;
        }

        /**
         * Sets {@link Options#now()}.
         *
         * @param now the time, {@code null} for the clock's
         * @return this builder
         */
        public Builder now(Instant now) {
            this.now = now;
            return this;
        }

        /**
         * Sets {@link Options#seed()}.
         *
         * @param seed the seed, {@code null} for a random one
         * @return this builder
         */
        public Builder seed(Long seed) {
            this.seed = seed;
            return this;
        }

        /**
         * Sets {@link Options#seed()}.
         *
         * @param seed the seed
         * @return this builder
         */
        public Builder seed(long seed) {
            this.seed = seed;
            return this;
        }

        /**
         * The options.
         *
         * @return the options built
         * @throws IllegalArgumentException when a limit is negative, or {@code now} lies beyond the
         *     range of a JavaScript date
         */
        public Options build() {
            return new Options(timeout, maxDepth, maxSteps, maxStringLength, maxArrayLength,
                    maxResultSize, maxBacktrackStack, now, seed);
        }
    }
}
