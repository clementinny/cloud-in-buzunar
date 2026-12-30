package ro.cloudinbuzunar.monitor;

import android.annotation.SuppressLint;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothGatt;
import android.bluetooth.BluetoothGattCallback;
import android.bluetooth.BluetoothGattCharacteristic;
import android.bluetooth.BluetoothGattDescriptor;
import android.bluetooth.BluetoothGattService;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
import android.content.Context;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;

import java.util.ArrayDeque;
import java.util.UUID;

/**
 * The Bluetooth link with the sensor node, on a thread of its own.
 *
 * The node is found among the paired devices, without scanning, so the location permission is not
 * needed. Android can lose a Bluetooth answer for good: every wait here has a limit, after which
 * the link is thrown away and made again.
 */
@SuppressLint("MissingPermission")
final class NodeLink {
    interface Listener {
        /** @param kind the third and fourth byte of the characteristic, for example 2 */
        void received(int kind, byte[] data);

        void signal(int rssi);

        void state(boolean connected);
    }

    static final String NAME = "Cloud node";

    private static final String LOG_TAG = "CloudNode";
    private static final String BASE = "-5e7a-4c5b-9d3e-53a1c1b0e7d1";
    private static final UUID SERVICE = UUID.fromString("7b0c0001" + BASE);
    private static final UUID SUBSCRIPTION =
        UUID.fromString("00002902-0000-1000-8000-00805f9b34fb");
    private static final int WANTED_MTU = 185;
    private static final long CONNECT_LIMIT = 40_000;
    private static final long STEP_LIMIT = 15_000;
    /** The node sends every ten seconds. */
    private static final long SILENCE_LIMIT = 45_000;
    private static final long SIGNAL_EVERY = 60_000;

    private final Context context;
    private final Listener listener;
    private final HandlerThread thread = new HandlerThread("node-link");
    private final NodeRetry retry = new NodeRetry();
    private final ArrayDeque<BluetoothGattCharacteristic> toSubscribe = new ArrayDeque<>();
    private Handler handler;
    private BluetoothGatt gatt;
    private boolean ready;

    NodeLink(Context context, Listener listener) {
        this.context = context;
        this.listener = listener;
    }

    /** The paired node, or null. Never throws: without the permission there is no node. */
    static BluetoothDevice find(Context context) {
        try {
            BluetoothManager manager = context.getSystemService(BluetoothManager.class);
            BluetoothAdapter adapter = manager == null ? null : manager.getAdapter();

            if (adapter == null || !adapter.isEnabled()) {
                return null;
            }

            for (BluetoothDevice device : adapter.getBondedDevices()) {
                if (NAME.equals(device.getName())) {
                    return device;
                }
            }
        } catch (SecurityException error) {
            Log.w(LOG_TAG, "Bluetooth is not allowed", error);
        }

        return null;
    }

    static int kind(UUID characteristic) {
        String text = characteristic.toString();
        return text.startsWith("7b0c") && text.endsWith(BASE)
            ? Integer.parseInt(text.substring(4, 8), 16)
            : -1;
    }

    /**
     * True when the link uses the key agreed at pairing. A stranger can copy the name and address
     * of the node, but not that key; Android itself would accept unencrypted packets from it.
     * There is no public method for this. If it is ever missing, nothing is accepted.
     */
    static boolean encrypted(BluetoothDevice device) {
        try {
            return Boolean.TRUE.equals(BluetoothDevice.class.getMethod("isEncrypted").invoke(device));
        } catch (ReflectiveOperationException | RuntimeException error) {
            Log.w(LOG_TAG, "Cannot tell whether the link is encrypted", error);
            return false;
        }
    }

    void start() {
        thread.start();
        handler = new Handler(thread.getLooper());
        handler.post(this::connect);
    }

    void stop() {
        handler.removeCallbacksAndMessages(null);
        handler.post(() -> {
            drop();
            thread.quitSafely();
        });
    }

    /**
     * Writes to a characteristic of the node, if it is connected. When it does not succeed, the
     * node sends the same events once more, and the server answers again.
     */
    void write(int kind, byte[] data) {
        handler.post(() -> {
            BluetoothGattService service = gatt == null || !ready ? null : gatt.getService(SERVICE);
            BluetoothGattCharacteristic item = service == null
                ? null
                : service.getCharacteristic(UUID.fromString(String.format("7b0c%04x", kind) + BASE));

            if (item != null && encrypted(gatt.getDevice())) {
                item.setWriteType(BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT);
                item.setValue(data);
                gatt.writeCharacteristic(item);
            }
        });
    }

    private final Runnable late = () -> again("no answer in time");
    private final Runnable attempt = this::connect;
    private final Runnable measure = new Runnable() {
        @Override
        public void run() {
            if (gatt != null && ready) {
                gatt.readRemoteRssi();
                handler.postDelayed(this, SIGNAL_EVERY);
            }
        }
    };

