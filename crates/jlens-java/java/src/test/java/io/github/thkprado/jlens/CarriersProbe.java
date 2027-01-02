package io.github.thkprado.jlens;

import java.io.IOException;
import java.lang.management.ManagementFactory;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.time.Duration;
import java.util.AbstractMap;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.concurrent.locks.LockSupport;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.BooleanSupplier;
import java.util.function.LongUnaryOperator;
import jdk.management.VirtualThreadSchedulerMXBean;

/**
 * Has evaluations on virtual threads wait in the Java code that they call, in the JVMs of few
 * carriers that {@link CarriersTest} starts.
 */
final class CarriersProbe {
    private CarriersProbe() {}

    /** The seconds that anything here may take on a busy machine, where it takes a tenth of one. */
    private static final long PATIENCE = Long.getLong("jlens.test.patience", 60);

    private static final VirtualThreadSchedulerMXBean SCHEDULER =
            ManagementFactory.getPlatformMXBean(VirtualThreadSchedulerMXBean.class);
    /** The carriers that the application gave the JVM. */
    private static int own = SCHEDULER.getParallelism();

    private static final Expression WITH_FUNCTION = Expression.compile("$f(n) + 1");
    private static final Expression WITH_FIELD = Expression.compile("n + 1");

    public static void main(String[] args) throws Exception {
        if (args.length > 0) {
            waitWhenManyThreadsStartThem(args[0].equals("idle"));
            System.out.println("fine");
            return;
        }
        platformThreadsNeedNoCarrier();
        computingGetsNoCarrier();
        // While the JVM has few carriers, and those given are started one at a time.
        waitWhileTheApplicationSetsItsOwn();
        waitForVirtualThreads();
        waitForAServer();
        waitForALock();
        waitForALockOfOneThatWaitsToBegin();
        waitForALockOfOneInTheMiddle();
        waitInTheInput();
        waitInAnAudit();
        waitInsideEvaluations();
        waitOverOneDocument();
        waitForAServiceThatHangs();
        waitWhileTheApplicationSetsItsOwn();
        // The thread that looks at those that wait ends, and another begins when needed.
        until(() -> !looking(), "nothing left to look at");
        waitForVirtualThreads();
        System.out.println("fine");
    }

    private static void waitForVirtualThreads() throws Exception {
        evaluations("waits for virtual threads", 200, n -> evaluated(n, m -> {
            join(Thread.startVirtualThread(Thread::yield));
            return m;
        }));
    }

    /**
     * Evaluations that many platform threads start, as a server's do. Those threads share 8 queues
     * in a JVM of few carriers, and each has some left once those under way keep every carrier: for
     * one more in it, the JDK starts no carrier, and uses none that is {@code idle}.
     */
    private static void waitWhenManyThreadsStartThem(boolean idle) throws Exception {
        if (idle) {
            evaluations("waits until there are more carriers", own, n -> evaluated(n, m -> {
                until(() -> SCHEDULER.getPoolSize() > own, "more carriers");
                return m;
            }));
        }
        // Their queues fill while the application's carriers compute, so that none is empty.
        AtomicInteger computing = new AtomicInteger();
        AtomicBoolean stop = new AtomicBoolean();
        for (int i = 0; i < own; i++) {
            Thread.startVirtualThread(() -> {
                computing.incrementAndGet();
                while (!stop.get()) Thread.onSpinWait();
            });
        }
        until(() -> computing.get() == own, "the application's carriers compute");
        int count = 100;
        AtomicInteger done = new AtomicInteger();
        List<Thread> starters = new ArrayList<>();
        for (int i = 0; i < count; i++) {
            long n = i;
            starters.add(Thread.ofPlatform().start(() -> Thread.startVirtualThread(() -> {
                long result = evaluated(n, m -> {
                    join(Thread.startVirtualThread(Thread::yield));
                    return m;
                });
                if (result == n + 1) done.incrementAndGet();
            })));
        }
        for (Thread starter : starters) starter.join();
        stop.set(true);
        // It took half a minute, and takes a tenth of a second.
        long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(10);
        while (done.get() < count) {
            check(System.nanoTime() < end, "what many threads start: " + done + " done");
            sleep(1);
        }
    }

