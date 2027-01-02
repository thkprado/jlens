package io.github.thkprado.jlens;

import com.sun.management.OperatingSystemMXBean;
import java.lang.management.ManagementFactory;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLongArray;
import java.util.concurrent.atomic.AtomicReference;
import java.util.concurrent.atomic.AtomicReferenceArray;
import java.util.concurrent.locks.LockSupport;
import java.util.function.BooleanSupplier;
import jdk.management.VirtualThreadSchedulerMXBean;

/**
 * Gives the JVM a carrier for each that an evaluation keeps while the Java code it calls waits
 * (0.41 #14).
 *
 * <p>A virtual thread that waits leaves its carrier, the platform thread that runs it, to the
 * others, unless native code is on its stack, as it is when an evaluation calls a host function
 * or asks a map of the application's for a value. What waits there keeps the carrier, and the
 * JVM has as many as processors. With all of them kept, no virtual thread runs: not the one that
 * has the lock, the connection or the answer waited for, nor, on Linux, the JDK's own, which
 * learn that a socket is ready. The waits then never end. The JVM makes up for the calls that it
 * knows to hold a carrier, such as reading a file, and not for these.
 *
 * <p>So an evaluation that may call Java back writes down the virtual thread it is on ({@link
 * #enter}), which costs it a compare-and-set, and a thread of this class looks at those written
 * down every {@link #TICK}. It raises the parallelism of the JVM's scheduler by as many as wait
 * ({@link VirtualThreadSchedulerMXBean#setParallelism}), so that the other virtual threads keep
 * the carriers the application gave them, and lowers it once the waits end. A thread's state
 * tells whether it waits: one that computes gets no carrier, however long it does. The
 * parallelism that the application sets meanwhile, or whoever operates it, is its own from then on.
 *
 * <p>The carriers stay within the scheduler's own maximum ({@code
 * jdk.virtualThreadScheduler.maxPoolSize}, 256 unless the application sets it). Without one, an
 * application whose functions wait for a service that hangs would get a platform thread for each
 * of its requests, until the system refused one. Near it, an evaluation waits before it begins,
 * where it keeps no carrier, until another ends ({@link Gate}). They stay within the memory, too
 * ({@link #room}): each carrier that evaluates a document has a conversion of its own, and each
 * evaluation of a JSON text one of that.
 */
final class Carriers {
    private Carriers() {}

    /** What {@link #enter} returns when {@link #leave} has nothing to do. */
    static final int NOWHERE = -1;
    /** What it returns for a thread in {@link #MORE}. */
    private static final int IN_MORE = -2;

    /** The slots of {@link #EVALUATING}, by thread. */
    private static final int SLOTS = 64;
    /** The places of a slot, for threads that share one. */
    private static final int PLACES = 4;
    /** Slots this many entries apart share no cache line, as those of the scratch buffers. */
    private static final int STRIDE = 32;

    /** The virtual threads in evaluations that may call Java back, each in a place of its slot. */
    private static final AtomicReferenceArray<Thread> EVALUATING =
            new AtomicReferenceArray<>(SLOTS * STRIDE);
    /** The bytes of the JSON text that each of them evaluates, if any, in the same place. */
    private static final AtomicLongArray TEXTS = new AtomicLongArray(SLOTS * STRIDE);
    /** Those that found their slot's places taken, with their text's bytes. */
    private static final Map<Thread, Long> MORE = new ConcurrentHashMap<>();

