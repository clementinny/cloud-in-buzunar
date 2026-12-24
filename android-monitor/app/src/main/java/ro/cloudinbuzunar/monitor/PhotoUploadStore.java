package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.content.SharedPreferences;

import org.json.JSONArray;

import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/** Urcarea pozelor: oprită până când o pornește utilizatorul. */
final class PhotoUploadStore {
    private static final String PREFERENCES = "photo_upload";
    private static final String ENABLED = "enabled";
    private static final String WIFI_ONLY = "wifi_only";
    private static final String CURSOR = "cursor";
    private static final String COUNT = "count";
    private static final String LAST_AT = "last_at";
    private static final String NOTE = "note";
    private static final String CHECKED = "checked";
    private static final String ADDRESSES = "addresses";
    private static final String FAILED = "failed";

    private PhotoUploadStore() {}

    static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE);
    }

    static boolean enabled(Context context) {
        return preferences(context).getBoolean(ENABLED, false);
    }

    /** La pornire se iau doar pozele făcute de acum înainte. */
    static void enable(Context context) {
        preferences(context)
            .edit()
            .putBoolean(ENABLED, true)
            .putString(
                CURSOR,
                PhotoCursor.startingAt(System.currentTimeMillis() / 1000)
                    .toString()
            )
            .putString(NOTE, "")
            .remove(CHECKED)
            .remove(FAILED)
            .apply();
    }

    static void disable(Context context) {
        preferences(context)
            .edit()
            .putBoolean(ENABLED, false)
            .putString(NOTE, "")
            .remove(CHECKED)
            .apply();
    }

    static boolean wifiOnly(Context context) {
        return preferences(context).getBoolean(WIFI_ONLY, true);
    }

    static void setWifiOnly(Context context, boolean wifiOnly) {
        preferences(context).edit().putBoolean(WIFI_ONLY, wifiOnly).apply();
    }

    static PhotoCursor cursor(Context context) {
        PhotoCursor cursor = PhotoCursor.parse(
            preferences(context).getString(CURSOR, null)
        );
        return cursor == null
            ? PhotoCursor.startingAt(System.currentTimeMillis() / 1000)
            : cursor;
    }

    static void advance(Context context, PhotoCursor cursor, boolean uploaded) {
        SharedPreferences preferences = preferences(context);
        SharedPreferences.Editor editor = preferences
            .edit()
            .putString(CURSOR, cursor.toString())
            .remove(FAILED);

        if (uploaded) {
            editor
                .remove(CHECKED)
                .putInt(COUNT, preferences.getInt(COUNT, 0) + 1)
                .putLong(LAST_AT, System.currentTimeMillis());
        }

        editor.apply();
    }

    /** De câte ori la rând a eșuat această poză. */
    static int recordFailure(Context context, long id) {
        String[] previous = preferences(context)
            .getString(FAILED, "")
            .split(":");
        int count = previous.length == 2 && previous[0].equals("" + id)
            ? Integer.parseInt(previous[1]) + 1
            : 1;
        preferences(context)
            .edit()
            .putString(FAILED, id + ":" + count)
            .apply();
        return count;
    }

    static int count(Context context) {
        return preferences(context).getInt(COUNT, 0);
    }

    static long lastAt(Context context) {
        return preferences(context).getLong(LAST_AT, 0);
    }

    static String note(Context context) {
        return preferences(context).getString(NOTE, "");
    }

    static void setNote(Context context, String note) {
        preferences(context).edit().putString(NOTE, note).apply();
    }

    /** Rezultatul ultimei apăsări pe „Urcă acum”; rămâne pe ecran până la următoarea poză urcată. */
    static String checked(Context context) {
        return preferences(context).getString(CHECKED, "");
    }

    static void setChecked(Context context, String result) {
        preferences(context)
            .edit()
            .putString(NOTE, "")
            .putString(CHECKED, result)
            .apply();
    }

    static void setAddresses(Context context, JSONArray addresses) {
        List<String> found = new ArrayList<>();

        for (int index = 0; addresses != null && index < addresses.length(); index++) {
            found.add(addresses.optString(index));
        }

        preferences(context)
            .edit()
            .putString(ADDRESSES, String.join("\n", found))
            .apply();
    }

    static List<String> candidates(Context context) {
        return candidates(
            ServerMonitorSettingsStore.serverUrl(context),
            preferences(context).getString(ADDRESSES, "")
        );
    }

    /**
     * Adresa aleasă de utilizator, apoi celelalte adrese spuse de server: acasă merge și cea din
     * rețeaua locală, fără Tailscale. Doar https, ca un alt aparat cu aceeași adresă, într-un
     * Wi-Fi străin, să nu poată primi nici codul de acces, nici pozele.
     */
    static List<String> candidates(String configured, String others) {
        Set<String> found = new LinkedHashSet<>();
        found.add(configured);

        for (String address : others.split("\n")) {
            if (address.toLowerCase(Locale.ROOT).startsWith("https://")) {
                found.add(address);
            }
        }

        return new ArrayList<>(found);
    }
}
