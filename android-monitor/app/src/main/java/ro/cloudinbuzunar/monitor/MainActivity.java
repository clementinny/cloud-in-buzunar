package ro.cloudinbuzunar.monitor;

import android.Manifest;
import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.transition.TransitionManager;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.animation.DecelerateInterpolator;
import android.widget.Button;
import android.widget.CompoundButton;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public final class MainActivity extends Activity {
    private static final int PERMISSION_REQUEST = 200;
    private static final int PHOTO_PERMISSION_REQUEST = 201;
    private static final int PERMISSION_ACTION_NONE = 0;
    private static final int PERMISSION_ACTION_ARM = 1;
    private static final int PERMISSION_ACTION_SERVER_WATCH = 2;

    private final ExecutorService executor = Executors.newSingleThreadExecutor();

    private LinearLayout pairingPanel;
    private LinearLayout controlPanel;
    private EditText pairingCodeInput;
    private Button pairButton;
    private Button armButton;
    private Button disarmButton;
    private Button serverWatchStartButton;
    private Button serverWatchStopButton;
    private Button openServerButton;
    private Segments cameraFacingSpinner;
    private CompoundButton motionAlertEnabled;
    private Segments serverPollIntervalSpinner;
    private Segments serverFailureThresholdSpinner;
    private ViewGroup panels;
    private StatusOrb statusOrb;
    private TextView statAlerts;
    private TextView statPhotos;
    private TextView statSource;
    private View lockedHelp;
    private View photoHelp;
    private EditText serverUrlInput;
    private TextView statusText;
    private TextView messageText;
    private TextView serverWatchStatus;
    private LinearLayout photoPanel;
    private TextView photoStatus;
    private CompoundButton photoWifiOnly;
    private Button photoToggleButton;
    private Button photoNowButton;
    private Button photoOpenButton;
    private int pendingPermissionAction = PERMISSION_ACTION_NONE;

    // Android păstrează doar o legătură slabă spre ascultător: trebuie ținut într-un câmp.
    private final SharedPreferences.OnSharedPreferenceChangeListener
        photoListener = (preferences, key) -> showPhotoState();

    private final BroadcastReceiver statusReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (!MonitorService.STATUS_ACTION.equals(intent.getAction())) {
                return;
            }

            String state = intent.getStringExtra(MonitorService.EXTRA_STATE);
            String message = intent.getStringExtra(MonitorService.EXTRA_MESSAGE);
            updateServiceState(state == null ? "stopped" : state, message);
        }
    };

    private final BroadcastReceiver serverWatchStatusReceiver =
        new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                if (
                    !ServerWatchService.STATUS_ACTION.equals(
                        intent.getAction()
                    )
                ) {
                    return;
                }

                updateServerWatchState(
                    intent.getStringExtra(ServerWatchService.EXTRA_STATE),
                    intent.getStringExtra(ServerWatchService.EXTRA_MESSAGE)
                );
            }
        };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_main);
        fillTheScreen();

        panels = findViewById(R.id.panels);
        statusOrb = findViewById(R.id.statusOrb);
        statAlerts = findViewById(R.id.statAlerts);
        statPhotos = findViewById(R.id.statPhotos);
        statSource = findViewById(R.id.statSource);
        lockedHelp = findViewById(R.id.lockedHelp);
        photoHelp = findViewById(R.id.photoHelp);

        pairingPanel = findViewById(R.id.pairingPanel);
        controlPanel = findViewById(R.id.controlPanel);
        pairingCodeInput = findViewById(R.id.pairingCodeInput);
        pairButton = findViewById(R.id.pairButton);
        armButton = findViewById(R.id.armButton);
        disarmButton = findViewById(R.id.disarmButton);
        serverWatchStartButton = findViewById(
            R.id.serverWatchStartButton
        );
        serverWatchStopButton = findViewById(
            R.id.serverWatchStopButton
        );
        openServerButton = findViewById(R.id.openServerButton);
        cameraFacingSpinner = findViewById(R.id.cameraFacingSpinner);
        motionAlertEnabled = findViewById(R.id.motionAlertEnabled);
        serverPollIntervalSpinner = findViewById(
            R.id.serverPollIntervalSpinner
        );
        serverFailureThresholdSpinner = findViewById(
            R.id.serverFailureThresholdSpinner
        );
        serverUrlInput = findViewById(R.id.serverUrlInput);
        statusText = findViewById(R.id.deviceStatus);
        messageText = findViewById(R.id.messageText);
        serverWatchStatus = findViewById(R.id.serverWatchStatus);

        photoPanel = findViewById(R.id.photoPanel);
        photoStatus = findViewById(R.id.photoStatus);
        photoWifiOnly = findViewById(R.id.photoWifiOnly);
        photoToggleButton = findViewById(R.id.photoToggleButton);
        photoNowButton = findViewById(R.id.photoNowButton);
        photoOpenButton = findViewById(R.id.photoOpenButton);

        String previousCrash = CrashReporter.consume(this);

        if (previousCrash != null) {
            messageText.setText(
                Say.in("The app stopped before: ", "Aplicația s-a oprit anterior: ") + previousCrash
            );
        }

        ((TextView) findViewById(R.id.versionText)).setText("// ANDROID LINK · v" + version());
        cameraFacingSpinner.setOptions(
            Say.in("Main", "Principală"), Say.in("Front", "Frontală")
        );
        cameraFacingSpinner.setSelection(
            "user".equals(MonitorStateStore.cameraFacing(this)) ? 1 : 0
        );
        motionAlertEnabled.setChecked(
            MonitorStateStore.motionAlertEnabled(this)
        );
        configureServerWatchControls();

        pairButton.setOnClickListener(view -> pairDevice());
        armButton.setOnClickListener(view -> requestPermissionsAndArm());
        disarmButton.setOnClickListener(view -> disarm());
        serverWatchStartButton.setOnClickListener(
            view -> requestNotificationAndStartServerWatch()
        );
        serverWatchStopButton.setOnClickListener(
            view -> stopServerWatch()
        );
        openServerButton.setOnClickListener(view -> openServerInBrowser(""));
        photoWifiOnly.setChecked(PhotoUploadStore.wifiOnly(this));
        photoWifiOnly.setOnCheckedChangeListener((view, checked) -> {
            PhotoUploadStore.setWifiOnly(this, checked);
            PhotoUploadService.schedule(this);
        });
        photoToggleButton.setOnClickListener(view -> togglePhotos());
        photoNowButton.setOnClickListener(
            view -> PhotoUploadService.runNow(this)
        );
        photoOpenButton.setOnClickListener(view -> openServerInBrowser("/media"));

        boolean paired = TokenStore.read(this) != null;
        // Adresa e cerută la asociere; după aceea setările stau strânse.
        foldable(R.id.connectionHeading, R.id.connectionBody, !paired);
        foldable(R.id.sourceHeading, R.id.sourceBody, false);
        showPairingState();
        enter();
    }

    /** Fundalul ajunge sub barele sistemului, iar textele și tastatura nu se acoperă. */
    private void fillTheScreen() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return;
        }

        getWindow().setDecorFitsSystemWindows(false);
        getWindow().setStatusBarColor(Color.TRANSPARENT);
        getWindow().setNavigationBarColor(Color.TRANSPARENT);
        findViewById(R.id.screen).setOnApplyWindowInsetsListener((view, insets) -> {
            Insets free = insets.getInsets(
                WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout()
                    | WindowInsets.Type.ime()
            );
            findViewById(R.id.content).setPadding(free.left, free.top, free.right, free.bottom);
            return WindowInsets.CONSUMED;
        });
    }

    private String version() {
        try {
            return getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
        } catch (PackageManager.NameNotFoundException error) {
            return "?";
        }
    }

    private void foldable(int headingId, int bodyId, boolean open) {
        View heading = findViewById(headingId);
        View body = findViewById(bodyId);
        heading.setOnClickListener(view -> {
            TransitionManager.beginDelayedTransition(panels);
            fold(heading, body, body.getVisibility() != View.VISIBLE);
        });
        fold(heading, body, open);
    }

    private void fold(View heading, View body, boolean open) {
        heading.setActivated(open);
        body.setVisibility(open ? View.VISIBLE : View.GONE);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            heading.setStateDescription(
                open ? Say.in("open", "deschis") : Say.in("closed", "închis")
            );
        }
    }

    /** Panourile urcă la locul lor, unul după altul, la deschiderea aplicației. */
    private void enter() {
        if (!ValueAnimator.areAnimatorsEnabled()) {
            return;
        }

        float distance = 26 * getResources().getDisplayMetrics().density;

        for (int index = 0; index < panels.getChildCount(); index++) {
            View panel = panels.getChildAt(index);
            panel.setAlpha(0);
            panel.setTranslationY(distance);
            panel.animate().alpha(1).translationY(0)
                .setStartDelay(60L * index).setDuration(420)
                .setInterpolator(new DecelerateInterpolator(2));
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        IntentFilter filter = new IntentFilter(MonitorService.STATUS_ACTION);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(statusReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            registerReceiver(statusReceiver, filter);
        }

        IntentFilter serverFilter = new IntentFilter(
            ServerWatchService.STATUS_ACTION
        );

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(
                serverWatchStatusReceiver,
                serverFilter,
                Context.RECEIVER_NOT_EXPORTED
            );
        } else {
            registerReceiver(serverWatchStatusReceiver, serverFilter);
        }

        updateServiceState(
            MonitorService.currentState,
            MonitorService.currentMessage
        );
        updateServerWatchState(
            ServerWatchService.currentState,
            ServerWatchService.currentMessage
        );

        PhotoUploadStore.preferences(this)
            .registerOnSharedPreferenceChangeListener(photoListener);
        PhotoUploadService.schedule(this);
        showPhotoState();

        if (ServerMonitorSettingsStore.monitoringEnabled(this)) {
            startForegroundService(
                new Intent(this, ServerWatchService.class)
                    .setAction(ServerWatchService.ACTION_START)
            );
        }
    }

    @Override
    protected void onStop() {
        unregisterReceiver(statusReceiver);
        unregisterReceiver(serverWatchStatusReceiver);
        PhotoUploadStore.preferences(this)
            .unregisterOnSharedPreferenceChangeListener(photoListener);
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        executor.shutdownNow();
        super.onDestroy();
    }

    private void showPairingState() {
        boolean paired = TokenStore.read(this) != null;
        pairingPanel.setVisibility(paired ? View.GONE : View.VISIBLE);
        controlPanel.setVisibility(paired ? View.VISIBLE : View.GONE);

        if (paired) {
            statusText.setText(Say.in("App paired · source disarmed", "Aplicație asociată · sursa este dezarmată"));
        }

        showPhotoState();
    }

    private void showPhotoState() {
        // Telefonul-server nu își trimite pozele lui însuși.
        boolean available = TokenStore.read(this) != null
            && !PushRegistration.isThisPhone(
                ServerMonitorSettingsStore.serverUrl(this)
            );
        boolean enabled = PhotoUploadStore.enabled(this);
        photoPanel.setVisibility(available ? View.VISIBLE : View.GONE);
        photoToggleButton.setText(
            enabled ? Say.in("Stop uploading photos", "Oprește urcarea pozelor") : Say.in("Start uploading photos", "Pornește urcarea pozelor")
        );
        photoNowButton.setVisibility(enabled ? View.VISIBLE : View.GONE);
        photoHelp.setVisibility(enabled ? View.GONE : View.VISIBLE);
        statPhotos.setText(
            enabled ? String.valueOf(PhotoUploadStore.count(this)) : Say.in("OFF", "OPRIT")
        );
        statPhotos.setTextColor(getColor(enabled ? R.color.green : R.color.text_secondary));

        if (!enabled) {
            photoStatus.setText(Say.in("Off · nothing is uploaded", "Oprit · nu se urcă nimic"));
            return;
        }

        int count = PhotoUploadStore.count(this);
        StringBuilder text = new StringBuilder(Say.in("On · ", "Pornit · ")).append(
            count == 0
                ? Say.in("waiting for the first photo", "aștept prima poză")
                : count == 1 ? Say.in("one photo uploaded", "o poză urcată") : count + Say.in(" photos uploaded", " poze urcate")
        );

        if (count > 0) {
            text.append(Say.in(" · the last on ", " · ultima la ")).append(
                new SimpleDateFormat("dd.MM, HH:mm", Locale.ROOT).format(
                    new Date(PhotoUploadStore.lastAt(this))
                )
            );
        }

        String note = PhotoUploadStore.note(this);

        if (!note.isEmpty()) {
            text.append('\n').append(note);
        }

        String checked = PhotoUploadStore.checked(this);

        if (!checked.isEmpty()) {
            text.append('\n').append(checked);
        }

        photoStatus.setText(text);
    }

    private void togglePhotos() {
        if (PhotoUploadStore.enabled(this)) {
            PhotoUploadStore.disable(this);
            PhotoUploadService.schedule(this);
            return;
        }

        if (PhotoUploader.permitted(this)) {
            enablePhotos();
            return;
        }

        // Cerute împreună, Android 14+ arată și varianta „doar unele poze”, pe care o recunoaștem.
        requestPermissions(
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
                ? new String[]{
                    PhotoUploader.permission(),
                    Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED
                }
                : new String[]{PhotoUploader.permission()},
            PHOTO_PERMISSION_REQUEST
        );
    }

    private void enablePhotos() {
        PhotoUploadStore.enable(this);
        PhotoUploadService.schedule(this);
        PhotoUploadService.runNow(this);
        messageText.setText(Say.in("From now on, new photos go to the server by themselves.", "De acum, pozele noi se urcă singure pe server."));
    }

    private void pairDevice() {
        String code = pairingCodeInput.getText().toString().trim();

        if (code.isEmpty()) {
            messageText.setText(Say.in("Enter the code made in the dashboard.", "Introdu codul generat în dashboard."));
            return;
        }

        pairButton.setEnabled(false);
        messageText.setText(Say.in("Pairing the app...", "Se asociază aplicația..."));
        String deviceName = Build.MANUFACTURER + " " + Build.MODEL;
        final String serverUrl;

        try {
            serverUrl = ApiClient.normalizeServerUrl(
                serverUrlInput.getText().toString()
            );
        } catch (IllegalArgumentException error) {
            pairButton.setEnabled(true);
            messageText.setText(error.getMessage());
            return;
        }

        executor.execute(() -> {
            try {
                String token = ApiClient.pair(
                    serverUrl,
                    code,
                    deviceName.trim()
                );
                TokenStore.save(this, token);
                ServerMonitorSettingsStore.setServerUrl(this, serverUrl);

                runOnUiThread(() -> {
                    pairingCodeInput.setText("");
                    pairButton.setEnabled(true);
                    messageText.setText(
                        Say.in("Paired. You can arm the monitor now.", "Asociere reușită. Acum poți arma monitorul.")
                    );
                    showPairingState();
                });
            } catch (Exception error) {
                runOnUiThread(() -> {
                    pairButton.setEnabled(true);
                    messageText.setText(
                        Say.in("Pairing failed: ", "Asocierea a eșuat: ") + error.getMessage()
                    );
                });
            }
        });
    }

    private void requestPermissionsAndArm() {
        pendingPermissionAction = PERMISSION_ACTION_ARM;
        List<String> missing = new ArrayList<>();

        if (checkSelfPermission(Manifest.permission.CAMERA)
            != PackageManager.PERMISSION_GRANTED) {
            missing.add(Manifest.permission.CAMERA);
        }

        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO)
            != PackageManager.PERMISSION_GRANTED) {
            missing.add(Manifest.permission.RECORD_AUDIO);
        }

        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
            && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED
        ) {
            missing.add(Manifest.permission.POST_NOTIFICATIONS);
        }

        if (!missing.isEmpty()) {
            requestPermissions(
                missing.toArray(new String[0]),
                PERMISSION_REQUEST
            );
            return;
        }

        pendingPermissionAction = PERMISSION_ACTION_NONE;
        arm();
    }

    private void requestNotificationAndStartServerWatch() {
        pendingPermissionAction = PERMISSION_ACTION_SERVER_WATCH;

        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
            && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(
                new String[]{Manifest.permission.POST_NOTIFICATIONS},
                PERMISSION_REQUEST
            );
            return;
        }

        pendingPermissionAction = PERMISSION_ACTION_NONE;
        startServerWatch();
    }

    @Override
    public void onRequestPermissionsResult(
        int requestCode,
        String[] permissions,
        int[] grantResults
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);

        if (requestCode == PHOTO_PERMISSION_REQUEST) {
            if (PhotoUploader.permitted(this)) {
                enablePhotos();
            } else {
                messageText.setText(
                    Say.in("For automatic upload choose “Allow all” for photos. If the question no longer appears: Settings, Apps, CloudInBuzunar Monitor, Permissions.", "Pentru urcarea automată alege „Permite tot” la poze. Dacă întrebarea nu mai apare: Setări, Aplicații, CloudInBuzunar Monitor, Permisiuni.")
                );
            }
            return;
        }

        if (requestCode != PERMISSION_REQUEST) {
            return;
        }

        for (int result : grantResults) {
            if (result != PackageManager.PERMISSION_GRANTED) {
                messageText.setText(
                    Say.in("Camera, microphone and notifications have to be allowed.", "Camera, microfonul și notificările trebuie permise.")
                );
                pendingPermissionAction = PERMISSION_ACTION_NONE;
                return;
            }
        }

        int action = pendingPermissionAction;
        pendingPermissionAction = PERMISSION_ACTION_NONE;

        if (action == PERMISSION_ACTION_SERVER_WATCH) {
            startServerWatch();
        } else if (action == PERMISSION_ACTION_ARM) {
            arm();
        }
    }

    private void arm() {
        String token = TokenStore.read(this);

        if (token == null) {
            showPairingState();
            return;
        }

        String facing = cameraFacingSpinner.getSelectedItemPosition() == 0
            ? "environment"
            : "user";
        Intent serviceIntent = new Intent(this, MonitorService.class)
            .setAction(MonitorService.ACTION_ARM)
            .putExtra(MonitorService.EXTRA_CAMERA_FACING, facing)
            .putExtra(
                MonitorService.EXTRA_MOTION_ALERT_ENABLED,
                motionAlertEnabled.isChecked()
            );
        startForegroundService(serviceIntent);
        startServerWatch();
        updateServiceState("starting", Say.in("Starting the service...", "Se pornește serviciul..."));
    }

    private void configureServerWatchControls() {
        serverUrlInput.setText(
            ServerMonitorSettingsStore.serverUrl(this)
        );
        serverPollIntervalSpinner.setOptions("30 s", "60 s", "2 min");
        int interval =
            ServerMonitorSettingsStore.pollIntervalSeconds(this);
        serverPollIntervalSpinner.setSelection(
            interval == 30 ? 0 : interval == 120 ? 2 : 1
        );

        serverFailureThresholdSpinner.setOptions("2", "3", "5");
        int threshold =
            ServerMonitorSettingsStore.failureThreshold(this);
        serverFailureThresholdSpinner.setSelection(
            threshold == 2 ? 0 : threshold == 5 ? 2 : 1
        );
    }

    private void startServerWatch() {
        final String serverUrl;

        try {
            serverUrl = ApiClient.normalizeServerUrl(
                serverUrlInput.getText().toString()
            );
        } catch (IllegalArgumentException error) {
            messageText.setText(error.getMessage());
            return;
        }

        int intervalPosition =
            serverPollIntervalSpinner.getSelectedItemPosition();
        int interval = intervalPosition == 0
            ? 30
            : intervalPosition == 2 ? 120 : 60;
        int thresholdPosition =
            serverFailureThresholdSpinner.getSelectedItemPosition();
        int threshold = thresholdPosition == 0
            ? 2
            : thresholdPosition == 2 ? 5 : 3;
        ServerMonitorSettingsStore.setServerUrl(this, serverUrl);
        ServerMonitorSettingsStore.setPollIntervalSeconds(this, interval);
        ServerMonitorSettingsStore.setFailureThreshold(this, threshold);
        ServerMonitorSettingsStore.setMonitoringEnabled(this, true);
        startForegroundService(
            new Intent(this, ServerWatchService.class)
                .setAction(ServerWatchService.ACTION_START)
        );
        updateServerWatchState(
            "checking",
            Say.in("Checking the server ", "Se verifică serverul ") + serverUrl
        );
    }

    private void stopServerWatch() {
        ServerMonitorSettingsStore.setMonitoringEnabled(this, false);
        startService(
            new Intent(this, ServerWatchService.class)
                .setAction(ServerWatchService.ACTION_STOP)
        );
        updateServerWatchState(
            "stopped",
            Say.in("Server monitoring is off.", "Monitorizarea serverului este oprită.")
        );
    }

    private void openServerInBrowser(String path) {
        final String serverUrl;

        try {
            serverUrl = ApiClient.normalizeServerUrl(
                serverUrlInput.getText().toString()
            );
        } catch (IllegalArgumentException error) {
            messageText.setText(error.getMessage());
            return;
        }

        ServerMonitorSettingsStore.setServerUrl(this, serverUrl);
        Intent browserIntent = new Intent(
            Intent.ACTION_VIEW,
            Uri.parse(serverUrl + path)
        );
        browserIntent.addCategory(Intent.CATEGORY_BROWSABLE);

        try {
            startActivity(browserIntent);
        } catch (ActivityNotFoundException error) {
            messageText.setText(
                Say.in("There is no browser on this phone.", "Nu există un browser disponibil pe acest telefon.")
            );
        }
    }

    private void updateServerWatchState(String state, String message) {
        boolean enabled =
            ServerMonitorSettingsStore.monitoringEnabled(this);
        serverWatchStartButton.setVisibility(enabled ? View.GONE : View.VISIBLE);
        serverWatchStopButton.setVisibility(enabled ? View.VISIBLE : View.GONE);
        lockedHelp.setVisibility(enabled ? View.VISIBLE : View.GONE);
        serverUrlInput.setEnabled(!enabled);
        serverPollIntervalSpinner.setEnabled(!enabled);
        serverFailureThresholdSpinner.setEnabled(!enabled);
        openServerButton.setEnabled(true);

        String label;
        String word;
        int tone;

        if ("online".equals(state)) {
            word = "ONLINE";
            tone = R.color.green;
            label = Say.in("Server online · alerts are on", "Server online · alertele sunt active");
        } else if ("offline".equals(state)) {
            word = "OFFLINE";
            tone = R.color.danger;
            label = Say.in("SERVER UNAVAILABLE · still checking", "SERVER INDISPONIBIL · verificările continuă");
        } else if ("paused".equals(state)) {
            boolean push = PushRegistration.active(this);
            word = push ? Say.in("GUARDED", "PĂZIT") : Say.in("PAUSED", "ÎN PAUZĂ");
            tone = push ? R.color.cyan : R.color.yellow;
            label = push
                ? Say.in("Alerts come over the internet, also without Tailscale", "Alertele vin prin internet, și fără Tailscale")
                : Say.in("Paused · turn on Tailscale for alerts", "În pauză · pornește Tailscale pentru alerte");
        } else if ("checking".equals(state) || enabled) {
            word = Say.in("SCAN", "VERIFIC");
            tone = R.color.cyan;
            label = Say.in("Checking the server...", "Se verifică serverul...");
        } else {
            word = Say.in("OFF", "OPRIT");
            tone = R.color.text_secondary;
            label = Say.in("Server alerts are off", "Alertele pentru server sunt oprite");
        }

        serverWatchStatus.setText(label);
        statusOrb.show("SERVER", word, getColor(tone), enabled);
        statAlerts.setText(enabled ? Say.in("ON", "PORNIT") : Say.in("OFF", "OPRIT"));
        statAlerts.setTextColor(getColor(enabled ? R.color.green : R.color.text_secondary));

        if (message != null && !message.isEmpty()) {
            messageText.setText(message);
        }
    }

    private void disarm() {
        Intent serviceIntent = new Intent(this, MonitorService.class)
            .setAction(MonitorService.ACTION_DISARM);
        startService(serviceIntent);
        updateServiceState("stopped", Say.in("The source was disarmed.", "Sursa a fost dezarmată."));
    }

    private void updateServiceState(String state, String message) {
        boolean running = !"stopped".equals(state);
        armButton.setVisibility(running ? View.GONE : View.VISIBLE);
        disarmButton.setVisibility(running ? View.VISIBLE : View.GONE);
        cameraFacingSpinner.setEnabled(!running);
        motionAlertEnabled.setEnabled(!running);

        String label;
        String word = Say.in("OFF", "OPRIT");
        int tone = R.color.text_secondary;

        switch (state) {
            case "armed":
                word = Say.in("ARMED", "ARMAT");
                tone = R.color.cyan;
                label = Say.in("ARMED · camera and microphone are off", "ARMAT · camera și microfonul sunt oprite");
                break;
            case "starting":
                word = "...";
                tone = R.color.yellow;
                label = Say.in("Camera and microphone are starting...", "Camera și microfonul pornesc...");
                break;
            case "live":
                word = "LIVE";
                tone = R.color.pink;
                label = Say.in("LIVE · camera and microphone are on", "LIVE · camera și microfonul sunt active");
                break;
            case "error":
                word = Say.in("ERROR", "EROARE");
                tone = R.color.danger;
                label = Say.in("Monitoring error", "Eroare de monitorizare");
                break;
            default:
                label = Say.in("App paired · source disarmed", "Aplicație asociată · sursa este dezarmată");
                break;
        }

        statusText.setText(label);
        statSource.setText(word);
        statSource.setTextColor(getColor(tone));

        if (message != null && !message.isEmpty()) {
            messageText.setText(message);
        }
    }
}