    /** The nanoseconds between two looks at them. */
    private static final long TICK = TimeUnit.MILLISECONDS.toNanos(10);
    /** The looks that find none, one after the other, after which the thread stops looking. */
    private static final int IDLE = 20;
    /**
     * The nanoseconds it then waits for one, before it ends: a thread keeps the class loader of
     * what it runs, which that of an application that its server unloads must not be.
     */
    private static final long LINGER = TimeUnit.SECONDS.toNanos(2);
    /** What a conversion of a JSON text takes, by its bytes, as {@link #room} guesses it. */
    private static final int CONVERSION = 8;
    /**
     * What a carrier takes beside those, by the same guess: 0.1 to 0.3 MB while an evaluation
     * waits there, and 0.7 to 2.4 MB where Linux backs all memory with large pages.
     */
    private static final long CARRIER = 2 << 20;
    /** The least that it takes there, by which those that others may wait for begin. */
    private static final long LEAST = 256 << 10;
    /**
     * The most virtual threads that one thread starts to have a carrier used ({@link #used}): 512
     * are enough, unless their queue once held more, and that of the next thread may be another.
     */
    private static final int FILL = 1 << 14;
    /** The nanoseconds after which the system is asked again for a thread that it refused. */
    private static final long RETRY = TimeUnit.MINUTES.toNanos(1);
    /**
     * The system property that tells the application's changes of the parallelism from those of
     * this class, which each class loader of a server's applications may have: the parallelism
     * as the last of them left it, and how many times it was found to be another.
     */
    private static final String LEFT = "io.github.thkprado.jlens.carriers";

    /**
     * The thread that looks, while it does not: it waits for an evaluation to wake it, or was
     * not started yet. {@code null} while it looks.
     */
    private static final AtomicReference<Thread> ASLEEP = new AtomicReference<>(unstarted());
    /** The time before which none is started, as {@link System#nanoTime} tells it. */
    private static volatile long retry = System.nanoTime();
    /** The most carriers there may be since the system refused one. */
    private static volatile int limit = Integer.MAX_VALUE;
    /** The time from which there may be more again. */
    private static volatile long expiry;

    // Of the thread that looks alone, one at a time:
    /** The JVM's scheduler of virtual threads, found once something waits: it takes some 50 ms. */
    private static VirtualThreadSchedulerMXBean scheduler;
    /** The bytes that they may take by {@link #room}, found then too. */
    private static long roomy;
    /** The carriers given to it. */
    private static int given;
    /** The parallelism as this class last read it or set it. */
    private static int last;
    /** How many times the application had set its parallelism, by {@link #LEFT}. */
    private static int changes;

    /**
     * Writes down that this thread, when it is virtual, begins an evaluation that may call Java
     * back, over a JSON text of {@code text} bytes, 0 for another input, and waits first when
     * there is no room for one more. Returns what to give {@link #leave} when it ends. An
     * evaluation inside another's host function is on a thread already written down, which
     * keeps its carrier: it does not wait.
     */
    static int enter(long text) {
        Thread thread = Thread.currentThread();
        return thread.isVirtual() ? enter(thread, text) : NOWHERE;
    }

    private static int enter(Thread thread, long text) {
        int slot = ((int) thread.threadId() & (SLOTS - 1)) * STRIDE;
        for (int place = slot; place < slot + PLACES; place++) {
            if (EVALUATING.get(place) == thread) return NOWHERE;
        }
        if (!MORE.isEmpty() && MORE.containsKey(thread)) return NOWHERE;
        if (Gate.closed() && Gate.waited(thread, text)) return IN_MORE;
        int at = IN_MORE;
        for (int place = slot; place < slot + PLACES; place++) {
            if (EVALUATING.get(place) == null && EVALUATING.compareAndSet(place, null, thread)) {
                TEXTS.setOpaque(place, text);
                at = place;
                break;
            }
        }
        if (at == IN_MORE) MORE.put(thread, text);
        // Read after the thread was written down, as the one that falls asleep looks after it
        // said so: one of the two sees the other.
        if (ASLEEP.get() != null) wake();
        return at;
    }

    /** Writes down that the evaluation for which {@link #enter} returned {@code at} ended. */
    static void leave(int at) {
        if (at == NOWHERE) return;
        if (at == IN_MORE) {
            MORE.remove(Thread.currentThread());
        } else {
            EVALUATING.setRelease(at, null);
        }
        if (Gate.closed()) Gate.ended();
    }