    /** On Linux, virtual threads of the JDK's own tell a virtual thread of what a socket has. */
    private static void waitForAServer() throws Exception {
        try (ServerSocket server = new ServerSocket(0, 100, InetAddress.getLoopbackAddress());
                ExecutorService answers = Executors.newCachedThreadPool(
                        Thread.ofPlatform().daemon().factory())) {
            Thread.ofPlatform().daemon().start(() -> {
                try {
                    while (true) {
                        Socket socket = server.accept();
                        answers.execute(() -> {
                            try (socket) {
                                socket.getOutputStream().write(socket.getInputStream().read());
                            } catch (IOException e) {
                                // The evaluation fails.
                            }
                        });
                    }
                } catch (IOException e) {
                    // Closed below.
                }
            });
            evaluations("waits for a server", 40, n -> evaluated(n, m -> {
                try (Socket socket = new Socket(server.getInetAddress(), server.getLocalPort())) {
                    socket.getOutputStream().write((int) m);
                    return socket.getInputStream().read();
                } catch (IOException e) {
                    throw new IllegalStateException(e);
                }
            }));
        }
    }

    /** One virtual thread has the lock, and leaves its carrier while it sleeps. */
    private static void waitForALock() throws Exception {
        Object monitor = new Object();
        CountDownLatch taken = new CountDownLatch(1);
        Thread.startVirtualThread(() -> {
            synchronized (monitor) {
                taken.countDown();
                sleep(20);
            }
        });
        taken.await();
        evaluations("waits for a lock", 40, n -> evaluated(n, m -> {
            synchronized (monitor) {
                return m;
            }
        }));
    }

    /**
     * The evaluations that begin wait for the lock of those that do not, near the most carriers.
     * Some are on interrupted threads, whose waits to begin go on.
     */
    private static void waitForALockOfOneThatWaitsToBegin() throws Exception {
        ReentrantLock lock = new ReentrantLock();
        evaluations("waits for a lock of one that waits to begin", 60, n -> {
            if (n % 3 != 0) {
                return evaluated(n, m -> {
                    lock.lock();
                    lock.unlock();
                    return m;
                });
            }
            lock.lock();
            try {
                sleep(1);
                if (n % 2 == 0) Thread.currentThread().interrupt();
                long result = evaluated(n, m -> m);
                check(Thread.interrupted() == (n % 2 == 0), "the interruption is kept");
                return result;
            } finally {
                lock.unlock();
            }
        });
    }

