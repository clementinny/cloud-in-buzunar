package ro.cloudinbuzunar.monitor;

import java.util.Locale;

/** Texts of the app: Romanian on a phone set to Romanian, English on any other. */
final class Say {
    private Say() {
    }

    static String in(String english, String romanian) {
        return "ro".equals(Locale.getDefault().getLanguage()) ? romanian : english;
    }
}
