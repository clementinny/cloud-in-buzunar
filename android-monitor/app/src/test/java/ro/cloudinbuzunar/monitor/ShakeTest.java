package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

/** The same signals, with the same results, are in the tests of the firmware. */
public final class ShakeTest {
    private static final int HZ = ShakeDetector.HZ;

    private ShakeDetector detector;
    private int noise = 1;
    private int began;
    private int ended;
    private double[] atEnd;
    private final double[] gravity = {0, 0, 1000};

    private void feel(int samples, double amplitude, double hertz, double rough) {
        for (int index = 0; index < samples; index++) {
            double wave = amplitude * Math.sin(2 * Math.PI * hertz * index / HZ);
            double[] mg = new double[3];

            for (int axis = 0; axis < 3; axis++) {
                noise = noise * 1103515245 + 12345;
                mg[axis] = rough * ((noise >>> 16 & 0x7fff) / 16384.0 - 1);
            }

            switch (detector.sample(mg[0] + gravity[0] + wave, mg[1] + gravity[1] + wave / 2, mg[2] + gravity[2])) {
                case BEGAN -> began++;
                case ENDED -> {
                    ended++;
                    atEnd = new double[] {detector.samples, detector.horizontal, detector.vertical};
                }
                default -> { }
            }
        }
    }

    private void scenario(double floor, double rough) {
        detector = new ShakeDetector(floor);
        feel(HZ * 3600, 0, 1, rough);
        assertEquals("an hour of noise", 0, began);

        for (int knock = 0; knock < 10; knock++) {
            feel(5, 600, 8, rough);
            feel(45, 0, 1, rough);
        }

        assertEquals("knocks", 0, began);
        feel(HZ * 20, 0, 1, rough);
        feel(HZ * 8, 20, 2, rough);
        assertEquals("a weak earthquake", 1, began);
        feel(HZ * 5, 0, 1, rough);
        assertEquals(1, ended);
        assertTrue(atEnd[0] >= HZ * 8 && atEnd[0] <= HZ * 11);
        assertTrue(atEnd[1] > 15 && atEnd[1] < 32);
        assertTrue(atEnd[2] < 8);

        // A machine that does not stop becomes the usual; after it, the detector works again.
        feel(HZ * 60 * 20, 30, 5, rough);
        assertEquals(2, began);
        assertEquals(2, ended);
        feel(HZ * 300, 0, 1, rough);
        feel(HZ * 8, 20, 2, rough);
        assertEquals(3, began);

        // Carried to another place and put down on another side: after half a minute it feels again.
        for (int seconds : new int[] {15, 40, 90}) {
            feel(HZ * 60, 0, 1, rough);
            feel(HZ * seconds, 0, 1, 700);
            double first = gravity[0];
            gravity[0] = gravity[2];
            gravity[2] = first;
            feel(HZ * 30, 0, 1, rough);
            began = 0;
            feel(HZ * 6, 60, 2, rough);
            assertEquals("after " + seconds + " s of being carried", 1, began);
        }
    }

    @Test
    public void tellsAnEarthquakeFromKnocksWithTheNoiseOfTheNode() {
        scenario(4, 7);
    }

    @Test
    public void tellsAnEarthquakeFromKnocksWithTheNoiseOfThePhone() {
        scenario(2, 0.4);
    }

    /** The step of 6 mg of the real phone, for a second and a half, between two recordings. */
    private int recordingEnds(boolean known) {
        detector = new ShakeDetector(2);
        began = 0;
        feel(HZ * 60, 0, 1, 0.4);

        for (double level : new double[] {994, 1000}) {
            gravity[2] = level;

            if (known) {
                // The phone says it a little later than the sensor shows it.
                feel(5, 0, 1, 0.4);
                detector.settle();
            }

            feel(HZ * 3 / 2, 0, 1, 0.4);
        }

        feel(HZ * 10, 0, 1, 0.4);
        return began;
    }

    @Test
    public void theCameraIsNotAnEarthquake() {
        assertEquals("without being told", 1, recordingEnds(false));
        assertEquals("told when the camera changes", 0, recordingEnds(true));
        feel(HZ * 6, 20, 2, 0.4);
        assertEquals("it still feels", 1, began);
    }

    @Test
    public void packsNumbersLikeTheNode() {
        assertArrayEquals(new byte[] {0x34, 0x12, (byte) 0xff, (byte) 0xff, 0, 0}, ShakeWatch.words(0x1234, 70_000, -5));
        assertArrayEquals(
            new byte[] {1, 0, (byte) 0xfe, (byte) 0xff, 0, 1},
            ShakeWatch.packed(new short[][] {{1, -2, 256}, {9, 9, 9}}, 1)
        );
        assertEquals(Short.MAX_VALUE, ShakeWatch.tenths(5_000));
        assertEquals(-10_002, ShakeWatch.tenths(-1000.2));
    }
}