    /** Writes down an evaluation of {@code thread}, which waited at the {@link Gate}. */
    static void add(Thread thread, long text) {
        MORE.put(thread, text);
    }

    /** The thread that looks, to be started; never of the application's context. */
    private static Thread unstarted() {
        return Thread.ofPlatform().daemon().name("jlens-carriers")
                .inheritInheritableThreadLocals(false).unstarted(Carriers::watch);
    }

    /**
     * Has the thread look again, starting one if need be. What fails here does not fail the
     * evaluation, which then has the carriers there are.
     */
    private static void wake() {
        if (System.nanoTime() - retry < 0) return;
        Thread thread = ASLEEP.getAndSet(null);
        if (thread == null) return;
        if (thread.getState() != Thread.State.NEW) {
            LockSupport.unpark(thread);
            return;
        }
        try {
            thread.start();
        } catch (Throwable e) {
            failed();
        }
    }

    /** Leaves the evaluations without a thread that looks for a while. */
    private static void failed() {
        retry = System.nanoTime() + RETRY;
        ASLEEP.set(unstarted());
    }

    private static void watch() {
        try {
            int idle = 0;
            while (true) {
                LockSupport.parkNanos(TICK);
                // A thread interrupted does not park.
                Thread.interrupted();
                idle = look() ? 0 : idle + 1;
                if (idle < IDLE) continue;
                if (!slept()) return;
                idle = 0;
            }
        } catch (Throwable e) {
            // The JVM has no such scheduler, or its heap no memory.
            Gate.open();
            failed();
        }
    }

    /** Waits for an evaluation that may call Java back: {@code false} when none came. */
    private static boolean slept() {
        Thread self = Thread.currentThread();
        ASLEEP.set(self);
        if (look()) {
            ASLEEP.set(null);
            return true;
        }
        long end = System.nanoTime() + LINGER;
        while (ASLEEP.get() == self) {
            long left = end - System.nanoTime();
            if (left > 0) {
                LockSupport.parkNanos(Carriers.class, left);
                Thread.interrupted();
            } else if (ASLEEP.compareAndSet(self, unstarted())) {
                return false;
            }
        }
        return true;
    }

    /** Looks once at the evaluations written down: whether there is anything to look for again. */
    private static boolean look() {
        int evaluating = 0;
        int waiting = 0;
        long texts = 0;
        for (int slot = 0; slot < SLOTS * STRIDE; slot += STRIDE) {
            for (int place = slot; place < slot + PLACES; place++) {
                Thread thread = EVALUATING.get(place);
                if (thread == null) continue;
                evaluating++;
                if (waits(thread)) waiting++;
                texts += TEXTS.getOpaque(place);
                // It had no stack left to say that its evaluation ended.
                if (!thread.isAlive()) EVALUATING.compareAndSet(place, thread, null);
            }
        }
        for (Map.Entry<Thread, Long> more : MORE.entrySet()) {
            Thread thread = more.getKey();
            evaluating++;
            if (waits(thread)) waiting++;
            texts += more.getValue();
            if (!thread.isAlive()) MORE.remove(thread);
        }
        if (waiting == 0 && given == 0 && !Gate.closed()) return evaluating > 0;
        balance(evaluating, waiting, texts);
        return true;
    }

    /** Whether {@code thread}, in native code or what it called, keeps a carrier for nothing. */
    private static boolean waits(Thread thread) {
        return switch (thread.getState()) {
            case WAITING, TIMED_WAITING, BLOCKED -> true;
            default -> false;
        };
    }

