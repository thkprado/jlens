package io.github.thkprado.jlens;

import java.util.ArrayDeque;
import java.util.concurrent.Semaphore;
import java.util.concurrent.locks.ReentrantLock;

/**
 * Where evaluations on virtual threads wait before they begin, once as many wait inside as the
 * JVM may have carriers for ({@link Carriers}): they keep none here, as no native code is on
 * their stack (0.41 #14).
 *
 * <p>It is open until {@link Carriers} closes it, and an evaluation then costs one volatile read
 * more. While it is closed, one begins as another ends, the newest first: its caller is the most
 * likely to be there still.
 *
 * <p>Those inside may wait for one of those outside, which has the lock they need, or whose
 * result they do, and none would ever end. So when none does, a few begin though there is no
 * room, and a few more after twice as long, again and again: soon enough for a lock, and seldom
 * enough for a service that hangs, where each only waits on a platform thread too. Those that
 * came since the last one ended go first, from both ends, as that is when what the others wait
 * for was taken. None does where the memory has no room for its conversions, which the documents'
 * limit would refuse, but for one after a minute or two, whose exception is then what may free
 * the others.
 */
final class Gate {
    private Gate() {}

    /** An evaluation that waits to begin, over {@code text} bytes, for a permit of its own. */
    private record Waiting(Thread thread, long text, Semaphore turn) {}

    private static volatile boolean closed;

    /**
     * The lock of what follows, which {@link #look} only tries to take: a virtual thread that has
     * it may wait for a carrier, which the thread that looks is there to give.
     */
    private static final ReentrantLock LOCK = new ReentrantLock();
    /** The evaluations that wait and came before the last one that ended did, the newest last. */
    private static final ArrayDeque<Waiting> BEFORE = new ArrayDeque<>();
    /** Those that came since. */
    private static final ArrayDeque<Waiting> SINCE = new ArrayDeque<>();
    /** How many more may begin, below 0 when there are more inside than there is room for. */
    private static int room;
    /** Whether one ended since the last look. */
    private static boolean ended;
    /** The looks since one did, or since some began though there was no room. */
    private static long looks;
    /** How many times some did since, or would have. */
    private static int times;
    /** After how many times one begins though there is no memory for it. */
    private static final int LONG = 12;

    /** Whether evaluations have to wait here. */
    static boolean closed() {
        return closed;
    }

    /**
     * Waits until there is room for an evaluation of {@code thread}, this one, over {@code text}
     * bytes, which {@link Carriers#add} is then told of: {@code false} when it need not, the gate
     * being open.
     */
    static boolean waited(Thread thread, long text) {
        Semaphore turn = new Semaphore(0);
        LOCK.lock();
        try {
            if (!closed) return false;
            SINCE.addLast(new Waiting(thread, text, turn));
            fill();
        } finally {
            LOCK.unlock();
        }
        turn.acquireUninterruptibly();
        return true;
    }

    /** Has another evaluation begin in place of one that ended. */
    static void ended() {
        LOCK.lock();
        try {
            ended = true;
            BEFORE.addAll(SINCE);
            SINCE.clear();
            room++;
            fill();
        } finally {
            LOCK.unlock();
        }
    }

    /** Has as many begin as there is room for. With the lock, as what follows. */
    private static void fill() {
        while (room > 0) {
            Waiting next = SINCE.isEmpty() ? BEFORE.pollLast() : SINCE.pollLast();
            if (next == null) return;
            begin(next);
        }
    }

    private static void begin(Waiting evaluation) {
        room--;
        try {
            Carriers.add(evaluation.thread, evaluation.text);
        } finally {
            evaluation.turn.release();
        }
    }

    /** Has all those that wait begin, and those to come not wait. */
    static void open() {
        closed = false;
        LOCK.lock();
        try {
            room = Integer.MAX_VALUE;
            fill();
        } finally {
            LOCK.unlock();
        }
    }

    /**
     * Closes the gate once {@code waiting} evaluations of the {@code evaluating} are {@code
     * most}, and opens it once few are left. Told so at each look, while it is closed, with how
     * many there is memory for.
     */
    static void look(int evaluating, int waiting, int most, long fit) {
        if (!closed && waiting < most || !LOCK.tryLock()) return;
        try {
            boolean none = SINCE.isEmpty() && BEFORE.isEmpty();
            if (closed && none && evaluating <= most / 2) {
                closed = false;
                return;
            }
            if (!closed || ended || none) {
                closed = true;
                ended = false;
                looks = 0;
                times = 0;
            }
            room = most - evaluating;
            fill();
            if (++looks <= 1L << times) return;
            looks = 0;
            times++;
            int inside = most - room;
            long more = Math.min((long) Math.sqrt(4L << times),
                    Math.max(fit - inside, times > LONG ? 1 : 0));
            for (; more > 0; more--) {
                ArrayDeque<Waiting> from = SINCE.isEmpty() ? BEFORE : SINCE;
                Waiting next = more % 2 == 0 ? from.pollLast() : from.pollFirst();
                if (next == null) return;
                begin(next);
            }
        } finally {
            LOCK.unlock();
        }
    }
}
