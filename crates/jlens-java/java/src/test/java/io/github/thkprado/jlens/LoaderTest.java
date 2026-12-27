package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.AclEntry;
import java.nio.file.attribute.AclEntryFlag;
import java.nio.file.attribute.AclEntryPermission;
import java.nio.file.attribute.AclEntryType;
import java.nio.file.attribute.AclFileAttributeView;
import java.nio.file.attribute.GroupPrincipal;
import java.nio.file.attribute.PosixFilePermissions;
import java.nio.file.attribute.UserPrincipal;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Set;
import java.util.jar.JarEntry;
import java.util.jar.JarOutputStream;
import java.util.stream.Stream;
import java.util.zip.Deflater;
import org.junit.jupiter.api.BeforeAll;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.EnabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.io.TempDir;

/** The loading of the native library from the JAR (0.25 #12). */
class LoaderTest {
    private static final String LIBRARY = System.mapLibraryName("jlens_capi");

    /** A JAR of the package's classes and this platform's library, as an application has it. */
    private static Path jar;

    @BeforeAll
    static void makeTheJar(@TempDir Path directory) throws IOException {
        jar = directory.resolve("jlens.jar");
        Path classes = Path.of(System.getProperty("jlens.test.classes"));
        try (JarOutputStream out = new JarOutputStream(Files.newOutputStream(jar));
                Stream<Path> files = Files.walk(classes)) {
            // The bytes of the library are in the JAR as they are, for a test to change one.
            out.setLevel(Deflater.NO_COMPRESSION);
            for (Path file : files.filter(Files::isRegularFile).toList()) {
                String name = classes.relativize(file).toString().replace(File.separatorChar, '/');
                if (name.contains("/native/")
                        && !name.contains("/native/" + LibraryFile.platform() + "/")) {
                    continue;
                }
                out.putNextEntry(new JarEntry(name));
                Files.copy(file, out);
                out.closeEntry();
            }
        }
    }

    /**
     * The JAR holds a library for the platform the loader detects. CI names the platform each
     * target must be detected as in {@code JLENS_TEST_PLATFORM}, musl included.
     */
    @Test
    void theDetectedPlatformIsInTheJar() {
        String platform = LibraryFile.platform();
        String expected = System.getenv("JLENS_TEST_PLATFORM");
        if (expected != null) assertEquals(expected, platform);
        assertNotNull(Native.class.getResource("native/" + platform + "/" + LIBRARY), platform);
    }

    /** What the process has mapped tells musl from glibc: its file has two names (0.41 #14). */
    @Test
    void muslIsToldByItsFile() {
        String java = "/usr/lib/jvm/lib/libjava.so";
        assertTrue(LibraryFile.musl(List.of(java, "/lib/ld-musl-x86_64.so.1")), "Alpine");
        assertTrue(LibraryFile.musl(List.of(java, "/usr/lib/libc.so")), "as musl installs itself");
        assertTrue(LibraryFile.musl(List.of(java, "/usr/lib/x86_64-linux-musl/libc.so")), "Debian");
        assertFalse(LibraryFile.musl(List.of(java, "/usr/lib/x86_64-linux-gnu/libc.so.6",
                "/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2")), "glibc");
        assertFalse(LibraryFile.musl(List.of()));
    }

    /**
     * Some of the JDK's ways to read a file fail on a thread that was interrupted, which took
     * musl for glibc (0.41 #14).
     */
    @Test
    @EnabledOnOs(OS.LINUX)
    void anInterruptedThreadReadsWhatIsMapped() {
        Set<String> mapped;
        boolean interrupted;
        Thread.currentThread().interrupt();
        try {
            mapped = LibraryFile.mapped();
        } finally {
            interrupted = Thread.interrupted();
        }
        assertTrue(mapped.stream().anyMatch(file -> file.endsWith("/libjvm.so")), mapped.toString());
        assertTrue(interrupted);
    }

