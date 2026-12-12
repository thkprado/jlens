package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.time.Duration;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.Callable;
import java.util.concurrent.CyclicBarrier;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.Test;

class OptionsTest {
    private static final String LOOP =
            "($f := function($n) { $n = 0 ? 0 : 1 + $f($n - 1) }; $f(%d))";

    private static String evaluate(String expression, Options options) {
        try (Expression compiled = Expression.compile(expression)) {
            return compiled.evaluateJson((String) null, options);
        }
    }

    private static String code(String expression, Options options) {
        return assertThrows(JlensException.class, () -> evaluate(expression, options)).code();
    }

    @Test
    void limits() {
        assertEquals("U1006", code("$sum([1..100])", Options.builder().maxSteps(5).build()));
        assertEquals("D1011", code(LOOP.formatted(100), Options.builder().maxDepth(20).build()));
        assertEquals("U1001", code("$pad('', 100)", Options.builder().maxStringLength(10).build()));
        assertEquals("U1001", code("[1..100]", Options.builder().maxArrayLength(10).build()));
        assertEquals("U1001", code("[1..100]", Options.builder().maxResultSize(10).build()));
        String backtracks = "$contains($pad('', 2000, 'ab'), /^(a|b)*$/)";
        assertEquals("U1001", code(backtracks, Options.builder().maxBacktrackStack(1000).build()));
        assertEquals("true", evaluate(backtracks, Options.builder().maxBacktrackStack(100_000).build()));
        assertEquals("100", evaluate(LOOP.formatted(100), Options.DEFAULTS));
    }

    @Test
    void timeout() {
        Options options = Options.builder().timeout(Duration.ofMillis(10)).build();
        assertEquals("D1012", code("$count([1..10000000].($ * 2))", options));
    }

    @Test
    void clockAndSeed() {
        Options options = Options.builder()
                .now(Instant.parse("2026-10-25T12:00:00Z"))
                .seed(42)
                .build();
        assertEquals("\"2026-10-25T12:00:00.000Z\"", evaluate("$now()", options));
        assertEquals(evaluate("$random()", options), evaluate("$random()", options));
        assertNotEquals(evaluate("$random()", options),
                evaluate("$random()", options.toBuilder().seed(-1L).build()));
    }

    @Test
    void manyDistinctOptions() {
        // More options than are kept as native objects: those not used again are let go.
        for (long ms = 0; ms < 200; ms++) {
            Options options = Options.builder().now(Instant.ofEpochMilli(ms)).build();
            assertEquals(Long.toString(ms), evaluate("$millis()", options));
        }
    }

    @Test
    void optionsUsedAgainStayNativePastManyDistinctOnes() {
        // Roadmap 0.37 #4: a `now` per call no longer fills the options kept for good.
        for (long ms = 0; ms < 200; ms++) {
            evaluate("$millis()", Options.builder().now(Instant.ofEpochMilli(ms)).build());
        }
        Options constant = Options.builder().maxSteps(1_000_000).build();
        evaluate("1", constant);
        long made = Options.made();
        for (long ms = 0; ms < 200; ms++) {
            assertEquals("1", evaluate("1", constant));
            evaluate("$millis()", Options.builder().now(Instant.ofEpochMilli(1_000 + ms)).build());
        }
        assertEquals(made + 200, Options.made(), "the constant options made once");
    }

    @Test
    void optionsUsedEveryFewCallsStayNative() {
        // A look for options to let go started over from the first entries, clearing their
        // marks each time: options used every few calls were let go and made again (0.38 #7).
        List<Options> constants = new ArrayList<>();
        for (int i = 0; i < 16; i++) {
            Options options = Options.builder().maxSteps(1_000_000 + i).build();
            constants.add(options);
            evaluate("1", options);
            evaluate("1", options);
        }
        long made = Options.made();
        for (long ms = 0; ms < 2_000; ms++) {
            evaluate("$millis()", Options.builder().now(Instant.ofEpochMilli(5_000 + ms)).build());
            if (ms % 8 == 0) {
                for (Options options : constants) assertEquals("1", evaluate("1", options));
            }
        }
        assertEquals(made + 2_000, Options.made(), "each constant made once");
    }

    @Test
    void concurrentMissesLetGoOnlyWhatIsPastTheCount() throws Exception {
        // Misses that all kept their objects before any counted them each let one go, down to
        // fewer than the 64 kept (0.40 #10). The misses are held after keeping and after
        // counting, so that each counts all of them.
        Options.forget();
        for (long ms = 0; ms < 60; ms++) {
            evaluate("1", Options.builder().now(Instant.ofEpochMilli(10_000 + ms)).build());
        }
        assertEquals(60, Options.kept());
        int threads = 8;
        CyclicBarrier counted = new CyclicBarrier(threads);
        Options.hold = () -> {
            try {
                counted.await(10, TimeUnit.SECONDS);
            } catch (Exception e) {
                throw new IllegalStateException(e);
            }
        };
        List<Callable<String>> misses = new ArrayList<>();
        for (long ms = 0; ms < threads; ms++) {
            Options options = Options.builder().now(Instant.ofEpochMilli(20_000 + ms)).build();
            misses.add(() -> evaluate("$millis()", options));
        }
        try (ExecutorService pool = Executors.newFixedThreadPool(threads)) {
            List<Future<String>> results = pool.invokeAll(misses);
            for (int i = 0; i < threads; i++) {
                assertEquals(Long.toString(20_000 + i), results.get(i).get());
            }
        } finally {
            Options.hold = null;
        }
        assertEquals(64, Options.kept());
    }

    @Test
    void aNowBeyondTheRangeOfAJavaScriptDateIsRefused() {
        // Instant.MAX failed at the first evaluation with an ArithmeticException (0.38 #7).
        long max = 8_640_000_000_000_000L;
        for (Instant now : new Instant[] {Instant.MAX, Instant.MIN, Instant.ofEpochMilli(max + 1),
                Instant.ofEpochMilli(-max - 1), Instant.ofEpochMilli(max).plusNanos(1)}) {
            assertThrows(IllegalArgumentException.class, () -> Options.builder().now(now).build(),
                    now.toString());
        }
        assertEquals(Long.toString(max),
                evaluate("$millis()", Options.builder().now(Instant.ofEpochMilli(max)).build()));
        assertEquals(Long.toString(-max),
                evaluate("$millis()", Options.builder().now(Instant.ofEpochMilli(-max)).build()));
    }

    @Test
    void negativeLimitsAreRefused() {
        assertThrows(IllegalArgumentException.class, () -> Options.builder().maxDepth(-1).build());
        assertThrows(IllegalArgumentException.class,
                () -> Options.builder().maxBacktrackStack(-1).build());
        assertThrows(IllegalArgumentException.class,
                () -> Options.builder().timeout(Duration.ofMillis(-1)).build());
    }

    @Test
    void builderRoundTrips() {
        Options options = Options.builder().maxSteps(7).maxDepth(3).build();
        assertEquals(options, options.toBuilder().build());
        assertEquals(Options.DEFAULTS, Options.builder().build());
    }
}
