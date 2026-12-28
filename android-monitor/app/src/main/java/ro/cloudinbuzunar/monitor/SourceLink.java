package ro.cloudinbuzunar.monitor;

/** The tie between this phone, as a source, and the server. */
final class SourceLink {
    /** The server forgets a source that is silent for 30 seconds. */
    private static final long FORGOTTEN_MILLIS = 25_000;

    private SourceLink() {
    }

    /**
     * The server does not know this source. After a silence it has only forgotten it, and the
     * source may sign in again; otherwise another phone took its place, or it was disarmed.
     */
    static boolean mayRejoin(long silentMillis) {
        return silentMillis >= FORGOTTEN_MILLIS;
    }
}