    /**
     * JVMs that start at once share one copy of the library, and leave no partial file; those
     * that find another file in its place, too, replace it once. Every other one evaluates on a
     * thread that was interrupted (0.41 #14).
     */
    @Test
    void severalJvmsExtractTheLibraryAtOnce(@TempDir Path temporary) throws Exception {
        for (boolean damaged : new boolean[] {false, true}) {
            if (damaged) {
                Path library = extracted(temporary).resolve(LIBRARY);
                Files.write(library, new byte[(int) Files.size(library)]);
            }
            List<Process> processes = new ArrayList<>();
            List<Path> outputs = new ArrayList<>();
            for (int i = 0; i < 8; i++) {
                Path output = temporary.resolve("output-" + i + ".txt");
                outputs.add(output);
                String[] arguments = i % 2 == 0 ? new String[0] : new String[] {"interrupted"};
                processes.add(probe(temporary, output, arguments).start());
            }
            for (int i = 0; i < processes.size(); i++) {
                assertEquals(0, processes.get(i).waitFor(), Files.readString(outputs.get(i)));
            }
            Path directory = extracted(temporary);
            try (Stream<Path> files = Files.list(directory)) {
                assertEquals(List.of(LIBRARY), files.map(f -> f.getFileName().toString()).toList());
            }
            assertTheLibrary(directory.resolve(LIBRARY));
        }
    }

    /** Classes in a directory, as when they are built, have no JAR to tell of the library. */
    @Test
    void theLibraryOfADirectoryIsLoaded(@TempDir Path temporary) throws Exception {
        for (int i = 0; i < 2; i++) {
            Path output = temporary.resolve("output.txt");
            ProcessBuilder probe =
                    probe(Path.of(System.getProperty("jlens.test.classes")), temporary, output);
            assertEquals(0, probe.start().waitFor(), Files.readString(output));
            assertTheLibrary(extracted(temporary).resolve(LIBRARY));
        }
    }

    /**
     * The JAR's own directory tells whether the copy made before is the library's (0.41 #14):
     * nothing of the library is read there again, here where a byte of it is another. With no
     * copy, that is an error: the JDK reads such a JAR without one, and the library, damaged,
     * ended the JVM.
     */
    @Test
    void aDamagedJarWorksWithACopyMadeBefore(@TempDir Path temporary, @TempDir Path directory)
            throws Exception {
        assertRuns(temporary);
        byte[] bytes = Files.readAllBytes(jar);
        // The library is most of the JAR.
        bytes[bytes.length / 2] ^= 1;
        Path damaged = Files.write(directory.resolve("damaged.jar"), bytes);
        Path output = temporary.resolve("output.txt");
        assertEquals(0, probe(damaged, temporary, output).start().waitFor(),
                Files.readString(output));
        Files.delete(extracted(temporary).resolve(LIBRARY));
        assertNotEquals(0, probe(damaged, temporary, output).start().waitFor());
        String failure = Files.readString(output);
        assertTrue(failure.contains("java.lang.UnsatisfiedLinkError: jlens: "), failure);
    }

    /** Users whose names differ only where the names of files may not share no directory. */
    @Test
    void eachUserHasADirectory(@TempDir Path temporary) throws Exception {
        for (String user : List.of("a/b", "a:b", "a_b")) {
            Path output = temporary.resolve("output.txt");
            ProcessBuilder probe = probe(temporary, output);
            probe.command().add(3, "-Duser.name=" + user);
            assertEquals(0, probe.start().waitFor(), Files.readString(output));
        }
        try (Stream<Path> files = Files.list(temporary)) {
            List<String> names = files.map(f -> f.getFileName().toString())
                    .filter(name -> name.startsWith("jlens-a_b-")).toList();
            assertEquals(3, names.size(), names.toString());
        }
    }

    /**
     * What is loaded has the bytes of the JAR's library. Its size alone was compared (0.41 #14),
     * so that a file a power failure had left without its content failed every JVM to come, and
     * one put there by another was loaded.
     */
    @Test
    void aFileThatIsNotTheLibraryIsWrittenAgain(@TempDir Path temporary) throws Exception {
        assertRuns(temporary);
        Path library = extracted(temporary).resolve(LIBRARY);
        byte[] bytes = Files.readAllBytes(library);
        byte[] changed = bytes.clone();
        changed[changed.length - 1] ^= 1;
        for (byte[] other : List.of(new byte[bytes.length], changed, new byte[10],
                Arrays.copyOf(bytes, bytes.length + 1))) {
            // As the move that puts it there does: on macOS, a library signed for its pages is
            // not written over.
            Files.delete(library);
            Files.write(library, other);
            assertRuns(temporary);
            assertTheLibrary(library);
        }
    }

