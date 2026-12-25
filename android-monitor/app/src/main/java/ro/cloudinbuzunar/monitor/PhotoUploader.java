package ro.cloudinbuzunar.monitor;

import android.content.ContentUris;
import android.content.Context;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;
import android.util.Log;

import org.json.JSONObject;

import java.io.FileNotFoundException;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicBoolean;

/** Trimite pe server pozele noi făcute cu camera telefonului, în ordinea în care au fost făcute. */
final class PhotoUploader {
    private static final String LOG_TAG = "CloudPhotos";
    private static final int MAX_ATTEMPTS = 4;
    private static final int CONNECT_TIMEOUT_MILLIS = 5000;

    private PhotoUploader() {}

    /** Permisiunea întreagă; „doar pozele alese” nu ajunge pentru urcarea automată. */
    static String permission() {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
            ? android.Manifest.permission.READ_MEDIA_IMAGES
            : android.Manifest.permission.READ_EXTERNAL_STORAGE;
    }

    static boolean permitted(Context context) {
        return context.checkSelfPermission(permission())
            == PackageManager.PERMISSION_GRANTED;
    }

    /** `asked`: utilizatorul a apăsat „Urcă acum” și primește mereu un răspuns, orice s-ar găsi. */
    static void run(Context context, AtomicBoolean stop, boolean asked) {
        if (!PhotoUploadStore.enabled(context)) {
            return;
        }

        if (!permitted(context)) {
            PhotoUploadStore.setNote(
                context,
                Say.in("The app no longer has access to all photos.", "Aplicația nu mai are acces la toate pozele.")
            );
            return;
        }

        String token = TokenStore.read(context);

        if (token == null) {
            PhotoUploadStore.setNote(context, Say.in("The app is not paired.", "Aplicația nu este asociată."));
            return;
        }

        try {
            Photo photo = next(context);

            if (photo == null) {
                if (asked) {
                    PhotoUploadStore.setChecked(
                        context,
                        nothingNew(
                            time("HH:mm", System.currentTimeMillis()),
                            time(
                                "dd.MM, HH:mm",
                                PhotoUploadStore.cursor(context).added * 1000
                            ),
                            connect(context, token) != null
                        )
                    );
                } else {
                    PhotoUploadStore.setNote(context, "");
                }

                return;
            }

            ApiClient api = connect(context, token);

            if (api == null) {
                PhotoUploadStore.setNote(
                    context,
                    Say.in("New photos are waiting for the home Wi-Fi or Tailscale.", "Sunt poze noi care așteaptă Wi-Fi-ul de acasă sau Tailscale.")
                );
                return;
            }

            while (
                photo != null
                && !stop.get()
                && PhotoUploadStore.enabled(context)
            ) {
                PhotoCursor before = PhotoUploadStore.cursor(context);
                PhotoUploadStore.setNote(context, Say.in("Uploading ", "Se urcă ") + photo.name + "...");
                boolean uploaded = send(context, api, photo);

                // Oprită și repornită între timp: începutul nou, pus de utilizator, rămâne.
                if (
                    !PhotoUploadStore.enabled(context)
                    || !PhotoUploadStore.cursor(context)
                        .toString()
                        .equals(before.toString())
                ) {
                    return;
                }

                PhotoUploadStore.advance(
                    context,
                    before.after(photo.added, photo.id),
                    uploaded
                );
                photo = next(context);
            }

            PhotoUploadStore.setNote(
                context,
                photo == null ? "" : Say.in("There are more photos to upload.", "Mai sunt poze de urcat.")
            );
        } catch (ApiClient.ApiException error) {
            Log.w(LOG_TAG, "The server refused the photo", error);
            PhotoUploadStore.setNote(
                context,
                error.status == 401
                    ? Say.in("The server no longer knows this phone. Pair the app again.", "Serverul nu mai recunoaște telefonul. Asociază din nou aplicația.")
                    : error.status == 507
                    ? Say.in("The server has no free space.", "Serverul nu mai are spațiu liber.")
                    : Say.in("The server refused the photo: ", "Serverul a refuzat poza: ") + error.getMessage()
            );
        } catch (Exception error) {
            Log.w(LOG_TAG, "Photo upload interrupted", error);
            PhotoUploadStore.setNote(
                context,
                Say.in("The upload was interrupted. It will resume by itself.", "Urcarea s-a întrerupt. Se reia singură.")
            );
        }
    }