    /**
     * Gives the scheduler the carriers that {@code waiting} of the {@code evaluating} threads
     * keep, or takes back those they no longer do. Of JSON text, they evaluate {@code texts}
     * bytes.
     */
    private static void balance(int evaluating, int waiting, long texts) {
        if (scheduler == null) {
            long machine = ManagementFactory.getPlatformMXBean(OperatingSystemMXBean.class)
                    .getTotalMemorySize();
            roomy = Math.min(machine / 8, Runtime.getRuntime().maxMemory() / 2);
            scheduler = ManagementFactory.getPlatformMXBean(VirtualThreadSchedulerMXBean.class);
        }
        int size = scheduler.getPoolSize();
        int most;
        int spare;
        long fit;
        // The JVM's one lock for it: another class loader may have another of this class.
        synchronized (VirtualThreadSchedulerMXBean.class) {
            int all = scheduler.getParallelism();
            int own = own(all);
            last = all;
            if (limit < Integer.MAX_VALUE && System.nanoTime() - expiry >= 0) {
                limit = Integer.MAX_VALUE;
            }
            // Of the pool's, those that the parallelism leaves idle hold nothing yet.
            int active = Math.max(1, Math.min(all, size));
            int room = room(active, texts, CARRIER);
            most = Math.min(limit, Math.max(own, Math.min(room,
                    Integer.getInteger("jdk.virtualThreadScheduler.maxPoolSize", 256))));
            // The memory's bound and half as much again, which is still less than the limit. The
            // carriers count for the least that they take: with all of 22 waiting for one that
            // waited to begin, a heap of 64 MB had room for no other, and none ever ended.
            fit = Math.max(own, room(active, texts, LEAST) * 3L / 2);
            // Those that no wait may keep: the application's own, or, where the maximum leaves
            // no room for them, what it does, one at least.
            spare = Math.clamp(most - own, 1, own);
            // Twice as many when none is left, as as many evaluations may be about to wait, and
            // fewer by an eighth at a time, as the next may too.
            int wanted = waiting < all ? waiting : 2 * waiting;
            if (wanted < given) wanted = given - (given - wanted + 7) / 8;
            wanted = Math.max(waiting + spare - own, Math.min(wanted, most - own));
            wanted = Math.max(0, Math.min(wanted, limit - own));
            // The application's own come first, which the JDK starts as it needs them, then those
            // there are, and others once none of these is idle.
            boolean idle = scheduler.getMountedVirtualThreadCount() < size;
            int target = size < own ? own : idle ? Math.min(own + wanted, size) : own + wanted;
            try {
                if (target != all && set(Math.min(target, Math.max(own, size)))) {
                    while (size >= own && size < target && grown(size)) {
                        size = scheduler.getPoolSize();
                    }
                }
            } finally {
                // Not the parallelism by now: another is the application's, as the next look finds.
                given = last - own;
                System.setProperty(LEFT, last + " " + changes);
            }
        }
        // Then the idle ones that it leaves, one at a time, while a virtual thread is left for one.
        int times = scheduler.getParallelism();
        while (times-- > 0 && scheduler.getQueuedVirtualThreadCount() > 0
                && scheduler.getMountedVirtualThreadCount() < scheduler.getParallelism()) {
            if (!apart(Carriers::used)) break;
        }
        Gate.look(evaluating, waiting, Math.max(1, most - spare), fit);
    }

    /**
     * Sets the parallelism, unless it is no longer the one that this class left: starting carriers
     * takes milliseconds, and what the application sets meanwhile holds. Returns whether it did.
     * The JDK has no call that compares and sets at once, so that the time between the two, far
     * below a microsecond, is left.
     */
    private static boolean set(int parallelism) {
        if (scheduler.getParallelism() != last) return false;
        // Before the call, which sets it and then starts a carrier, where it may throw.
        last = parallelism;
        scheduler.setParallelism(parallelism);
        return true;
    }

