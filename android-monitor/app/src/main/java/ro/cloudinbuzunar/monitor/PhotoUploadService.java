package ro.cloudinbuzunar.monitor;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.provider.MediaStore;

import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Pornită de Android când apare o poză nouă și din 15 în 15 minute, pentru pozele care au așteptat
 * o rețea din care se ajunge la server. Între rulări nu consumă nimic.
 */
public final class PhotoUploadService extends JobService {
    private static final int PERIODIC_JOB = 4101;
    private static final int NEW_PHOTO_JOB = 4102;
    private static final int NOW_JOB = 4103;
    private static final long PERIOD_MILLIS = 15 * 60 * 1000L;
    // Camera mai prelucrează poza câteva secunde după ce a apărut în bibliotecă.
    private static final long SETTLE_MILLIS = 20 * 1000L;
    private static final long MAX_SETTLE_MILLIS = 2 * 60 * 1000L;

    // Un singur fir: două rulări nu trimit niciodată aceeași poză în același timp.
    private static final ExecutorService EXECUTOR =
        Executors.newSingleThreadExecutor();

    private final Map<Integer, AtomicBoolean> running =
        new ConcurrentHashMap<>();

    /** Pune sau scoate sarcinile, după cum este pornită funcția. */
    static void schedule(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);

        if (scheduler == null) {
            return;
        }

        if (!PhotoUploadStore.enabled(context)) {
            scheduler.cancel(PERIODIC_JOB);
            scheduler.cancel(NEW_PHOTO_JOB);
            scheduler.cancel(NOW_JOB);
            return;
        }

        int network = network(context);
        JobInfo periodic = scheduler.getPendingJob(PERIODIC_JOB);

        if (periodic == null || periodic.getNetworkType() != network) {
            scheduler.schedule(
                job(context, PERIODIC_JOB, network)
                    .setPeriodic(PERIOD_MILLIS)
                    .setPersisted(true)
                    .build()
            );
        }

        JobInfo newPhoto = scheduler.getPendingJob(NEW_PHOTO_JOB);

        if (newPhoto == null || newPhoto.getNetworkType() != network) {
            scheduler.schedule(
                job(context, NEW_PHOTO_JOB, network)
                    .addTriggerContentUri(
                        new JobInfo.TriggerContentUri(
                            MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                            JobInfo.TriggerContentUri
                                .FLAG_NOTIFY_FOR_DESCENDANTS
                        )
                    )
                    .setTriggerContentUpdateDelay(SETTLE_MILLIS)
                    .setTriggerContentMaxDelay(MAX_SETTLE_MILLIS)
                    .build()
            );
        }
    }

    /** Butonul „Urcă acum”: o singură rulare, tot numai pe rețeaua aleasă de utilizator. */
    static void runNow(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);

        if (scheduler != null && PhotoUploadStore.enabled(context)) {
            scheduler.schedule(
                job(context, NOW_JOB, network(context)).build()
            );
        }
    }

    private static int network(Context context) {
        return PhotoUploadStore.wifiOnly(context)
            ? JobInfo.NETWORK_TYPE_UNMETERED
            : JobInfo.NETWORK_TYPE_ANY;
    }

    private static JobInfo.Builder job(Context context, int id, int network) {
        return new JobInfo.Builder(
            id,
            new ComponentName(context, PhotoUploadService.class)
        ).setRequiredNetworkType(network);
    }

    @Override
    public boolean onStartJob(JobParameters parameters) {
        AtomicBoolean stop = new AtomicBoolean();
        running.put(parameters.getJobId(), stop);
        EXECUTOR.execute(() -> {
            try {
                if (!stop.get()) {
                    PhotoUploader.run(this, stop);
                }
            } finally {
                running.remove(parameters.getJobId(), stop);
                jobFinished(parameters, false);
                // Sarcina „poză nouă” este de unică folosință și trebuie pusă la loc.
                schedule(getApplicationContext());
            }
        });
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters parameters) {
        AtomicBoolean stop = running.remove(parameters.getJobId());

        if (stop != null) {
            stop.set(true);
        }

        return false;
    }
}
