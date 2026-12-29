package ro.cloudinbuzunar.monitor;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;

import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * Singurul loc care arată alerte. Aceeași alertă poate veni și prin Firebase, și direct de la
 * server: se afișează o singură dată. Pe Wi-Fi-ul de acasă nu se afișează nimic, în afară de
 * {@link #EVEN_AT_HOME}.
 */
final class AlertNotifier {
    private static final String CHANNEL_ID = "server_alerts";
    private static final String PREFERENCES = "shown_alerts";
    private static final String SHOWN = "ids";
    private static final int REMEMBERED = 200;
    /** The owner wants these also at home: an earthquake felt by both devices, and smoke. */
    private static final List<String> EVEN_AT_HOME = Arrays.asList(
        "room:earthquake",
        "room:earthquake:confirmed",
        "room:smoke"
    );

    private AlertNotifier() {}

    static synchronized void showServerAlert(Context context, JSONObject alert) {
        String id = alert.optString("id", alert.optString("event_id"));
        String type = alert.optString("event_type", "triggered");

        // Doar problemele noi: fără repetări și fără mesaje „s-a rezolvat”.
        if ("resolved".equals(type) || "repeated".equals(type)) {
            return;
        }

        SharedPreferences preferences = context.getSharedPreferences(
            PREFERENCES,
            Context.MODE_PRIVATE
        );
        String updated = remember(preferences.getString(SHOWN, ""), id);

        if (updated == null) {
            return;
        }

        preferences.edit().putString(SHOWN, updated).apply();
        String key = alert.optString("key", alert.optString("alert_key"));

        if (!evenAtHome(key) && HomeNetwork.isHome(context)) {
            return;
        }

        display(
            context,
            5000 + Math.floorMod(id.hashCode(), 1_000_000),
            alert.optString("title", Say.in("CloudInBuzunar alert", "Alertă CloudInBuzunar")),
            alert.optString("message", Say.in("The server reported a problem.", "Serverul a raportat o problemă."))
        );
    }

    /** Lista cu noul id la final sau `null` dacă alerta a fost deja tratată. */
    static String remember(String known, String id) {
        List<String> ids = new ArrayList<>(Arrays.asList(known.split(",")));
        ids.remove("");

        if (ids.contains(id)) {
            return null;
        }

        ids.add(id);
        return String.join(
            ",",
            ids.subList(Math.max(0, ids.size() - REMEMBERED), ids.size())
        );
    }

    static boolean evenAtHome(String key) {
        return EVEN_AT_HOME.contains(key);
    }

    static void show(Context context, int id, String title, String message) {
        if (!HomeNetwork.isHome(context)) {
            display(context, id, title, message);
        }
    }

    private static void display(Context context, int id, String title, String message) {
        createChannel(context);
        Notification notification = new Notification.Builder(
            context,
            CHANNEL_ID
        )
            .setSmallIcon(R.drawable.ic_mark)
            .setColor(context.getColor(R.color.pink))
            .setContentTitle(title)
            .setContentText(message)
            .setStyle(new Notification.BigTextStyle().bigText(message))
            .setContentIntent(
                PendingIntent.getActivity(
                    context,
                    0,
                    new Intent(context, MainActivity.class),
                    PendingIntent.FLAG_UPDATE_CURRENT
                        | PendingIntent.FLAG_IMMUTABLE
                )
            )
            .setAutoCancel(true)
            .setCategory(Notification.CATEGORY_ALARM)
            .build();
        context.getSystemService(NotificationManager.class)
            .notify(id, notification);
    }

    static void createChannel(Context context) {
        NotificationChannel channel = new NotificationChannel(
            CHANNEL_ID,
            Say.in("Server alerts", "Alerte server"),
            NotificationManager.IMPORTANCE_HIGH
        );
        channel.setDescription(
            Say.in("Tells you when the server goes down, comes back or reports a problem.", "Avertizează când serverul cade, revine sau raportează probleme.")
        );
        channel.enableVibration(true);
        context.getSystemService(NotificationManager.class)
            .createNotificationChannel(channel);
    }
}
