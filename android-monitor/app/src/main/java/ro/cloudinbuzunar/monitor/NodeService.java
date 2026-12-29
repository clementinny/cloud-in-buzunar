package ro.cloudinbuzunar.monitor;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.util.Log;

import org.json.JSONObject;

import java.util.List;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

/**
 * Passes on to the server what the sensor node in the room sends.
 *
 * It runs in a process of its own (see the manifest): whatever happens to Bluetooth, the camera
 * and the recording live in another one.
 */
public final class NodeService extends Service implements NodeLink.Listener {
    static final String PROCESS = ":node";

    private static final String LOG_TAG = "CloudNode";
    private static final String CHANNEL = "sensor_node";
    private static final int NOTIFICATION = 3300;
    private static final long SEND_SECONDS = 10;
    /** The characteristic of the readings that come every ten seconds. */
    private static final int READING = 2;
    /** Hundreds of small parts, sent together in the next round. */
    private static final int NODE_WAVE = 5;

    private final ScheduledExecutorService sender = Executors.newSingleThreadScheduledExecutor();
    private final NodeOutbox outbox = new NodeOutbox();
    private volatile Integer rssi;
    private NodeLink link;
    private ShakeWatch shakes;
    private PowerManager.WakeLock wakeLock;
    private String token;
    private int failures;

    /** Only on the phone that is paired with a node; elsewhere nothing happens. */
    static void startIfPaired(Context context) {
        try {
            if (NodeLink.find(context) != null) {
                context.startForegroundService(new Intent(context, NodeService.class));
            }
        } catch (RuntimeException error) {
            Log.w(LOG_TAG, "The node service was not started", error);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        showNotification(Say.in("Looking for the sensor node", "Caut nodul de senzori"));

        if (link == null) {
            PowerManager power = getSystemService(PowerManager.class);
            wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "cloud:node");
            wakeLock.acquire();
            link = new NodeLink(this, this);
            link.start();
            shakes = new ShakeWatch(this, this::keep);
            shakes.start();
            sender.scheduleWithFixedDelay(this::send, 2, SEND_SECONDS, TimeUnit.SECONDS);
        }

        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        if (link != null) {
            link.stop();
            shakes.stop();
        }

        sender.shutdownNow();

        if (wakeLock != null && wakeLock.isHeld()) {
            wakeLock.release();
        }

        super.onDestroy();
    }

    @Override
    public void received(int kind, byte[] data) {
        keep(kind, System.currentTimeMillis(), data);
    }

    private void keep(int kind, long at, byte[] data) {
        outbox.add(new NodeOutbox.Packet(kind, at, data));

        // Readings can wait for the next round; something that happened cannot.
        if (kind != READING && kind != NODE_WAVE) {
            try {
                sender.execute(this::send);
            } catch (RejectedExecutionException stopping) {
                Log.i(LOG_TAG, "The service is stopping");
            }
        }
    }

    @Override
    public void signal(int value) {
        rssi = value;
    }

    @Override
    public void state(boolean connected) {
        showNotification(
            connected
                ? Say.in("The sensor node is connected", "Nodul de senzori este conectat")
                : Say.in("Looking for the sensor node", "Caut nodul de senzori")
        );
    }

    /** An exception here would silently end all later runs. */
    private void send() {
        try {
            for (
                List<NodeOutbox.Packet> batch = outbox.next();
                !batch.isEmpty();
                batch = outbox.next()
            ) {
                if (token == null) {
                    token = TokenStore.peek(this);
                }

                if (token == null) {
                    return;
                }

                JSONObject answer = new ApiClient(
                    token,
                    ServerMonitorSettingsStore.serverUrl(this)
                ).reportNode(NodeOutbox.body(batch, rssi));
                outbox.sent(batch);
                failures = 0;
                JSONObject write = answer.optJSONObject("write");
                byte[] data = write == null ? null : NodeOutbox.bytes(write.optString("d"));

                if (data != null) {
                    link.write(write.optInt("c"), data);
                }
            }
        } catch (ApiClient.ApiException error) {
            // The phone may have been paired again: the token is read once more.
            token = null;
            note(error);

            if (error.status == 400) {
                // Sending the same again would never succeed.
                outbox.sent(outbox.next());
            }
        } catch (Exception error) {
            note(error);
        }
    }

    private void note(Exception error) {
        if (failures++ % 30 == 0) {
            Log.w(LOG_TAG, outbox.size() + " packets wait for the server", error);
        }
    }

    private void showNotification(String text) {
        NotificationManager manager = getSystemService(NotificationManager.class);
        NotificationChannel channel = new NotificationChannel(
            CHANNEL,
            Say.in("Sensor node", "Nod de senzori"),
            NotificationManager.IMPORTANCE_MIN
        );
        manager.createNotificationChannel(channel);
        Notification notification = new Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_mark)
            .setColor(getColor(R.color.cyan))
            .setContentTitle(Say.in("CloudInBuzunar · room sensors", "CloudInBuzunar · senzorii din cameră"))
            .setContentText(text)
            .setContentIntent(
                PendingIntent.getActivity(
                    this,
                    0,
                    new Intent(this, MainActivity.class),
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
                )
            )
            .setOngoing(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .build();

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIFICATION,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            );
        } else {
            startForeground(NOTIFICATION, notification);
        }
    }
}
