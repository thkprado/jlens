package compare;

import io.github.thkprado.jlens.Bindings;
import io.github.thkprado.jlens.Document;
import io.github.thkprado.jlens.Expression;
import io.github.thkprado.jlens.Options;
import io.github.thkprado.jlens.Read;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.ThreadFactory;

/**
 * The part {@code functions} of {@link Compare}, run only when named, jlens alone: a small group
 * of rules whose filter calls a host function for each item of a list, beside the same rules
 * without the call (roadmap 0.40 #47). The first table times one rule's evaluation on one
 * thread, by the list's length, which gives what a call costs. The second runs the group as an
 * application does: each task of a pool makes a document, evaluates every rule against it and
 * closes it, on one thread, on as many as the processors and on five times as many, and gives an
 * evaluation of the group at its median and at its 95th percentile, where threads that wait for
 * one another show, and the time of a round of tasks; then on a pool of 200 threads, an
 * application server's, more than the package's 64 slots of scratch buffers, and on virtual
 * threads, one a task, both with their numbers apart, as an application's threads have them
 * when it makes others meanwhile: a pool's threads numbered in a row run their tasks on slots
 * in a row, and seldom meet on one (roadmap 0.40 #50). A third form evaluates, against a
 * document, rules that give a text of 5 KiB: a reply longer than the 4 KiB of a new scratch
 * buffer (roadmap 0.40 #49). A fourth evaluates the rules without the call against Java objects,
 * which the C API reads through a call back too, and a fifth against the JSON text itself, parsed
 * by each evaluation (roadmap 0.40 #48).
 */
final class Functions {
    private Functions() {}

    /** The rules of the group. */
    static final int RULES = 49;

    /** The items of the lists: of the first table's rows, and of a round's documents in turn. */
    static final int[] ITEMS = {1, 19, 141};
    static final int[] MIX = {1, 1, 1, 1, 1, 19, 141};

    /** The tasks of a round, the rounds timed, and those run first. */
    static final int TASKS = 140;
    static final int ROUNDS = 20;
    static final int WARM_UP = 5;

    /** The threads of an application server's pool, and the count that stands for virtual ones. */
    static final int SERVER = 200;
    static final int VIRTUAL = 0;

    /** The characters of the text a rule of the fifth form gives: the document's note. */
    static final int NOTE = 5_000;

    /** The lengths of the prefixes a rule tests. */
    static final int[] PREFIXES = {5, 4, 2};

    /** {@code n} digits that start with 9, which no code of the documents does. */
    static String digits(int seed, int n) {
        int below = (int) Math.pow(10, n - 1);
        return "9" + String.format("%0" + (n - 1) + "d", Math.floorMod(seed * 7919, below));
    }

    /**
     * Rule {@code m}: whether an item's code starts with one of three prefixes; with {@code
     * note}, the document's unit when one does and its note otherwise, which every document
     * gives.
     */
    static String rule(int m, boolean host, boolean note) {
        StringBuilder s = new StringBuilder("(\n");
        for (int p = 0; p < PREFIXES.length; p++)
            s.append("  $p").append(p).append(" := [\"").append(digits(m * 3 + p, PREFIXES[p]))
                .append("\"];\n");
        s.append("  $exists(items[(\n    $id := ").append(host ? "$digits(code)" : "code")
            .append(";\n    ");
        for (int p = 0; p < PREFIXES.length; p++)
            s.append(p == 0 ? "" : " or ").append("$substring($id, 0, ").append(PREFIXES[p])
                .append(") in $p").append(p);
        return s.append("\n  )])").append(note ? " ? unit : note" : "").append("\n)").toString();
    }