    /**
     * On Windows a directory lets in whoever the one it is made in does. Where users share a
     * temporary directory, the library's was one that any of them could write to (0.41 #14).
     */
    @Test
    void theLibrarysDirectoryIsThisUsersAloneOnWindows(@TempDir Path temporary) throws Exception {
        assumeTrue(ON_WINDOWS, "Windows only");
        UserPrincipal others = others();
        open(temporary, others);
        assertRuns(temporary);
        Path directory = extracted(temporary);
        Path library = directory.resolve(LIBRARY);
        assertClosed(directory, others);
        assertClosed(library, others);
        // One made so by an older version, or since, with a file that others put there.
        open(directory, others);
        Files.delete(library);
        Files.write(library, new byte[10]);
        open(library, others);
        assertRuns(temporary);
        assertClosed(directory, others);
        assertClosed(library, others);
        assertTheLibrary(library);
        // The directory closed by hand, but not the file, which others may still write to.
        open(library, others);
        assertRuns(temporary);
        assertClosed(library, others);
    }

    /** A directory that another user made, who may open it again at any time, is refused. */
    @Test
    void aDirectoryOfAnotherUserIsRefusedOnWindows(@TempDir Path temporary) throws Exception {
        assumeTrue(ON_WINDOWS, "Windows only");
        assertRuns(temporary);
        Path directory = extracted(temporary);
        UserPrincipal owner = Files.getOwner(directory);
        try {
            Files.setOwner(directory, others());
        } catch (IOException e) {
            assumeTrue(false, "only an administrator gives a file away: " + e);
        }
        assertFails(temporary, "is not a directory of this user's alone");
        Files.setOwner(directory, owner);
        assertRuns(temporary);
    }

    /**
     * The JDK gives Windows the path in the machine's code page, where the name of a user, and so
     * of the temporary directory, may have no place (0.41 #14).
     */
    @Test
    void aPathOfAnotherAlphabetLoadsOnWindows(@TempDir Path temporary) throws Exception {
        assumeTrue(ON_WINDOWS, "Windows only");
        Path output = temporary.resolve("output.txt");
        for (int i = 0; i < 2; i++) {
            assertEquals(0, probe(temporary, output, "alphabet").start().waitFor(),
                    Files.readString(output));
        }
        assertTheLibrary(extracted(extracted(temporary)).resolve(LIBRARY));
    }

    /**
     * The classes work with the library of their own version alone. A JAR shaded again with an
     * older one ran it with no error (0.41 #14).
     */
    @Test
    void aLibraryOfAnotherVersionIsRefused(@TempDir Path temporary) throws Exception {
        String[] parts = Native.VERSION.split("\\.");
        long version = Long.parseLong(parts[0]) << 32 | Long.parseLong(parts[1]) << 16
                | Long.parseLong(parts[2]);
        Path path = Path.of("the library");
        Native.check(version, path);
        for (long other : new long[] {0, version + 1, version + (1L << 16), version + (1L << 32)}) {
            String message = assertThrows(UnsatisfiedLinkError.class,
                    () -> Native.check(other, path)).getMessage();
            assertTrue(message.contains(Native.VERSION + ",") && message.contains("the library)"),
                    message);
        }
        // Those before 0.41.0 do not tell their version. Neither does the JDK's own library.
        Path java = Path.of(System.getProperty("java.home"), ON_WINDOWS ? "bin" : "lib",
                System.mapLibraryName("java"));
        assertFails(temporary, "older than 0.41.0", "-Djlens.library=" + java);
    }

    /** A library that cannot be written or loaded tells how to have another one. */
    @Test
    void aFailureToLoadTellsTheWayOut(@TempDir Path temporary) throws Exception {
        Path text = Files.writeString(temporary.resolve("text"), "not a library");
        for (String setting : List.of("-Djlens.library=" + text,
                "-Djlens.library=" + temporary.resolve("absent"),
                "-Djava.io.tmpdir=" + text)) {
            assertFails(temporary, "; set java.io.tmpdir to a directory of this user's, or"
                    + " jlens.library to the path of the library", setting);
        }
    }

    private static void assertRuns(Path temporary) throws Exception {
        Path output = temporary.resolve("output.txt");
        assertEquals(0, probe(temporary, output).start().waitFor(), Files.readString(output));
    }

    private static void assertFails(Path temporary, String message, String... settings)
            throws Exception {
        Path output = temporary.resolve("output.txt");
        ProcessBuilder probe = probe(temporary, output);
        probe.command().addAll(3, List.of(settings));
        assertNotEquals(0, probe.start().waitFor());
        String failure = Files.readString(output);
        assertTrue(failure.contains("java.lang.UnsatisfiedLinkError: jlens: "), failure);
        assertTrue(failure.contains(message), failure);
    }

