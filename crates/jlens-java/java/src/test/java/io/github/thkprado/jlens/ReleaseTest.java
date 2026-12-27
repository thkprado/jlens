package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;

import java.nio.charset.StandardCharsets;
import org.junit.jupiter.api.Test;

/** What the package lets go of, and when. */
class ReleaseTest {
    /**
     * A class loader that loaded the package is collected once the application drops it, with
     * the native memory of what it left open. The stubs of the calls back held the package's
     * classes, and what frees its objects did too, so that a server had each version of an
     * application it ever deployed in memory, static fields and all (0.41 #14).
     *
     * <p>In a JVM of its own, which clears soft references at each collection: the JDK keeps by
     * one the class of the last record whose {@code equals} was called first, as {@link Options}'
     * is.
     */
    @Test
    void aClassLoaderThatUsedThePackageIsCollected() throws Exception {
        String classes = System.getProperty("jlens.test.classes");
        String tests = System.getProperty("jlens.test.testClasses");
        Process probe = new ProcessBuilder(
                        ProcessHandle.current().info().command().orElseThrow(),
                        "--enable-native-access=ALL-UNNAMED", "-XX:SoftRefLRUPolicyMSPerMB=0",
                        "-cp", classes + java.io.File.pathSeparator + tests,
                        ReleaseProbe.class.getName(), classes, tests)
                .redirectErrorStream(true).start();
        String output = new String(probe.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        assertEquals(0, probe.waitFor(), output);
        assertEquals("collected", output.strip());
    }
}