    private void within(long limit) {
        handler.removeCallbacks(late);
        handler.postDelayed(late, limit);
    }

    private void connect() {
        drop();
        BluetoothDevice device = find(context);

        if (device == null) {
            handler.postDelayed(attempt, retry.next());
            return;
        }

        within(CONNECT_LIMIT);

        try {
            gatt = device.connectGatt(
                context,
                false,
                callback,
                BluetoothDevice.TRANSPORT_LE,
                BluetoothDevice.PHY_LE_1M_MASK,
                handler
            );
        } catch (RuntimeException error) {
            Log.w(LOG_TAG, "Could not connect", error);
        }

        if (gatt == null) {
            again("connection refused by Android");
        }
    }

    private void drop() {
        handler.removeCallbacks(late);
        handler.removeCallbacks(attempt);
        handler.removeCallbacks(measure);
        toSubscribe.clear();
        BluetoothGatt old = gatt;
        gatt = null;

        if (ready) {
            ready = false;
            listener.state(false);
        }

        if (old != null) {
            try {
                old.disconnect();
                old.close();
            } catch (RuntimeException error) {
                Log.w(LOG_TAG, "Could not close the link", error);
            }
        }
    }

    private void again(String reason) {
        drop();
        long pause = retry.next();
        Log.i(LOG_TAG, "Trying again in " + pause / 1000 + " s: " + reason);
        handler.postDelayed(attempt, pause);
    }

    private void check(boolean accepted, String step) {
        if (accepted) {
            within(STEP_LIMIT);
        } else {
            again(step + " refused by Android");
        }
    }

    /** One request at a time: Android drops the second one silently. */
    private void subscribeNext() {
        BluetoothGattCharacteristic next = toSubscribe.poll();

        if (next == null) {
            ready = true;
            retry.worked();
            listener.state(true);
            within(SILENCE_LIMIT);
            handler.postDelayed(measure, 2_000);
            return;
        }

        BluetoothGattDescriptor descriptor = next.getDescriptor(SUBSCRIPTION);

        if (descriptor == null || !gatt.setCharacteristicNotification(next, true)) {
            again("the node does not send notifications");
            return;
        }

        descriptor.setValue(BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE);
        check(gatt.writeDescriptor(descriptor), "subscription");
    }

    private final BluetoothGattCallback callback = new BluetoothGattCallback() {
        private boolean old(BluetoothGatt source) {
            return source != gatt;
        }

        @Override
        public void onConnectionStateChange(BluetoothGatt source, int status, int state) {
            if (old(source)) {
                return;
            }

            if (state == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                // A reading is longer than the 20 bytes of a link with the default size.
                check(source.requestMtu(WANTED_MTU), "packet size");
            } else if (state == BluetoothProfile.STATE_DISCONNECTED) {
                again("disconnected, status " + status);
            }
        }

        @Override
        public void onMtuChanged(BluetoothGatt source, int mtu, int status) {
            if (!old(source) && !ready) {
                check(source.discoverServices(), "search for services");
            }
        }

        @Override
        public void onServicesDiscovered(BluetoothGatt source, int status) {
            if (old(source)) {
                return;
            }

            BluetoothGattService service = source.getService(SERVICE);

            if (service == null) {
                again("the node has no such service, status " + status);
                return;
            }

            toSubscribe.clear();

            for (BluetoothGattCharacteristic item : service.getCharacteristics()) {
                if ((item.getProperties() & BluetoothGattCharacteristic.PROPERTY_NOTIFY) != 0) {
                    toSubscribe.add(item);
                }
            }

            subscribeNext();
        }

        @Override
        public void onDescriptorWrite(BluetoothGatt source, BluetoothGattDescriptor item, int status) {
            if (old(source)) {
                return;
            }

            if (status == BluetoothGatt.GATT_SUCCESS) {
                subscribeNext();
            } else {
                again("subscription failed, status " + status);
            }
        }

        @Override
        public void onCharacteristicChanged(BluetoothGatt source, BluetoothGattCharacteristic item) {
            byte[] data = item.getValue();

            if (old(source) || data == null) {
                return;
            }

            if (!encrypted(source.getDevice())) {
                again("the link is not encrypted, packet refused");
                return;
            }

            if (ready) {
                within(SILENCE_LIMIT);
            }

            listener.received(kind(item.getUuid()), data.clone());
        }

        @Override
        public void onReadRemoteRssi(BluetoothGatt source, int rssi, int status) {
            if (!old(source) && status == BluetoothGatt.GATT_SUCCESS) {
                listener.signal(rssi);
            }
        }
    };
}