    /**
     * The one that has the lock comes in the middle of those that wait to begin, of which the
     * first and the last do before the others: it does too, though the heap is small.
     */
    private static void waitForALockOfOneInTheMiddle() throws Exception {
        int before = 40;
        ReentrantLock lock = new ReentrantLock();
        CountDownLatch taken = new CountDownLatch(1);
        AtomicReference<Thread> owner = new AtomicReference<>();
        AtomicInteger come = new AtomicInteger();
        AtomicInteger inside = new AtomicInteger();
        evaluations("waits for a lock of one in the middle of those that wait to begin", 60, n -> {
            if (n == 0) {
                lock.lock();
                try {
                    taken.countDown();
                    until(() -> inside.get() == before - 1
                            || come.get() == before - 1 && Gate.closed(), "the others come");
                    owner.set(Thread.currentThread());
                    return evaluated(n, m -> m);
                } finally {
                    lock.unlock();
                }
            }
            try {
                taken.await();
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
            if (n >= before) {
                until(() -> owner.get() != null && switch (owner.get().getState()) {
                    case WAITING, TERMINATED -> true;
                    default -> false;
                }, "the owner of the lock comes");
            }
            come.incrementAndGet();
            return evaluated(n, m -> {
                inside.incrementAndGet();
                lock.lock();
                lock.unlock();
                return m;
            });
        });
    }

    /** A map of the application's that asks another virtual thread for its value. */
    private static void waitInTheInput() throws Exception {
        evaluations("waits in the input", 100, n -> (long) WITH_FIELD.evaluate(
                new AbstractMap<String, Object>() {
                    @Override
                    public Object get(Object key) {
                        join(Thread.startVirtualThread(Thread::yield));
                        return key.equals("n") ? n : null;
                    }

                    @Override
                    public boolean containsKey(Object key) {
                        return key.equals("n");
                    }

                    @Override
                    public Set<Entry<String, Object>> entrySet() {
                        return Map.of("n", get("n")).entrySet();
                    }
                }));
    }

    private static void waitInAnAudit() throws Exception {
        evaluations("waits in an audit", 100, n -> {
            try (Bindings bindings = Bindings.builder().function("f", 1, args -> {
                join(Thread.startVirtualThread(Thread::yield));
                return args.getFirst();
            }).build()) {
                return (long) WITH_FUNCTION.evaluateWithAudit(Map.of("n", n), bindings).result();
            }
        });
    }

    /** What the evaluation inside waits for fails, every seventh time. */
    private static void waitInsideEvaluations() throws Exception {
        evaluations("waits inside evaluations", 60, n -> evaluated(n, m -> {
            try {
                return evaluated(m, k -> {
                    join(Thread.startVirtualThread(Thread::yield));
                    if (k % 7 == 0) throw new IllegalStateException("as asked");
                    return k - 1;
                });
            } catch (IllegalStateException e) {
                check(e.getMessage().equals("as asked"), e.toString());
                return m;
            }
        }));
    }

    /**
     * Each carrier converts the document that all evaluations share: no more are made than its
     * memory limit has room for, which refuses none. They wait longer than a thread does for
     * others to make room for its conversion.
     */
    private static void waitOverOneDocument() throws Exception {
        try (Expression expression = Expression.compile("$f($count($)) + 1");
                Bindings bindings = Bindings.builder().function("f", 1, args -> {
                    sleep(300);
                    return args.getFirst();
                }).build();
                Document document = Document.fromJson("[" + "\"some text\",".repeat(4_000) + "1]")) {
            long text = 4_000 * 12 + 3;
            long conversion = document.memorySize() - text;
            Document.setMemoryLimit(Document.memoryHeld() + 12 * conversion);
            evaluations("waits over one document", 16,
                    n -> (long) expression.evaluate(document, bindings) - 4_001 + n);
            Document.setMemoryLimit(0);
        }
    }

    /**
     * Requests to a service that hangs get no thread each: a few begin while none ends, and the
     * others wait where they keep no carrier.
     */
    private static void waitForAServiceThatHangs() throws Exception {
        int requests = 2_000;
        CountDownLatch answers = new CountDownLatch(1);
        AtomicInteger most = new AtomicInteger();
        Thread service = Thread.ofPlatform().daemon().start(() -> {
            long end = System.nanoTime() + 500_000_000;
            while (System.nanoTime() < end) {
                most.accumulateAndGet(SCHEDULER.getPoolSize(), Math::max);
                sleep(5);
            }
            answers.countDown();
        });
        evaluations("waits for a service that hangs", requests, n -> evaluated(n, m -> {
            try {
                answers.await();
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
            return m;
        }));
        service.join();
        check(most.get() < requests / 4, most + " carriers for " + requests + " requests");
    }

    /**
     * The parallelism set while carriers are given is the application's from then on. It is set as
     * soon as one was, while the others are started: the watch once went on from its own count.
     */
    private static void waitWhileTheApplicationSetsItsOwn() throws Exception {
        int before = own;
        CountDownLatch set = new CountDownLatch(1);
        Thread application = Thread.ofPlatform().daemon().start(() -> {
            long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(PATIENCE);
            while (SCHEDULER.getParallelism() <= before + 1) {
                check(System.nanoTime() < end, "carriers given");
                Thread.onSpinWait();
            }
            own = before + 1;
            SCHEDULER.setParallelism(own);
            set.countDown();
        });
        evaluations("waits while the application sets its own", 20, n -> evaluated(n, m -> {
            try {
                set.await();
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
            sleep(50);
            return m;
        }));
        application.join();
        own = before;
        SCHEDULER.setParallelism(own);
    }

    /** As many as the JVM has carriers compute: nothing waits, and none is made. */
    private static void computingGetsNoCarrier() throws Exception {
        AtomicInteger computing = new AtomicInteger();
        AtomicBoolean stop = new AtomicBoolean();
        Thread look = Thread.ofPlatform().start(() -> {
            until(() -> computing.get() == own, "all compute");
            // The first call of a host function may have had others wait for its classes.
            until(() -> SCHEDULER.getParallelism() == own, "no carrier for what computes");
            for (int i = 0; i < 20; i++) {
                sleep(5);
                check(SCHEDULER.getParallelism() == own, "no carrier for what computes");
            }
            stop.set(true);
        });
        evaluations("computes", own, n -> evaluated(n, m -> {
            computing.incrementAndGet();
            while (!stop.get()) Thread.onSpinWait();
            return m;
        }));
        look.join();
    }

    /** A platform thread that waits keeps no carrier: nothing looks at it. */
    private static void platformThreadsNeedNoCarrier() {
        evaluated(1, m -> {
            sleep(50);
            check(!looking(), "nothing looks at a platform thread");
            return m;
        });
    }

    /** Whether the thread that looks at the evaluations that wait is there. */
    private static boolean looking() {
        return Thread.getAllStackTraces().keySet().stream()
                .anyMatch(thread -> thread.getName().equals("jlens-carriers"));
    }

    /** One more than what {@code function} makes of {@code n}, by an evaluation that calls it. */
    private static long evaluated(long n, LongUnaryOperator function) {
        Thread caller = Thread.currentThread();
        try (Bindings bindings = Bindings.builder().function("f", 1, args -> {
            check(Thread.currentThread() == caller, "the caller's thread calls the function");
            return function.applyAsLong((Long) args.getFirst());
        }).build()) {
            return (long) WITH_FUNCTION.evaluateFromJson("{\"n\":" + n + "}", bindings);
        }
    }

    /** Runs {@code evaluation} for each number up to {@code count}, each on a virtual thread. */
    private static void evaluations(String what, int count, LongUnaryOperator evaluation)
            throws InterruptedException {
        AtomicInteger done = new AtomicInteger();
        List<Thread> threads = new ArrayList<>();
        for (int i = 0; i < count; i++) {
            long n = i;
            threads.add(Thread.startVirtualThread(() -> {
                if (evaluation.applyAsLong(n) == n + 1) done.incrementAndGet();
            }));
        }
        long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(PATIENCE);
        for (Thread thread : threads) {
            thread.join(Duration.ofNanos(Math.max(1, end - System.nanoTime())));
        }
        check(done.get() == count, what + ": " + done + " of " + count + " done");
        until(() -> SCHEDULER.getParallelism() == own, what + ": the carriers given back");
        // They are given back a few at a time: not one more than were given.
        sleep(50);
        check(SCHEDULER.getParallelism() == own, what + ": the application's carriers left");
    }

    private static void until(BooleanSupplier condition, String what) {
        long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(PATIENCE);
        while (!condition.getAsBoolean()) {
            check(System.nanoTime() < end, what);
            LockSupport.parkNanos(1_000_000);
        }
    }

    private static void join(Thread thread) {
        try {
            thread.join();
        } catch (InterruptedException e) {
            throw new IllegalStateException(e);
        }
    }

    private static void sleep(long milliseconds) {
        try {
            Thread.sleep(milliseconds);
        } catch (InterruptedException e) {
            throw new IllegalStateException(e);
        }
    }

    private static void check(boolean condition, String what) {
        if (condition) return;
        System.err.println("failed: " + what + "; " + SCHEDULER);
        Runtime.getRuntime().halt(1);
    }
}