    static String nothingNew(String now, String since, boolean reachable) {
        return Say.in("Checked at ", "Verificat la ") + now + Say.in(": no new camera photo since ", ": nicio poză nouă făcută cu camera după ")
            + since + ".\n"
            + (
                reachable
                    ? Say.in("The server answers. Take a photo and press again.", "Serverul răspunde. Fă o poză și apasă din nou.")
                    : Say.in("The server does not answer: turn on Tailscale or join the home Wi-Fi.", "Serverul nu răspunde: pornește Tailscale sau conectează-te la Wi-Fi-ul de acasă.")
            );
    }

    private static String time(String pattern, long millis) {
        return new SimpleDateFormat(pattern, Locale.ROOT).format(new Date(millis));
    }

    /** Prima adresă la care răspunde chiar serverul; `null` dacă nu poate fi atins acum. */
    private static ApiClient connect(Context context, String token)
        throws ApiClient.ApiException {
        for (String address : PhotoUploadStore.candidates(context)) {
            try {
                ApiClient api = new ApiClient(token, address);
                JSONObject target = api.photoTarget(CONNECT_TIMEOUT_MILLIS);

                if (target.optBoolean("enabled")) {
                    PhotoUploadStore.setAddresses(
                        context,
                        target.optJSONArray("addresses")
                    );
                    return api;
                }
            } catch (ApiClient.ApiException error) {
                if (error.status == 401) {
                    throw error;
                }

                Log.w(LOG_TAG, "Unexpected answer", error);
            } catch (Exception error) {
                Log.i(LOG_TAG, "Server not reachable at one of its addresses");
            }
        }

        return null;
    }

    /** `false`: poza a fost sărită (ștearsă între timp sau într-un format neacceptat). */
    private static boolean send(Context context, ApiClient api, Photo photo)
        throws Exception {
        try (
            ParcelFileDescriptor file = context
                .getContentResolver()
                .openFileDescriptor(photo.uri(), "r")
        ) {
            if (file == null || file.getStatSize() <= 0) {
                return false;
            }

            try (
                ParcelFileDescriptor.AutoCloseInputStream input =
                    new ParcelFileDescriptor.AutoCloseInputStream(file)
            ) {
                api.uploadPhoto(
                    input,
                    file.getStatSize(),
                    Uri.encode(photo.name),
                    photo.taken
                );
            }

            return true;
        } catch (FileNotFoundException | SecurityException error) {
            Log.i(LOG_TAG, "The photo is no longer available");
            return false;
        } catch (ApiClient.ApiException error) {
            if (
                error.status == 400
                || error.status == 413
                || error.status == 415
            ) {
                Log.w(LOG_TAG, "The photo was skipped", error);
                return false;
            }

            throw error;
        } catch (Exception error) {
            // O poză care nu poate fi citită nu trebuie să le blocheze pe următoarele.
            if (PhotoUploadStore.recordFailure(context, photo.id) >= MAX_ATTEMPTS) {
                Log.w(LOG_TAG, "The photo was skipped after several attempts", error);
                return false;
            }

            throw error;
        }
    }

    private static Photo next(Context context) {
        PhotoCursor cursor = PhotoUploadStore.cursor(context);
        String[] columns = {
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DATE_ADDED,
            MediaStore.Images.Media.DATE_TAKEN,
            MediaStore.Images.Media.DISPLAY_NAME,
        };
        // Doar ce s-a făcut cu camera: fără capturi de ecran și fără poze primite prin mesaje.
        String selection = MediaStore.Images.Media.DATE_ADDED + " >= ? AND "
            + MediaStore.Images.Media.BUCKET_DISPLAY_NAME + " IN (?, ?)";

        try (
            Cursor rows = context.getContentResolver().query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                columns,
                selection,
                new String[]{
                    Long.toString(cursor.added), "Camera", "Expert RAW"
                },
                MediaStore.Images.Media.DATE_ADDED + ", "
                    + MediaStore.Images.Media._ID
            )
        ) {
            while (rows != null && rows.moveToNext()) {
                Photo photo = new Photo(
                    rows.getLong(0),
                    rows.getLong(1),
                    rows.getLong(2),
                    rows.getString(3)
                );

                if (!cursor.handled(photo.added, photo.id)) {
                    return photo;
                }
            }
        }

        return null;
    }

    private static final class Photo {
        final long id;
        final long added;
        final long taken;
        final String name;

        Photo(long id, long added, long taken, String name) {
            this.id = id;
            this.added = added;
            this.taken = taken > 0 ? taken : added * 1000;
            this.name = name == null ? id + ".jpg" : name;
        }

        Uri uri() {
            return ContentUris.withAppendedId(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                id
            );
        }
    }
}
