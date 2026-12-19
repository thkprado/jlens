package compare;

import com.fasterxml.jackson.databind.JsonNode;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * The part {@code rules} of {@link Compare}, run only when named: the {@code rules} of {@code
 * benches/cases.json}, some thousands of expressions of one shape that differ in their literals
 * ({@code {n}} in {@code expr} is 1,000 plus the rule's number), all compiled first and
 * evaluated against one small document, converted once. "In a row" evaluates each rule {@link
 * #ROW} times before the next, so that an evaluation finds its compiled expression in the
 * processor's caches, as every other part's does; "in turn" evaluates each rule once before the
 * next, as an application with thousands of rules does (roadmap 0.40 #43). {@code cargo xtask
 * ab}'s probe times the same two orders natively. A second table gives the two orders'
 * evaluations per second on several threads ({@link #threads}).
 *
 * <p>jsonata-jvm-compiler is left out: it would compile a class for each rule with {@code
 * javac}.
 */
final class Rules {
    private Rules() {}

    /** How many times "in a row" evaluates a rule before the next. */
    static final int ROW = 1000;

    /**
     * The step from a rule to the one evaluated after it, so that the order of the evaluations
     * is not that of the compilations; a prime, by which the number of rules must not divide.
     */
    static final int STRIDE = 787;

    /** How many rules apart two threads start, so that they do not walk the rules together. */
    static final int APART = 251;

    static void run(List<Engine> engines) throws Exception {
        JsonNode rules = Engine.JACKSON.readTree(Compare.BENCHES.resolve("cases.json").toFile())
            .get("rules");
        int count = rules.get("count").asInt();
        if (count % STRIDE == 0) throw new IllegalArgumentException(count + " rules");
        String template = rules.get("expr").asText();
        String json = Engine.JACKSON.writeValueAsString(rules.get("input"));
        System.out.println();
        System.out.printf("Microseconds per evaluation of %s, each %,d times in a row, and each "
            + "once in turn:%n%n", rules.get("name").asText(), ROW);
        System.out.println("| Engine | In a row | In turn |");
        System.out.println("|---|---:|---:|");
        List<String> expected = null;
        List<Engine> agreed = new ArrayList<>();
        for (Engine e : engines) {
            if (e.key().equals("jsonata-jvm-compiler")) continue;
            Object input = e.convert(json);
            Engine.Compiled[] compiled = compile(e, template, count);
            List<String> got = new ArrayList<>();
            for (int n = 0; n < count; n++) got.add(e.json(compiled[n].evaluate(input)));
            if (expected == null) expected = got;
            int differs = -1;
            for (int n = 0; n < count && differs < 0; n++)
                if (!Compare.same(got.get(n), expected.get(n))) differs = n;
            if (differs >= 0) {
                System.err.println(e.key() + " on rule " + differs + ": "
                    + Compare.shorten(got.get(differs)) + " instead of "
                    + Compare.shorten(expected.get(differs)));
                System.out.println("| " + e.title() + " | differs | differs |");
                continue;
            }
            System.out.println("| " + e.title() + " | "
                + Compare.microseconds(Compare.measure(order(compiled, input, ROW, 0))) + " | "
                + Compare.microseconds(Compare.measure(order(compiled, input, 1, 0))) + " |");
            agreed.add(e);
        }
        threads(agreed, template, count, json);
    }

    /**
     * The second table: the same two orders on several threads at once, each thread over all the
     * rules, from a rule of its own (roadmap 0.40 #45). The threads share the compiled rules of
     * an engine whose expressions are thread-safe, and the converted input.
     */
    static void threads(List<Engine> engines, String template, int count, String json)
            throws Exception {
        int cores = Runtime.getRuntime().availableProcessors();
        int[] counts = Arrays.stream(new int[] {1, 2, 4, cores / 2, cores})
            .filter(c -> c >= 1).distinct().sorted().toArray();
        System.out.println();
        System.out.println("Evaluations per second of the same rules on several threads, each "
            + "thread over all of them:");
        System.out.println();
        StringBuilder header = new StringBuilder("| Engine and order |");
        for (int c : counts) header.append(" ").append(c).append(c == 1 ? " thread |" : " threads |");
        System.out.println(header);
        System.out.println("|---|" + "---:|".repeat(counts.length));
        for (Engine e : engines) {
            Object input = e.convert(json);
            Engine.Compiled[] shared = e.threadSafe() ? compile(e, template, count) : null;
            for (int row : new int[] {ROW, 1}) {
                AtomicInteger started = new AtomicInteger();
                ThreadLocal<Compare.Op> local = ThreadLocal.withInitial(() -> {
                    try {
                        Engine.Compiled[] compiled =
                            shared != null ? shared : compile(e, template, count);
                        return order(compiled, input, row, started.getAndIncrement() * APART);
                    } catch (Exception x) {
                        throw new RuntimeException(x);
                    }
                });
                Compare.Op op = () -> local.get().run();
                StringBuilder line = new StringBuilder(
                    "| " + e.title() + (row == 1 ? ", in turn |" : ", in a row |"));
                double single = 0;
                for (int c : counts) {
                    double r = Compare.rate(op, c, false);
                    if (c == 1) single = r;
                    line.append(" ").append(Compare.perSecond(r, single)).append(" |");
                }
                System.out.println(line);
            }
        }
    }

    static Engine.Compiled[] compile(Engine e, String template, int count) throws Exception {
        Engine.Compiled[] compiled = new Engine.Compiled[count];
        for (int n = 0; n < count; n++)
            compiled[n] = e.compile(template.replace("{n}", String.valueOf(1000 + n)));
        return compiled;
    }

    /**
     * Evaluates the rules {@code row} times each, one rule {@link #STRIDE} after the other, from
     * rule {@code first}. Both orders find their rule the same way, so that they differ in the
     * order alone.
     */
    static Compare.Op order(Engine.Compiled[] compiled, Object input, int row, int first) {
        long[] calls = {0};
        return () -> compiled[(int) ((first + calls[0]++ / row * STRIDE) % compiled.length)]
            .evaluate(input);
    }
}
