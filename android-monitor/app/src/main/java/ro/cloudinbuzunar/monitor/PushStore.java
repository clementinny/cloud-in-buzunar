package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.content.SharedPreferences;

import org.json.JSONObject;

/** Setările Firebase primite de la server și cheia cu care se deschid mesajele. */
final class PushStore {
    private static final String PREFERENCES = "cloud_push";
    private static final String[] FIELDS = {
        "project_id", "application_id", "api_key", "sender_id", "key"
    };
    private static final String HOME = "home";
    private static final String REGISTERED_AT = "registered_at";

    private PushStore() {}

    static void save(Context context, JSONObject settings) throws Exception {
        SharedPreferences.Editor editor = preferences(context).edit();

        for (String field : FIELDS) {
            editor.putString(field, settings.getString(field));
        }

        editor.apply();
        updateHome(context, settings);
    }

    static void updateHome(Context context, JSONObject source) {
        if (!source.isNull(HOME)) {
            preferences(context)
                .edit()
                .putString(HOME, source.optString(HOME))
                .apply();
        }
    }

    static String value(Context context, String field) {
        return preferences(context).getString(field, null);
    }

    static String home(Context context) {
        return value(context, HOME);
    }

    static void clear(Context context) {
        preferences(context).edit().clear().apply();
    }

    static long registeredAt(Context context) {
        return preferences(context).getLong(REGISTERED_AT, 0);
    }

    /** 0 înseamnă că adresa Firebase trebuie trimisă din nou serverului. */
    static void setRegisteredAt(Context context, long time) {
        preferences(context).edit().putLong(REGISTERED_AT, time).apply();
    }

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE);
    }
}