    /** Asserts that {@code file} has the bytes of the JAR's library. */
    private static void assertTheLibrary(Path file) throws IOException {
        try (InputStream in = Native.class.getResourceAsStream(
                "native/" + LibraryFile.platform() + "/" + LIBRARY)) {
            assertArrayEquals(in.readAllBytes(), Files.readAllBytes(file));
        }
    }

    private static final boolean ON_WINDOWS = File.separatorChar == '\\';

    private static AclFileAttributeView permissions(Path file) {
        return Files.getFileAttributeView(file, AclFileAttributeView.class);
    }

    /**
     * The machine's users, as a group: one that may read the system's directory and not write to
     * it. Windows translates the names of its groups, so none is asked for by name.
     */
    private static UserPrincipal others() throws IOException {
        for (AclEntry entry : permissions(Path.of(System.getenv("SystemRoot"))).getAcl()) {
            if (entry.principal() instanceof GroupPrincipal
                    && entry.permissions().contains(AclEntryPermission.READ_DATA)
                    && !entry.permissions().contains(AclEntryPermission.WRITE_DATA)) {
                return entry.principal();
            }
        }
        throw new AssertionError("no group that may only read");
    }

    /** Lets {@code others} do anything to {@code file}, and to what is made in it. */
    private static void open(Path file, UserPrincipal others) throws IOException {
        List<AclEntry> entries = new ArrayList<>(permissions(file).getAcl());
        entries.add(AclEntry.newBuilder().setType(AclEntryType.ALLOW).setPrincipal(others)
                .setPermissions(AclEntryPermission.values())
                .setFlags(AclEntryFlag.FILE_INHERIT, AclEntryFlag.DIRECTORY_INHERIT).build());
        permissions(file).setAcl(entries);
    }

    private static void assertClosed(Path file, UserPrincipal others) throws IOException {
        List<AclEntry> entries = permissions(file).getAcl();
        assertFalse(entries.isEmpty(), "no permissions, which let everyone in");
        assertTrue(entries.stream().noneMatch(entry -> entry.principal().equals(others)),
                file + ": " + entries);
    }

    /** Where files have POSIX permissions, a directory others may write to is refused. */
    @Test
    void aDirectoryOthersMayWriteToIsRefused(@TempDir Path temporary) throws Exception {
        if (!FileSystems.getDefault().supportedFileAttributeViews().contains("posix")) return;
        Path output = temporary.resolve("output.txt");
        assertEquals(0, probe(temporary, output).start().waitFor(), Files.readString(output));
        Path directory = extracted(temporary);
        Files.setPosixFilePermissions(directory, PosixFilePermissions.fromString("rwxrwxrwx"));
        assertNotEquals(0, probe(temporary, output).start().waitFor());
        assertTrue(Files.readString(output).contains("UnsatisfiedLinkError"), Files.readString(output));
        Files.setPosixFilePermissions(directory, PosixFilePermissions.fromString("rwx------"));
        assertEquals(0, probe(temporary, output).start().waitFor(), Files.readString(output));
    }

    /** The one directory the probes extracted the library into. */
    private static Path extracted(Path temporary) throws IOException {
        try (Stream<Path> files = Files.list(temporary)) {
            List<Path> directories = files.filter(Files::isDirectory).toList();
            assertEquals(1, directories.size(), directories.toString());
            return directories.getFirst();
        }
    }

    /** A JVM that evaluates one expression, with {@code temporary} as its temporary directory. */
    private static ProcessBuilder probe(Path temporary, Path output, String... arguments) {
        return probe(jar, temporary, output, arguments);
    }

    /** One with the package's classes in {@code classes}. */
    private static ProcessBuilder probe(Path classes, Path temporary, Path output,
            String... arguments) {
        List<String> command = new ArrayList<>();
        command.add(ProcessHandle.current().info().command().orElseThrow());
        command.add("--enable-native-access=ALL-UNNAMED");
        command.add("-Djava.io.tmpdir=" + temporary);
        command.add("-Dstdout.encoding=" + StandardCharsets.UTF_8.name());
        command.add("-cp");
        command.add(classes + File.pathSeparator + System.getProperty("jlens.test.testClasses"));
        command.add(NativeAccessProbe.class.getName());
        command.addAll(List.of(arguments));
        return new ProcessBuilder(command).redirectErrorStream(true).redirectOutput(output.toFile());
    }
}
