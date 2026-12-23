package ro.cloudinbuzunar.monitor;

import android.util.Log;

import com.google.firebase.messaging.FirebaseMessagingService;
import com.google.firebase.messaging.RemoteMessage;

import org.json.JSONObject;

/** Primește alertele prin internet, și cu Tailscale oprit. */
public final class PushService extends FirebaseMessagingService {
    private static final String LOG_TAG = "CloudPush";

    @Override
    public void onNewToken(String token) {
        // Serverul poate fi atins doar prin Tailscale: adresa nouă pleacă la următoarea verificare.
        PushStore.setRegisteredAt(this, 0);
    }

    @Override
    public void onMessageReceived(RemoteMessage message) {
        String packet = message.getData().get("p");
        String key = PushStore.value(this, "key");

        if (packet == null || key == null) {
            return;
        }

        try {
            JSONObject alert = new JSONObject(PushCrypto.open(key, packet));
            PushStore.updateHome(this, alert);

            if (ServerMonitorSettingsStore.monitoringEnabled(this)) {
                AlertNotifier.showServerAlert(this, alert);
            }
        } catch (Exception error) {
            Log.w(LOG_TAG, "Unreadable push message", error);
        }
    }
}
