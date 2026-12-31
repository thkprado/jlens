package io.github.thkprado.jlens;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.net.JarURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.FileSystemException;
import java.nio.file.FileSystems;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.AclEntry;
import java.nio.file.attribute.AclEntryFlag;
import java.nio.file.attribute.AclEntryPermission;
import java.nio.file.attribute.AclEntryType;
import java.nio.file.attribute.AclFileAttributeView;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.PosixFileAttributes;
import java.nio.file.attribute.PosixFilePermission;
import java.nio.file.attribute.PosixFilePermissions;
import java.nio.file.attribute.UserPrincipal;
import java.util.ArrayList;
import java.util.EnumSet;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Optional;
import java.util.Set;
import java.util.jar.JarEntry;
import java.util.jar.JarFile;
import java.util.zip.CRC32;

/**
 * The file of the native library: the one the system property {@code jlens.library} names, or the
 * running platform's in the JAR, copied to a directory of the temporary one, once per user and
 * content. Whoever may write there can have this process run a library of their own, so the
 * directory is this user's alone, and the file is read again before it is loaded, as a power
 * failure may leave it without its content (0.41 #14).
 */
final class LibraryFile {
    private LibraryFile() {}

    /** The path of the library to load. */
    static Path path() {
        String given = System.getProperty("jlens.library");
        if (given != null) return Path.of(given);
        String name = System.mapLibraryName("jlens_capi");
        String resource = "native/" + platform() + "/" + name;
        String temporary = System.getProperty("java.io.tmpdir");
        long listed = listed(LibraryFile.class.getResource(resource));
        Path before = listed == 0 ? null : copiedBefore(listed, Path.of(temporary), name);
        if (before != null) return before;
        try (InputStream in = LibraryFile.class.getResourceAsStream(resource)) {
            if (in == null) {
                throw failure("the JAR has no native library for " + platform() + " (" + resource
                        + ")", null);
            }
            byte[] bytes = in.readAllBytes();
            long content = content(bytes);
            // The JDK does not look at the checksum of what it reads, and such a library may end
            // the JVM.
            if (listed != 0 && listed != content) {
                throw failure("the JAR is damaged: " + resource + " is not what it lists", null);
            }
            return copied(bytes, content, Path.of(temporary), name);
        } catch (IOException e) {
            throw failure("the native library cannot be copied to " + temporary, e);
        }
    }

    /** The error of a library that cannot be had, which names the ways out. */
    static UnsatisfiedLinkError failure(String what, Throwable cause) {
        UnsatisfiedLinkError error = new UnsatisfiedLinkError("jlens: " + what
                + (cause == null ? "" : ": " + cause) + "; set java.io.tmpdir to a directory of this"
                + " user's, or jlens.library to the path of the library");
        error.initCause(cause);
        return error;
    }

    /**
     * What tells one library from another, and a damaged one from the JAR's: its length, and in
     * the lower 32 bits its CRC-32. What others may write is the permissions' to refuse. SHA-256
     * took 40 to 60 ms of a JVM's first evaluation, compiled only once it had read most of the
     * library.
     */
    private static long content(byte[] bytes) {
        CRC32 checksum = new CRC32();
        checksum.update(bytes);
        return (long) bytes.length << 32 | checksum.getValue();
    }

    /**
     * The {@link #content} of the library at {@code resource} that the directory of its JAR says,
     * or 0 when there is none to say it. With it, nothing of the library is read when it was
     * copied before, nor inflated, which took 17 ms of a first evaluation on Windows and 8 on an
     * M1 (0.41 #14).
     */
    private static long listed(URL resource) {
        try {
            if (resource == null || !(resource.openConnection() instanceof JarURLConnection jar)) {
                return 0;
            }
            // A file of its own, which closing takes from no one else.
            jar.setUseCaches(false);
            try (JarFile _ = jar.getJarFile()) {
                JarEntry entry = jar.getJarEntry();
                if (entry == null || entry.getSize() < 0 || entry.getCrc() < 0) return 0;
                return entry.getSize() << 32 | entry.getCrc();
            }
        } catch (IOException | RuntimeException e) {
            // Of a server's own kind of URL, too.
            return 0;
        }
    }

