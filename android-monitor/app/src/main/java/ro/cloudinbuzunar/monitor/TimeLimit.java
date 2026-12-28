package ro.cloudinbuzunar.monitor;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Calls into Android's camera and recorder can hang for good; this waits for them only so long. */
final class TimeLimit {
    interface Action {
        void run() throws Exception;
    }

    private TimeLimit() {
    }

    /**
     * Runs the action on a thread of its own and passes on what it throws.
     *
     * @return false if it has not finished in time; it may then still be running
     */
    static boolean run(long millis, Action action) throws Exception {
        CountDownLatch finished = new CountDownLatch(1);
        Exception[] failure = new Exception[1];
        Thread thread = new Thread(() -> {
            try {
                action.run();
            } catch (Exception error) {
                failure[0] = error;
            } finally {
                finished.countDown();
            }
        }, "time-limit");
        thread.setDaemon(true);
        thread.start();

        if (!finished.await(millis, TimeUnit.MILLISECONDS)) {
            return false;
        }

        if (failure[0] != null) {
            throw failure[0];
        }

        return true;
    }
}