    /** The application's own carriers, of {@code all}: each of them once it set the parallelism. */
    private static int own(int all) {
        String[] left = System.getProperty(LEFT, all + " 0").split(" ");
        int times = Integer.parseInt(left[1]) + (Integer.parseInt(left[0]) == all ? 0 : 1);
        if (times != changes) given = 0;
        changes = times;
        return all - given;
    }

    /**
     * The carriers that there is memory for, when each one more takes as much as each of the
     * {@code active} ones. Of evaluations that waited over one shared document, 256 took
     * sixteen times what 16 did, for a conversion on each carrier. The documents, the {@code
     * texts} and the carriers themselves, of {@code carrier} bytes each, may take up to an eighth
     * of the machine's memory, or the container's, or half of what the heap may when that is less,
     * as the application says how much its JVM is to take; and the documents up to half of their
     * limit ({@link Document#setMemoryLimit(long)}), which would refuse evaluations. The
     * allocator's count is no measure here: it holds for some seconds what was freed, such as
     * the conversions of carriers that ended.
     */
    private static int room(int active, long texts, long carrier) {
        long documents = Math.max(1, Native.documentsHeld());
        double times = (double) roomy / (documents + CONVERSION * texts + carrier * active);
        if (Room.limit > 0) times = Math.min(times, Room.limit / 2.0 / documents);
        return (int) (active * times);
    }

    /**
     * Has the scheduler start a carrier more than the {@code size} there are, and one alone: the
     * JDK would start the others itself, on the thread of whichever virtual thread runs or
     * starts another, and when the system refuses one, what was to run on that thread never
     * does. Returns whether it did: one of those there may have fallen idle, and be used first.
     */
    private static boolean grown(int size) {
        return apart(() -> {
            try {
                return set(size + 1) && used() && scheduler.getPoolSize() > size;
            } catch (OutOfMemoryError e) {
                set(size);
                throw e;
            }
        });
    }

    /**
     * Has the scheduler use one carrier more, where its parallelism has one left: one that is idle,
     * or a new one. The scheduler does so for a virtual thread that comes in a queue that was
     * empty, or that fills it, and since Java 26 also as its parallelism grows. All threads but the
     * carriers share a few queues, 8 in a JVM of up to 8 processors. Where many of them start
     * evaluations, each queue has some left once those under way keep every carrier: one more in
     * any of them changed nothing, and no virtual thread ran for 20 seconds and more (0.41.1 #4).
     * So this starts some that do nothing until a carrier is used. One thread starts them, and so
     * they come in one queue. Returns whether a carrier was used.
     */
    private static boolean used() {
        int active = scheduler.getMountedVirtualThreadCount();
        for (int i = 0; active < scheduler.getParallelism(); i++) {
            if (i == FILL) return false;
            Thread.startVirtualThread(() -> {});
            int now = scheduler.getMountedVirtualThreadCount();
            if (now > active) break;
            active = now;
        }
        return true;
    }

    /**
     * Runs {@code task} on a new platform thread, and returns what it does, or {@code false} when
     * the system refused a thread. A new one is the likeliest to find an empty queue: that of the
     * thread that looks still has the last it started.
     */
    private static boolean apart(BooleanSupplier task) {
        AtomicBoolean did = new AtomicBoolean();
        try {
            Thread thread = Thread.ofPlatform().daemon().name("jlens-carriers")
                    .inheritInheritableThreadLocals(false).unstarted(() -> {
                        try {
                            did.set(task.getAsBoolean());
                        } catch (OutOfMemoryError e) {
                            refused();
                        }
                    });
            thread.start();
            while (thread.isAlive()) {
                try {
                    thread.join();
                } catch (InterruptedException e) {
                    // It takes less than a millisecond.
                }
            }
        } catch (OutOfMemoryError e) {
            refused();
        }
        return did.get();
    }

    /** Has fewer carriers than there are for a while, for the system's other threads. */
    private static void refused() {
        expiry = System.nanoTime() + RETRY;
        limit = scheduler.getPoolSize() * 7 / 8;
    }
}
