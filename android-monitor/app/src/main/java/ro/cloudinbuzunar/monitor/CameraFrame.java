package ro.cloudinbuzunar.monitor;

import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.ImageFormat;
import android.graphics.Matrix;
import android.graphics.Rect;
import android.graphics.SurfaceTexture;
import android.graphics.YuvImage;
import android.hardware.Camera;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

/** O singură imagine: din filmarea aflată în curs sau, dacă nu se filmează, din camera frontală. */
final class CameraFrame {
    private static final String LOG_TAG = "CloudMonitor";
    private static final long EXPOSURE_MILLIS = 700;
    private static final int PREFERRED_WIDTH = 1280;

    private CameraFrame() {}

    /** Cadrul de acum al filmării în curs; înregistrarea și calitatea ei nu se schimbă. */
    static CompletableFuture<byte[]> fromRecording(
        SurfaceTexture preview,
        int width,
        int height,
        int cameraId
    ) {
        return CompletableFuture.supplyAsync(() -> {
            try {
                Camera.CameraInfo info = new Camera.CameraInfo();
                Camera.getCameraInfo(cameraId, info);
                boolean front =
                    info.facing == Camera.CameraInfo.CAMERA_FACING_FRONT;
                Matrix upright = new Matrix();

                if (front) {
                    // Previzualizarea frontală este în oglindă, filmarea nu.
                    upright.postScale(-1, 1);
                }

                upright.postRotate(info.orientation);
                return encode(
                    PreviewReader.read(preview, width, height),
                    upright
                );
            } catch (InterruptedException error) {
                Thread.currentThread().interrupt();
                return null;
            }
        });
    }

    private static CompletableFuture<byte[]> next(Camera camera, int cameraId) {
        CompletableFuture<byte[]> frame = new CompletableFuture<>();

        try {
            camera.setOneShotPreviewCallback((data, source) -> {
                try {
                    Camera.Parameters parameters = source.getParameters();
                    Camera.Size size = parameters.getPreviewSize();
                    int format = parameters.getPreviewFormat();
                    byte[] copy = data.clone();
                    CompletableFuture.runAsync(() -> {
                        try {
                            frame.complete(
                                jpeg(copy, format, size.width, size.height, cameraId)
                            );
                        } catch (RuntimeException error) {
                            frame.completeExceptionally(error);
                        }
                    });
                } catch (RuntimeException error) {
                    frame.completeExceptionally(error);
                }
            });
        } catch (RuntimeException error) {
            frame.completeExceptionally(error);
        }

        return frame;
    }

    /** Pornește camera frontală doar cât durează fotografia. */
    static byte[] fromFrontCamera(int cameraId) {
        Camera camera = null;
        SurfaceTexture texture = null;

        try {
            camera = Camera.open(cameraId);
            Camera.Parameters parameters = camera.getParameters();
            Camera.Size best = parameters.getPreviewSize();

            for (Camera.Size size : parameters.getSupportedPreviewSizes()) {
                if (size.width <= PREFERRED_WIDTH && size.width > best.width) {
                    best = size;
                }
            }

            parameters.setPreviewSize(best.width, best.height);
            camera.setParameters(parameters);
            texture = new SurfaceTexture(4103);
            camera.setPreviewTexture(texture);
            camera.startPreview();
            Thread.sleep(EXPOSURE_MILLIS);
            return await(next(camera, cameraId));
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
            return null;
        } catch (Exception error) {
            Log.w(LOG_TAG, "The picture could not be taken", error);
            return null;
        } finally {
            if (camera != null) {
                camera.release();
            }

            if (texture != null) {
                texture.release();
            }
        }
    }

    static byte[] await(CompletableFuture<byte[]> frame) {
        try {
            return frame.get(3, TimeUnit.SECONDS);
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
            return null;
        } catch (Exception error) {
            Log.w(LOG_TAG, "The camera did not deliver a picture", error);
            return null;
        }
    }

    private static byte[] jpeg(
        byte[] data,
        int format,
        int width,
        int height,
        int cameraId
    ) {
        if (format != ImageFormat.NV21) {
            throw new IllegalStateException(Say.in("Unexpected camera format", "Format de cameră neașteptat"));
        }

        ByteArrayOutputStream raw = new ByteArrayOutputStream();
        new YuvImage(data, format, width, height, null)
            .compressToJpeg(new Rect(0, 0, width, height), 92, raw);
        Bitmap picture = BitmapFactory.decodeByteArray(
            raw.toByteArray(),
            0,
            raw.size()
        );
        Camera.CameraInfo info = new Camera.CameraInfo();
        Camera.getCameraInfo(cameraId, info);
        Matrix rotation = new Matrix();
        rotation.postRotate(info.orientation);
        return encode(picture, rotation);
    }

    private static byte[] encode(Bitmap picture, Matrix rotation) {
        Bitmap upright = Bitmap.createBitmap(
            picture,
            0,
            0,
            picture.getWidth(),
            picture.getHeight(),
            rotation,
            true
        );
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        upright.compress(Bitmap.CompressFormat.JPEG, 85, output);
        return output.toByteArray();
    }
}
