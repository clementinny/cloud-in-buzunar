package ro.cloudinbuzunar.monitor;

/** How long to wait before the next attempt: soon at first, then rarely, so the radio can rest. */
final class NodeRetry {
    private static final long[] PAUSES = {2_000, 5_000, 15_000, 30_000, 60_000};

    private int failures;

    long next() {
        long pause = PAUSES[Math.min(failures, PAUSES.length - 1)];
        failures++;
        return pause;
    }

    void worked() {
        failures = 0;
    }
}
