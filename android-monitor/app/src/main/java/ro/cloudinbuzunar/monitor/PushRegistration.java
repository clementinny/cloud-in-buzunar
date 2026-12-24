package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.util.Log;

import com.google.android.gms.tasks.Tasks;
import com.google.firebase.FirebaseApp;
import com.google.firebase.FirebaseOptions;
import com.google.firebase.messaging.FirebaseMessaging;

import org.json.JSONObject;

import java.net.URI;
import java.util.concurrent.TimeUnit;

/**
 * Leagă aplicația de Firebase cu setările primite de la server, nu cu valori puse în APK:
 * astfel fiecare server folosește propriul proiect, iar codul public nu conține nimic privat.
 */
final class PushRegistration {
    private static final String LOG_TAG = "CloudPush";
    private static final long REFRESH_MILLIS = 15 * 60 * 1000L;

    private PushRegistration() {}

    static boolean active(Context context) {
        return PushStore.registeredAt(context) > 0;
    }

    static boolean startFirebase(Context context) {
        if (!FirebaseApp.getApps(context).isEmpty()) {
            return true;
        }

        String applicationId = PushStore.value(context, "application_id");
        String apiKey = PushStore.value(context, "api_key");

        if (applicationId == null || apiKey == null) {
            return false;
        }

        FirebaseApp.initializeApp(
            context,
            new FirebaseOptions.Builder()
                .setApplicationId(applicationId)
                .setApiKey(apiKey)
                .setProjectId(PushStore.value(context, "project_id"))
                .setGcmSenderId(PushStore.value(context, "sender_id"))
                .build()
        );
        return true;
    }

    /** Se apelează când serverul răspunde; reîmprospătează și prefixul rețelei de acasă. */
    static void sync(Context context, ApiClient api, String serverUrl) {
        long age = System.currentTimeMillis() - PushStore.registeredAt(context);

        if (isThisPhone(serverUrl) || (age >= 0 && age < REFRESH_MILLIS)) {
            return;
        }

        try {
            learnAddresses(context, api);
            JSONObject settings = api.registerPush(null);

            if (!settings.optBoolean("enabled")) {
                PushStore.clear(context);
                return;
            }

            PushStore.save(context, settings);

            if (!startFirebase(context)) {
                return;
            }

            String token = Tasks.await(
                FirebaseMessaging.getInstance().getToken(),
                15,
                TimeUnit.SECONDS
            );
            api.registerPush(token);
            PushStore.setRegisteredAt(context, System.currentTimeMillis());
        } catch (ApiClient.ApiException error) {
            if (error.status != 404) {
                Log.w(LOG_TAG, "Push registration refused", error);
            }
        } catch (Exception error) {
            Log.w(LOG_TAG, "Push registration failed", error);
        }
    }

    /** Acasă, pozele ajung la server și cu Tailscale oprit: adresa locală se află de la primul contact. */
    private static void learnAddresses(Context context, ApiClient api) {
        try {
            JSONObject target = api.photoTarget(5000);

            if (target.optBoolean("enabled")) {
                PhotoUploadStore.setAddresses(
                    context,
                    target.optJSONArray("addresses")
                );
            }
        } catch (Exception error) {
            Log.i(LOG_TAG, "The server did not say its other addresses");
        }
    }

    /** Telefonul-server vorbește cu el însuși și nu are nevoie de notificări. */
    static boolean isThisPhone(String serverUrl) {
        try {
            String host = URI.create(serverUrl.trim()).getHost();
            return "127.0.0.1".equals(host)
                || "localhost".equalsIgnoreCase(host)
                || "[::1]".equals(host);
        } catch (IllegalArgumentException error) {
            return false;
        }
    }
}
