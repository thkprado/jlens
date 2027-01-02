package io.github.thkprado.jlens;

import static org.junit.jupiter.api.Assertions.assertEquals;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.Test;

/**
 * The carriers that the JVM gets for evaluations on virtual threads whose host functions, or
 * input, wait (0.41 #14). Each kept one, and once they kept all, no other virtual thread ran: what
 * they waited for never came. In JVMs of two carriers, where a few evaluations are enough.
 */
class CarriersTest {
    private static final List<String> SETTINGS =
            List.of("-Djdk.virtualThreadScheduler.maxPoolSize=256",
                    "-Djdk.virtualThreadScheduler.maxPoolSize=4", "-Xmx64m");

    /**
     * They end with as many carriers as the JVM may have by default, and where evaluations wait
     * before they begin: with two more at most, and with a heap that leaves room for a few.
     */
    @Test
    void evaluationsThatWaitLeaveTheOtherVirtualThreadsTheirCarriers() throws Exception {
        List<Process> probes = new ArrayList<>();
        for (String setting : SETTINGS) probes.add(probe(setting));
        fine(probes);
    }

    /**
     * So do those that many platform threads start, where some carriers are idle, and where the JVM
     * has none yet. Each in a JVM of its own, as one that had more carriers has more queues too.
     */
    @Test
    void evaluationsThatManyThreadsStartGetTheirCarriers() throws Exception {
        List<Process> probes = new ArrayList<>();
        for (String setting : SETTINGS) probes.add(probe(setting, "idle"));
        probes.add(probe(SETTINGS.getFirst(), "none"));
        fine(probes);
    }

    private static Process probe(String setting, String... arguments) throws IOException {
        List<String> command = new ArrayList<>(List.of(
                ProcessHandle.current().info().command().orElseThrow(),
                "--enable-native-access=ALL-UNNAMED",
                "-Djdk.virtualThreadScheduler.parallelism=2", setting,
                "-cp", System.getProperty("jlens.test.classes") + File.pathSeparator
                        + System.getProperty("jlens.test.testClasses"),
                CarriersProbe.class.getName()));
        command.addAll(List.of(arguments));
        return new ProcessBuilder(command).redirectErrorStream(true).start();
    }

    private static void fine(List<Process> probes) throws Exception {
        for (Process probe : probes) {
            String output =
                    new String(probe.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
            assertEquals(0, probe.waitFor(), output);
            assertEquals("fine", output.strip());
        }
    }
}
