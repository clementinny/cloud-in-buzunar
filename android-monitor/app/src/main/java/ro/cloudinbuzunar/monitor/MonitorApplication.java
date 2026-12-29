package ro.cloudinbuzunar.monitor;

import android.app.Application;
import android.os.Build;

public final class MonitorApplication extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Thread.UncaughtExceptionHandler previousHandler =
            Thread.getDefaultUncaughtExceptionHandler();

        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> {
            CrashReporter.record(this, error);

            if (previousHandler != null) {
                previousHandler.uncaughtException(thread, error);
            }
        });

        // The process of the sensor node only listens to Bluetooth.
        if (Build.VERSION.SDK_INT >= 28 && getProcessName().endsWith(NodeService.PROCESS)) {
            return;
        }

        // Mesajele pot porni aplicația din somn: Firebase trebuie pregătit înainte.
        PushRegistration.startFirebase(this);
    }
}
