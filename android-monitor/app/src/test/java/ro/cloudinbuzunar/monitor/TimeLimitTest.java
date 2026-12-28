package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.util.concurrent.CountDownLatch;

public final class TimeLimitTest {
    @Test
    public void doesNotWaitForeverForACallThatHangs() throws Exception {
        CountDownLatch never = new CountDownLatch(1);
        long started = System.nanoTime();
        assertFalse(TimeLimit.run(100, never::await));
        assertTrue(System.nanoTime() - started < 5_000_000_000L);
    }

    @Test
    public void passesOnTheResultAndTheError() throws Exception {
        int[] done = {0};
        assertTrue(TimeLimit.run(5000, () -> done[0]++));
        assertEquals(1, done[0]);
        IllegalStateException error = assertThrows(
            IllegalStateException.class,
            () -> TimeLimit.run(5000, () -> {
                throw new IllegalStateException("too short");
            })
        );
        assertEquals("too short", error.getMessage());
    }

    @Test
    public void signsInAgainOnlyAfterASilence() {
        assertFalse(SourceLink.mayRejoin(1_000));
        assertTrue(SourceLink.mayRejoin(31_000));
    }
}
