package compare;

import com.fasterxml.jackson.databind.JsonNode;
import java.util.ArrayList;
import java.util.List;

/**
 * The part {@code rules} of {@link Compare}, run only when named: the {@code rules} of {@code
 * benches/cases.json}, some thousands of expressions of one shape that differ in their literals
 * ({@code {n}} in {@code expr} is 1,000 plus the rule's number), all compiled first and
 * evaluated against one small document, converted once. "In a row" evaluates each rule {@link
 * #ROW} times before the next, so that an evaluation finds its compiled expression in the
 * processor's caches, as every other part's does; "in turn" evaluates each rule once before the
 * next, as an application with thousands of rules does (roadmap 0.40 #43). {@code cargo xtask
 * ab}'s probe times the same two orders natively.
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
        for (Engine e : engines) {
            if (e.key().equals("jsonata-jvm-compiler")) continue;
            Object input = e.convert(json);
            Engine.Compiled[] compiled = new Engine.Compiled[count];
            List<String> got = new ArrayList<>();
            for (int n = 0; n < count; n++) {
                compiled[n] = e.compile(template.replace("{n}", String.valueOf(1000 + n)));
                got.add(e.json(compiled[n].evaluate(input)));
            }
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
                + Compare.microseconds(Compare.measure(order(compiled, input, ROW))) + " | "
                + Compare.microseconds(Compare.measure(order(compiled, input, 1))) + " |");
        }
    }

    /**
     * Evaluates the rules {@code row} times each, one rule {@link #STRIDE} after the other. Both
     * orders find their rule the same way, so that they differ in the order alone.
     */
    static Compare.Op order(Engine.Compiled[] compiled, Object input, int row) {
        long[] calls = {0};
        return () -> compiled[(int) (calls[0]++ / row * STRIDE % compiled.length)].evaluate(input);
    }
}