    /** The host function: the digits of a text, padded to eight. */
    static String digitsOf(Object value) {
        if (value == null) return null;
        StringBuilder s = new StringBuilder(8);
        String text = value.toString();
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (c >= '0' && c <= '9') s.append(c);
        }
        while (s.length() < 8) s.append('0');
        return s.toString();
    }

    static String document(int items) {
        return document(items, 0);
    }

    /** A document of {@code items} items, with a note of {@code note} characters, or none. */
    static String document(int items, int note) {
        StringBuilder s = new StringBuilder("{\"unit\":\"0000001\",");
        if (note > 0) s.append("\"note\":\"").append("n".repeat(note)).append("\",");
        s.append("\"items\":[");
        for (int i = 0; i < items; i++)
            s.append(i == 0 ? "" : ",").append("{\"index\":").append(i)
                .append(",\"code\":\"12-345-678\",\"description\":\"an item of the list\",")
                .append("\"quantity\":").append(i + 1).append('}');
        return s.append("]}").toString();
    }

    /**
     * A factory that leaves up to 63 numbers between its threads and the next, so that each
     * falls on any of the package's slots: a thread takes its number when it is made, started
     * or not.
     */
    static ThreadFactory apart(ThreadFactory factory) {
        Random random = new Random(50);
        return task -> {
            synchronized (random) {
                for (int skip = random.nextInt(64); skip > 0; skip--)
                    Thread.ofVirtual().unstarted(() -> {});
                return factory.newThread(task);
            }
        };
    }

    static ExecutorService executor(int threads) {
        if (threads == VIRTUAL)
            return Executors.newThreadPerTaskExecutor(apart(Thread.ofVirtual().factory()));
        if (threads == SERVER)
            return Executors.newFixedThreadPool(threads, apart(Executors.defaultThreadFactory()));
        return Executors.newFixedThreadPool(threads);
    }

    static void run() throws Exception {
        try (Bindings functions = Bindings.builder()
                .function("digits", 1, args -> digitsOf(args.getFirst())).build()) {
            Expression[][] forms = new Expression[3][RULES];
            Read[] cuts = new Read[3];
            for (int form = 0; form < 3; form++) {
                List<Read> reads = new ArrayList<>();
                for (int m = 0; m < RULES; m++) {
                    forms[form][m] = Expression.compile(rule(m, form == 0, form == 2));
                    reads.add(forms[form][m].reads(functions).input());
                }
                cuts[form] = Read.union(reads);
            }
            single(forms, cuts, functions);
            pool(forms, cuts, functions);
        }
    }

    /** The first table: one rule's evaluation, the rules in turn, on one thread. */
    static void single(Expression[][] forms, Read[] cuts, Bindings functions) throws Exception {
        System.out.println();
        System.out.printf("Microseconds per evaluation of one of %d rules whose filter tests each "
            + "item of a list, with a host function called for each item and without it:%n%n", RULES);
        System.out.println("| Items | With the host function | Without it |");
        System.out.println("|---|---:|---:|");
        for (int items : ITEMS) {
            StringBuilder row = new StringBuilder("| " + items + " |");
            for (int form = 0; form < 2; form++) {
                Expression[] rules = forms[form];
                try (Document doc = Document.fromJson(document(items), cuts[form])) {
                    for (Expression rule : rules) check(rule, doc, functions);
                    int[] next = {0};
                    Compare.Op op = () -> rules[next[0]++ % RULES]
                        .evaluate(doc, Map.of(), functions, Options.DEFAULTS);
                    row.append(" ").append(Compare.microseconds(Compare.measure(op))).append(" |");
                }
            }
            System.out.println(row);
        }
    }

    static void check(Expression rule, Document doc, Bindings functions) {
        Object result = rule.evaluate(doc, Map.of(), functions, Options.DEFAULTS);
        if (result != Boolean.FALSE) throw new IllegalStateException("a rule gave " + result);
    }

    /** Evaluates a rule that gives the document's note. */
    static void checkNote(Expression rule, Document doc) {
        Object result = rule.evaluate(doc);
        if (!(result instanceof String note) || note.length() != NOTE)
            throw new IllegalStateException("a rule gave " + result);
    }

    /** The second table: the group evaluated by the tasks of a pool. */
    static void pool(Expression[][] forms, Read[] cuts, Bindings functions) throws Exception {
        int cores = Runtime.getRuntime().availableProcessors();
        int[] counts = Arrays.stream(new int[] {1, cores, 5 * cores, SERVER, VIRTUAL}).distinct()
            .toArray();
        byte[][] plain = Arrays.stream(MIX)
            .mapToObj(n -> document(n).getBytes(StandardCharsets.UTF_8)).toArray(byte[][]::new);
        byte[][] noted = Arrays.stream(MIX)
            .mapToObj(n -> document(n, NOTE).getBytes(StandardCharsets.UTF_8))
            .toArray(byte[][]::new);
        System.out.println();
        System.out.printf("The %d rules evaluated against a document by each task of a pool, %d "
            + "tasks a round over lists of %s items in turn: microseconds of an evaluation of the "
            + "rules against a list of 1 item, and milliseconds of a round:%n%n",
            RULES, TASKS, Arrays.toString(MIX));
        System.out.println("| Form and threads | Median | 95th percentile | A round |");
        System.out.println("|---|---:|---:|---:|");
        // The long results come before the forms whose inputs are written in the scratch
        // buffers: those grow to a list of 141 items, 16 KiB, and a thread of a later pool
        // finds one of them in its slot, where a reply of 5 KiB fits.
        String[] names = {"With the host function", "Without it", "Without it, a result of 5 KiB",
            "Without it, Java objects", "Without it, JSON text"};
        int[] sets = {0, 1, 2, 1, 1};
        for (int form = 0; form < names.length; form++) {
            boolean noteForm = form == 2;
            boolean objects = form == 3;
            boolean parsed = form == 4;
            Expression[] rules = forms[sets[form]];
            Read cut = cuts[sets[form]];
            byte[][] texts = noteForm ? noted : plain;
            for (int threads : counts) {
                List<Long> small = new ArrayList<>();
                List<Long> rounds = new ArrayList<>();
                try (ExecutorService pool = executor(threads)) {
                    for (int round = -WARM_UP; round < ROUNDS; round++) {
                        List<Future<Long>> tasks = new ArrayList<>(TASKS);
                        long start = System.nanoTime();
                        for (int k = 0; k < TASKS; k++) {
                            byte[] text = texts[k % texts.length];
                            tasks.add(pool.submit(() -> {
                                if (objects) {
                                    Object input = Engine.JACKSON.readValue(text, Object.class);
                                    long from = System.nanoTime();
                                    for (Expression rule : rules) {
                                        Object result = rule.evaluate(input);
                                        if (result != Boolean.FALSE)
                                            throw new IllegalStateException("a rule gave " + result);
                                    }
                                    return System.nanoTime() - from;
                                }
                                if (parsed) {
                                    long from = System.nanoTime();
                                    for (Expression rule : rules) {
                                        Object result = rule.evaluateFromJson(text,
                                            Bindings.NONE, Options.DEFAULTS);
                                        if (result != Boolean.FALSE)
                                            throw new IllegalStateException("a rule gave " + result);
                                    }
                                    return System.nanoTime() - from;
                                }
                                try (Document doc = Document.fromJson(text, cut)) {
                                    long from = System.nanoTime();
                                    if (noteForm) {
                                        for (Expression rule : rules) checkNote(rule, doc);
                                    } else {
                                        for (Expression rule : rules) check(rule, doc, functions);
                                    }
                                    return System.nanoTime() - from;
                                }
                            }));
                        }
                        for (int k = 0; k < TASKS; k++) {
                            long time = tasks.get(k).get();
                            if (round >= 0 && MIX[k % MIX.length] == 1) small.add(time);
                        }
                        if (round >= 0) rounds.add(System.nanoTime() - start);
                    }
                }
                System.out.println("| " + names[form] + ", "
                    + (threads == VIRTUAL ? "virtual" : threads)
                    + (threads == 1 ? " thread | " : " threads | ")
                    + Compare.microseconds(at(small, 0.50) / 1e3) + " | "
                    + Compare.microseconds(at(small, 0.95) / 1e3) + " | "
                    + Compare.microseconds(at(rounds, 0.50) / 1e6) + " |");
            }
        }
        for (Expression[] rules : forms) for (Expression rule : rules) rule.close();
    }

    static double at(List<Long> values, double q) {
        long[] sorted = values.stream().mapToLong(Long::longValue).sorted().toArray();
        return sorted[(int) Math.min(sorted.length - 1, Math.round(q * (sorted.length - 1)))];
    }
}
