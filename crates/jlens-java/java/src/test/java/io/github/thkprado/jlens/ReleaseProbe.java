package io.github.thkprado.jlens;

import java.io.File;
import java.lang.ref.WeakReference;
import java.net.URL;
import java.net.URLClassLoader;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;
import java.util.concurrent.locks.LockSupport;
import java.util.function.BooleanSupplier;

/**
 * Loads and unloads an application that uses the package, in the JVM that {@link ReleaseTest}
 * starts, with the class path in {@code args}.
 */
final class ReleaseProbe {
    private ReleaseProbe() {}

    /**
     * An application with jlens among its classes, as one that a server loads and unloads, or a
     * plugin: it uses each part that native memory, or the stubs of the calls back, belong to,
     * and leaves open what it keeps in static fields.
     */
    public static final class Application implements Runnable {
        static final Expression EXPRESSION = Expression.compile("$twice(items[price > 1].price)");
        static final Bindings BINDINGS = Bindings.builder()
                .value("text", "x".repeat(1 << 20))
                .function("twice", 1, args -> ((Number) args.getFirst()).longValue() * 2)
                .function("apply", 1, args -> ((JsonataFunction) args.getFirst()).call(21))
                .function("wait", 0, _ -> {
                    LockSupport.parkNanos(50_000_000);
                    return 5;
                })
                .build();
        static final Document DOCUMENT = Document.fromJson("[" + "1,".repeat(200_000) + "1]");
        static final Schema SCHEMA =
                Schema.fromJson("{\"properties\":{\"a\":{\"type\":\"string\"}}}");
        static final LanguageService SERVICE = LanguageService.of(SCHEMA);

        @Override
        public void run() {
            List<Object> items = List.of(Map.of("price", 1), Map.of("price", 2));
            check(4L, EXPRESSION.evaluate(Map.of("items", items), BINDINGS));
            check(200_001L, evaluate("$count($)", DOCUMENT, Options.DEFAULTS));
            check(3L, evaluate("1 + 2", null, Options.builder().maxDepth(50).build()));
            check(42L, evaluate("$apply(function($x) { $x * 2 })", null, Options.DEFAULTS));
            // The thread that gives the JVM a carrier meanwhile (`Carriers`) ends soon after.
            FutureTask<Object> wait =
                    new FutureTask<>(() -> evaluate("$wait()", null, Options.DEFAULTS));
            Thread.startVirtualThread(wait);
            try {
                check(5L, wait.get());
            } catch (InterruptedException | ExecutionException e) {
                throw new AssertionError(e);
            }
            // Never closed, nor kept.
            Document.fromJson("[" + "2,".repeat(200_000) + "2]").memorySize();
        }

        private static Object evaluate(String source, Document document, Options options) {
            try (Expression expression = Expression.compile(source)) {
                return expression.evaluate(document, Map.of(), BINDINGS, options);
            }
        }

        private static void check(Object expected, Object actual) {
            if (!expected.equals(actual)) throw new AssertionError(actual);
        }
    }

    public static void main(String[] args) throws Exception {
        URL[] path = new URL[args.length];
        for (int i = 0; i < path.length; i++) path[i] = new File(args[i]).toURI().toURL();
        List<WeakReference<ClassLoader>> loaders = new ArrayList<>();
        for (int i = 0; i < 4; i++) loaders.add(deployed(path));
        collect("a class loader", () -> loaders.stream().allMatch(loader -> loader.refersTo(null)));
        // Counted by the native library, which this class's own package loaded once more.
        collect("a document", () -> Native.documentsHeld() == 0);
        System.out.println("collected");
    }

    /** Runs an {@link Application} of a class loader of its own, which nothing else holds. */
    private static WeakReference<ClassLoader> deployed(URL[] path) throws Exception {
        ClassLoader loader = new URLClassLoader(path, null);
        ((Runnable) loader.loadClass(Application.class.getName()).getConstructor().newInstance())
                .run();
        return new WeakReference<>(loader);
    }

    private static void collect(String what, BooleanSupplier gone) throws InterruptedException {
        long end = System.nanoTime() + 20_000_000_000L;
        while (!gone.getAsBoolean()) {
            if (System.nanoTime() > end) throw new AssertionError(what + " is still there");
            System.gc();
            Thread.sleep(20);
        }
    }
}