    /**
     * The path of the copy that this user has of the library of {@code content}, or {@code null}
     * for {@link #copied} to make it.
     */
    private static Path copiedBefore(long content, Path temporary, String name) {
        try {
            Path directory = directory(temporary, content);
            Path library = directory.resolve(name);
            if (!Files.exists(library, LinkOption.NOFOLLOW_LINKS)) return null;
            return alone(library, own(temporary, directory)) && holds(library, content)
                    ? library : null;
        } catch (IOException e) {
            return null;
        }
    }

    /** The directory of this user's, in {@code temporary}, for the library of {@code content}. */
    private static Path directory(Path temporary, long content) {
        String user = System.getProperty("user.name", "");
        String plain = plain(user);
        // Two users whose names differ in such characters alone do not share a directory.
        if (!plain.equals(user)) plain += "-" + Integer.toHexString(user.hashCode());
        return temporary.resolve("jlens-" + plain + "-" + Long.toHexString(content));
    }

    /**
     * The path of the copy of {@code bytes}, of the {@code content} given, in the directory {@code
     * temporary}, made when it is not there. Several JVMs can start at once: each writes a file of
     * its own, then moves it in place.
     */
    private static Path copied(byte[] bytes, long content, Path temporary, String name)
            throws IOException {
        Path directory = directory(temporary, content);
        Set<UserPrincipal> users = own(temporary, directory);
        Path library = directory.resolve(name);
        if (alone(library, users) && holds(library, content)) return library;
        Path part = unused(directory, ".part");
        try {
            Files.write(part, bytes);
            for (int tries = 20; ; tries--) {
                try {
                    Files.move(part, library, StandardCopyOption.ATOMIC_MOVE);
                    return library;
                } catch (FileSystemException e) {
                    // Windows replaces no file that another JVM has loaded, or reads meanwhile. A
                    // loaded one is the library already, its permissions perhaps still open: no
                    // one can write to it until it is unloaded.
                    if (users != null && Files.exists(library, LinkOption.NOFOLLOW_LINKS)) {
                        close(library, users);
                    }
                    if (alone(library, users) && holds(library, content)) return library;
                    if (tries == 0) throw e;
                    pause();
                }
            }
        } finally {
            Files.deleteIfExists(part);
        }
    }

    /**
     * {@code user} with {@code _} in place of each character that a file's name may not take. A
     * regular expression takes 4 ms in a JVM that has compiled none before.
     */
    private static String plain(String user) {
        StringBuilder plain = new StringBuilder(user.length());
        for (char c : user.toCharArray()) {
            boolean kept = c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9'
                    || c == '.' || c == '_' || c == '-';
            plain.append(kept ? c : '_');
        }
        return plain.toString();
    }

    /**
     * Waits 50 ms, on a thread that was interrupted too: when the library is not loaded, it is
     * not until the JVM ends.
     */
    private static void pause() {
        boolean interrupted = Thread.interrupted();
        try {
            Thread.sleep(50);
        } catch (InterruptedException e) {
            interrupted = true;
        }
        if (interrupted) Thread.currentThread().interrupt();
    }

    /**
     * Whether {@code file} is a file, not a link to one, of the {@link #content} given. It is read
     * in pieces of 64 KiB: past some 380 reads the JVM compiles what makes them, which took 10 to
     * 16 ms of its first evaluation, in the pieces of 16 KiB that {@code InputStream.transferTo}
     * reads (0.41 #27).
     */
    private static boolean holds(Path file, long content) throws IOException {
        if (!Files.isRegularFile(file, LinkOption.NOFOLLOW_LINKS)
                || Files.size(file) != content >>> 32) {
            return false;
        }
        CRC32 checksum = new CRC32();
        byte[] piece = new byte[1 << 16];
        try (InputStream in = Files.newInputStream(file)) {
            for (int read; (read = in.read(piece)) > 0; ) checksum.update(piece, 0, read);
        }
        return checksum.getValue() == (content & 0xFFFF_FFFFL);
    }

