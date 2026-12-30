package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.hardware.camera2.CameraManager;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.Log;

/**
 * This phone as the second witness of an earthquake: its accelerometer, on a thread of its own,
 * in the process of the sensor node. Reports with the same packets as the node.
 */
final class ShakeWatch implements SensorEventListener {
    interface Listener {
        void felt(int kind, long at, byte[] data);
    }

    static final int BEGAN = 104;
    static final int ENDED = 105;
    static final int WAVE = 106;

    private static final String LOG_TAG = "CloudNode";
    /** Five seconds before a shake and up to forty after it began. */
    private static final int BEFORE = ShakeDetector.HZ * 5;
    private static final int LENGTH = ShakeDetector.HZ * 45;
    private static final int AFTER_END = ShakeDetector.HZ * 3;
    /** The phone's sensor has a noise of 0.2 mg, so weaker shakes than those of the node count. */
    private static final double FLOOR_MG = 2;
    private static final double MG = 1000 / 9.80665;

    private final SensorManager manager;
    private final CameraManager cameras;
    /**
     * The accelerometer of this phone reads 6 mg less while the camera is off, and between two
     * recordings it is off for a second and a half. That is not a vibration.
     */
    private final CameraManager.AvailabilityCallback cameraChange = new CameraManager.AvailabilityCallback() {
        @Override
        public void onCameraAvailable(String cameraId) {
            detector.settle();
        }

        @Override
        public void onCameraUnavailable(String cameraId) {
            detector.settle();
        }
    };
    private final Listener listener;
    private final HandlerThread thread = new HandlerThread("node-shake");
    private final ShakeDetector detector = new ShakeDetector(FLOOR_MG);
    private final short[][] before = new short[BEFORE][3];
    private final short[][] wave = new short[LENGTH][3];
    private int beforeAt;
    private int recorded;
    private int left;
    private long beganAt;
    private int duration;

    ShakeWatch(Context context, Listener listener) {
        manager = context.getSystemService(SensorManager.class);
        cameras = context.getSystemService(CameraManager.class);
        this.listener = listener;
    }

    void start() {
        Sensor sensor = manager == null ? null : manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);

        if (sensor == null) {
            Log.w(LOG_TAG, "No accelerometer: this phone cannot confirm an earthquake");
            return;
        }

        thread.start();
        Handler handler = new Handler(thread.getLooper());
        manager.registerListener(this, sensor, 1_000_000 / ShakeDetector.HZ, handler);

        if (cameras != null) {
            cameras.registerAvailabilityCallback(cameraChange, handler);
        }
    }

    void stop() {
        if (thread.isAlive()) {
            manager.unregisterListener(this);

            if (cameras != null) {
                cameras.unregisterAvailabilityCallback(cameraChange);
            }

            thread.quitSafely();
        }
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        double x = event.values[0] * MG;
        double y = event.values[1] * MG;
        double z = event.values[2] * MG;
        ShakeDetector.Change change = detector.sample(x, y, z);
        short[] now = {tenths(x), tenths(y), tenths(z)};

        if (change == ShakeDetector.Change.BEGAN) {
            // The sensor counts from the start of the phone, the server from 1970.
            long age = (SystemClock.elapsedRealtimeNanos() - event.timestamp) / 1_000_000;
            long at = System.currentTimeMillis() - age - detector.samples * 1000L / ShakeDetector.HZ;
            listener.felt(BEGAN, at, words(detector.level() * 10));

            if (left == 0) {
                beganAt = at;
                duration = 0;

                for (int index = 0; index < BEFORE; index++) {
                    wave[index] = before[(beforeAt + index) % BEFORE].clone();
                }

                recorded = BEFORE;
                left = LENGTH - BEFORE;
            }
        }

        if (left > 0) {
            wave[recorded++] = now;
            left--;

            if (change == ShakeDetector.Change.ENDED) {
                duration = detector.samples * 10 / ShakeDetector.HZ;
                left = Math.min(left, AFTER_END);
                horizontal = detector.horizontal;
                vertical = detector.vertical;
            }

            if (left == 0) {
                report();
            }
        }

        before[beforeAt] = now;
        beforeAt = (beforeAt + 1) % BEFORE;
    }

    private double horizontal;
    private double vertical;

    private void report() {
        if (duration == 0) {
            duration = detector.samples * 10 / ShakeDetector.HZ;
            horizontal = detector.horizontal;
            vertical = detector.vertical;
        }

        listener.felt(ENDED, beganAt, words(horizontal * 10, vertical * 10, duration));
        listener.felt(WAVE, beganAt, packed(wave, recorded));
    }

    static short tenths(double mg) {
        return (short) Math.max(Short.MIN_VALUE, Math.min(Short.MAX_VALUE, Math.round(mg * 10)));
    }

    /** Unsigned 16-bit numbers, little-endian. */
    static byte[] words(double... values) {
        byte[] data = new byte[values.length * 2];

        for (int index = 0; index < values.length; index++) {
            int value = (int) Math.max(0, Math.min(65_535, Math.round(values[index])));
            data[index * 2] = (byte) value;
            data[index * 2 + 1] = (byte) (value >> 8);
        }

        return data;
    }

    static byte[] packed(short[][] samples, int count) {
        byte[] data = new byte[count * 6];

        for (int index = 0; index < count; index++) {
            for (int axis = 0; axis < 3; axis++) {
                data[index * 6 + axis * 2] = (byte) samples[index][axis];
                data[index * 6 + axis * 2 + 1] = (byte) (samples[index][axis] >> 8);
            }
        }

        return data;
    }
}
