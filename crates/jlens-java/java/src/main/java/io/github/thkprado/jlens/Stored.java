package io.github.thkprado.jlens;

import java.io.Serializable;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Hashtable;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.LinkedList;
import java.util.List;
import java.util.Map;
import java.util.Properties;
import java.util.Set;
import java.util.Stack;
import java.util.TreeMap;
import java.util.Vector;
import java.util.WeakHashMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ConcurrentSkipListMap;
import java.util.concurrent.CopyOnWriteArrayList;

/**
 * Which maps and lists hold their values, as far as a class tells. Asking one for a value is
 * a look into it, so {@link Reader} writes what the expression reads of it ahead of time, where
 * the evaluation may not get to it. Any other may be a view, which computes a value, or
 * fetches it, when it is asked for it, and is asked only for what the evaluation reaches
 * (0.41 #14).
 *
 * <ul>
 *   <li>The JDK's own hold them, and so do the classes that extend one and leave the way it is
 *       read as it is. They are listed, not told by their class loader, since some of the JDK's
 *       compute their values too (the lazy lists and maps of JEP 502). A wrapper of {@link
 *       Collections} is among them, though it may wrap a view: more often it wraps what an object
 *       stores, for its callers to read.
 *   <li>So does a map of another class that is {@link Serializable}, as those of Gson, Guava,
 *       Spring and MongoDB's driver are: what it answers can be written out with it. The views
 *       of those libraries, and one an application writes over {@link java.util.AbstractMap}, are
 *       not. Asked for each field, a map that holds them took 1.5 to 3 times as long.
 *   <li>A list of another class does not: Guava's {@code Lists.transform} computes its items
 *       and is {@code Serializable}, and a small list asked for costs one call back.
 * </ul>
 */
final class Stored {
    private Stored() {}

    // The classes of the JDK's immutable maps and lists, which have no name to call them by.
    private static final Class<?> MAP_1 = Map.of("a", 1).getClass();
    private static final Class<?> MAP_N = Map.of().getClass();
    private static final Class<?> LIST_12 = List.of(1).getClass();
    private static final Class<?> LIST_N = List.of().getClass();

    /** Whether {@code type} is one of the most common classes, which hold their values. */
    static boolean common(Class<?> type) {
        return type == HashMap.class || type == LinkedHashMap.class || type == ArrayList.class
                || type == MAP_1 || type == MAP_N || type == LIST_12 || type == LIST_N;
    }

    /** Whether the maps or lists of class {@code type} hold their values, as far as it tells. */
    static boolean holds(Class<?> type) {
        return common(type) || Others.HOLDS.get(type);
    }

    /**
     * The other classes, apart from the most common: making an instance of each takes 4 ms of the
     * first evaluation of a JVM over Java objects.
     */
    private static final class Others {
        /** The JDK's that hold their values, most of them with no name to call them by either. */
        private static final Set<Class<?>> JDK = classes();

        private static Set<Class<?>> classes() {
            Map<String, Object> map = new LinkedHashMap<>(Map.of("a", 1));
            TreeMap<String, Object> sorted = new TreeMap<>(map);
            ConcurrentSkipListMap<String, Object> skips = new ConcurrentSkipListMap<>(map);
            List<Object> list = new ArrayList<>(List.of(1, 2, 3));
            List<Object> linked = new LinkedList<>(list);
            Object[] instances = {
                new HashMap<>(), map, sorted, sorted.headMap("b"), sorted.descendingMap(),
                new ConcurrentHashMap<>(), skips, skips.headMap("b"), new Hashtable<>(),
                new Properties(), new IdentityHashMap<>(), new WeakHashMap<>(),
                Collections.emptyMap(), Collections.singletonMap("a", 1),
                Collections.unmodifiableMap(map),
                Collections.unmodifiableSequencedMap(new LinkedHashMap<>()),
                Collections.unmodifiableSortedMap(sorted),
                Collections.unmodifiableNavigableMap(sorted),
                Collections.synchronizedMap(map),
                Collections.synchronizedSortedMap(sorted),
                Collections.synchronizedNavigableMap(sorted),
                Collections.checkedMap(map, String.class, Object.class),
                list, list.subList(0, 1), linked, Arrays.asList(1, 2), new Vector<>(),
                new Stack<>(), new CopyOnWriteArrayList<>(),
                List.of(1, 2, 3).subList(0, 1),
                Collections.emptyList(), Collections.singletonList(1),
                Collections.nCopies(2, 1),
                Collections.unmodifiableList(list), Collections.unmodifiableList(linked),
                Collections.synchronizedList(list), Collections.synchronizedList(linked),
                Collections.checkedList(list, Object.class),
                Collections.checkedList(linked, Object.class)};
            Set<Class<?>> classes = new HashSet<>();
            for (Object instance : instances) classes.add(instance.getClass());
            return classes;
        }

        /**
         * The answer for each class met, kept by the class itself, as a {@code Boolean}, which
         * holds neither this class nor its loader.
         */
        static final ClassValue<Boolean> HOLDS = new ClassValue<>() {
            @Override
            protected Boolean computeValue(Class<?> type) {
                for (Class<?> up = type; up != null; up = up.getSuperclass()) {
                    if (JDK.contains(up)) return up == type || reads(type, up);
                }
                return Map.class.isAssignableFrom(type) && Serializable.class.isAssignableFrom(type)
                        && type.getClassLoader() != null;
            }
        };
    }

    /** Whether {@code type} is read as {@code stored}, a class it extends: by the same methods. */
    private static boolean reads(Class<?> type, Class<?> stored) {
        try {
            if (Map.class.isAssignableFrom(stored)) {
                return inherits(type, stored, "get", Object.class)
                        && inherits(type, stored, "containsKey", Object.class)
                        && inherits(type, stored, "entrySet") && inherits(type, stored, "size");
            }
            return inherits(type, stored, "get", int.class) && inherits(type, stored, "iterator")
                    && inherits(type, stored, "size");
        } catch (ReflectiveOperationException | LinkageError e) {
            // The class names another that is not there, say: it is asked, as any other.
            return false;
        }
    }

    private static boolean inherits(Class<?> type, Class<?> stored, String method,
            Class<?>... parameters) throws NoSuchMethodException {
        return type.getMethod(method, parameters).getDeclaringClass().isAssignableFrom(stored);
    }
}