    /**
     * A new file in {@code directory}, whose name ends with {@code suffix}. {@code
     * Files.createTempFile} asks for random numbers, which take 25 ms in a JVM that has asked
     * for none before.
     */
    private static Path unused(Path directory, String suffix) throws IOException {
        while (true) {
            try {
                return Files.createFile(
                        directory.resolve("jlens-" + Long.toHexString(System.nanoTime()) + suffix));
            } catch (FileAlreadyExistsException e) {
                // Another JVM's, of the same instant.
            }
        }
    }

    /**
     * Makes {@code directory}, this user's alone, or checks that it is: a directory, not a link,
     * that no one else may write to. On Windows, the users who may, the system's among them, whom
     * {@link #alone} takes; {@code null} where a directory of this user's says it all.
     */
    private static Set<UserPrincipal> own(Path temporary, Path directory) throws IOException {
        if (!FileSystems.getDefault().supportedFileAttributeViews().contains("posix")) {
            return ownByEntries(temporary, directory);
        }
        try {
            Files.createDirectory(directory,
                    PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")));
            return null;
        } catch (FileAlreadyExistsException e) {
            // Made before, by this JVM's user or not: checked below.
        }
        PosixFileAttributes attributes =
                Files.readAttributes(directory, PosixFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        Set<PosixFilePermission> others = EnumSet.of(PosixFilePermission.GROUP_WRITE,
                PosixFilePermission.OTHERS_WRITE);
        others.retainAll(attributes.permissions());
        if (!attributes.isDirectory() || !others.isEmpty()
                || !attributes.owner().equals(self(temporary))) {
            throw refused(directory);
        }
        return null;
    }

    /** This process's user, or the group its files belong to: the owner of a file it makes. */
    private static UserPrincipal self(Path temporary) throws IOException {
        Path probe = unused(temporary, ".owner");
        try {
            return Files.getOwner(probe);
        } finally {
            Files.deleteIfExists(probe);
        }
    }

    private static UnsatisfiedLinkError refused(Path directory) {
        return failure(directory + " is not a directory of this user's alone; remove it", null);
    }

    /**
     * {@link #own} on Windows, where a new directory lets in whom the one it is made in does:
     * others, when users share the temporary directory. One of this user's that lets them in is
     * closed to them, and what they may have left there is replaced ({@link #copied}); one of
     * another user's, who can open it again, is refused. A volume that keeps no permissions, such
     * as FAT's, leaves nothing to check.
     */
    private static Set<UserPrincipal> ownByEntries(Path temporary, Path directory)
            throws IOException {
        Files.createDirectories(directory);
        BasicFileAttributes attributes =
                Files.readAttributes(directory, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        // Other: a junction, which any user can make of a directory.
        if (!attributes.isDirectory() || attributes.isOther()) throw refused(directory);
        if (!Files.getFileStore(directory).supportsFileAttributeView(AclFileAttributeView.class)) {
            return null;
        }
        // Whoever may write to Windows's own directory, the system and the machine's
        // administrators, writes anywhere. No group is asked for by name: Windows translates them.
        String windows = System.getenv("SystemRoot");
        Set<UserPrincipal> users = new HashSet<>();
        for (AclEntry entry : view(Path.of(windows == null ? "C:\\Windows" : windows)).getAcl()) {
            if (entry.type() == AclEntryType.ALLOW && writes(entry)) users.add(entry.principal());
        }
        users.add(self(temporary));
        if (alone(directory, users)) return users;
        // What a process run as administrator makes is the administrators', not its user's, who
        // uses the same directory from other processes.
        Optional<String> user = ProcessHandle.current().info().user();
        if (user.isPresent()) {
            try {
                users.add(directory.getFileSystem().getUserPrincipalLookupService()
                        .lookupPrincipalByName(user.get()));
            } catch (IOException e) {
                // A name that the system does not find: its files tell of the user.
            }
        }
        if (alone(directory, users)) return users;
        if (!users.contains(view(directory).getOwner())) throw refused(directory);
        close(directory, users);
        // Checked again, as others could have put their own there until then.
        if (!alone(directory, users)) throw refused(directory);
        return users;
    }

    private static AclFileAttributeView view(Path file) {
        return Files.getFileAttributeView(file, AclFileAttributeView.class, LinkOption.NOFOLLOW_LINKS);
    }

    /** What anyone may be let do to a file: read it. */
    private static final Set<AclEntryPermission> READING = EnumSet.of(AclEntryPermission.READ_DATA,
            AclEntryPermission.EXECUTE, AclEntryPermission.READ_ATTRIBUTES,
            AclEntryPermission.READ_NAMED_ATTRS, AclEntryPermission.READ_ACL,
            AclEntryPermission.SYNCHRONIZE);

    /** Whether {@code entry} is of more than reading. */
    private static boolean writes(AclEntry entry) {
        return !READING.containsAll(entry.permissions());
    }

    /**
     * Whether {@code file} is there, belongs to one of {@code users} and lets no one else write to
     * it, or {@code users} is {@code null}: its directory says it all.
     */
    private static boolean alone(Path file, Set<UserPrincipal> users) throws IOException {
        if (users == null) return true;
        if (!Files.exists(file, LinkOption.NOFOLLOW_LINKS)) return false;
        AclFileAttributeView view = view(file);
        if (!users.contains(view.getOwner())) return false;
        List<AclEntry> entries = view.getAcl();
        for (AclEntry entry : entries) {
            // An entry with no permission has some that the JDK does not tell, which the files
            // made in the directory would have.
            if (entry.type() != AclEntryType.DENY && !users.contains(entry.principal())
                    && (writes(entry) || entry.permissions().isEmpty())) {
                return false;
            }
        }
        // With no list Windows lets everyone in, and the JDK gives an empty one.
        return !entries.isEmpty();
    }

    /** Lets {@code users} alone in {@code file}, and in what is made there. */
    private static void close(Path file, Set<UserPrincipal> users) throws IOException {
        List<AclEntry> entries = new ArrayList<>();
        for (UserPrincipal user : users) {
            entries.add(AclEntry.newBuilder().setType(AclEntryType.ALLOW).setPrincipal(user)
                    .setPermissions(AclEntryPermission.values())
                    .setFlags(AclEntryFlag.FILE_INHERIT, AclEntryFlag.DIRECTORY_INHERIT).build());
        }
        view(file).setAcl(entries);
    }

    /**
     * The host platform, as the JAR's directories name it: {@code windows-x86_64},
     * {@code linux-x86_64-musl} and so on.
     */
    static String platform() {
        String os = System.getProperty("os.name").toLowerCase(Locale.ROOT);
        String arch = System.getProperty("os.arch").toLowerCase(Locale.ROOT);
        String system = os.startsWith("windows") ? "windows"
                : os.startsWith("mac") ? "macos"
                : os.startsWith("linux") ? "linux"
                : os.replace(' ', '_');
        String machine = switch (arch) {
            case "amd64", "x86_64" -> "x86_64";
            case "aarch64", "arm64" -> "aarch64";
            default -> arch;
        };
        return system + "-" + machine + (system.equals("linux") && musl(mapped()) ? "-musl" : "");
    }

    /**
     * Whether a process that has {@code files} mapped runs on musl, as on Alpine Linux. Its C
     * library is the dynamic loader too, one file: {@code libc.so}, to which the loader's name is
     * a link, or, on Alpine, the loader's name. glibc's is {@code libc.so.6}.
     */
    static boolean musl(Iterable<String> files) {
        for (String file : files) {
            if (file.endsWith("/libc.so") || file.contains("/ld-musl-")) return true;
        }
        return false;
    }

    /**
     * The files mapped into this process, on Linux: those on disk do not tell what it runs on, as
     * a glibc system can have musl installed too. {@code Files.lines} fails on a thread that was
     * interrupted.
     */
    static Set<String> mapped() {
        Set<String> files = new HashSet<>();
        try (BufferedReader maps = Files.newBufferedReader(
                Path.of("/proc/self/maps"), StandardCharsets.ISO_8859_1)) {
            for (String line; (line = maps.readLine()) != null; ) {
                int path = line.indexOf('/');
                if (path >= 0) files.add(line.substring(path));
            }
        } catch (IOException e) {
            // Not to be read: glibc, as on most.
        }
        return files;
    }
}
