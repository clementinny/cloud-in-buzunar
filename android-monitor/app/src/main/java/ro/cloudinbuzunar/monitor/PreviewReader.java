package ro.cloudinbuzunar.monitor;

import android.graphics.Bitmap;
import android.graphics.SurfaceTexture;
import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLSurface;
import android.opengl.GLES11Ext;
import android.opengl.GLES20;
import android.os.SystemClock;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.FloatBuffer;

/**
 * Citește un cadru din previzualizarea camerei în timp ce MediaRecorder filmează. Android nu
 * permite „preview callbacks” în timpul înregistrării, dar previzualizarea ajunge oricum
 * într-un SurfaceTexture; aici i se citește conținutul, fără nicio comandă către cameră.
 */
final class PreviewReader {
    private static final long FRESH_NANOS = 200_000_000L;
    private static final long WAIT_MILLIS = 2000;
    private static final String VERTEX =
        "attribute vec4 position; attribute vec4 corner; uniform mat4 matrix;"
            + "varying vec2 point; void main() { gl_Position = position;"
            + "point = (matrix * corner).xy; }";
    private static final String FRAGMENT =
        "#extension GL_OES_EGL_image_external : require\n"
            + "precision mediump float; varying vec2 point;"
            + "uniform samplerExternalOES image;"
            + "void main() { gl_FragColor = texture2D(image, point); }";

    private PreviewReader() {}

    /** Textura trebuie creată „detașată” (`new SurfaceTexture(false)`). */
    static synchronized Bitmap read(SurfaceTexture source, int width, int height)
        throws InterruptedException {
        EGLDisplay display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
        int[] version = new int[2];
        check(EGL14.eglInitialize(display, version, 0, version, 1), "eglInitialize");
        EGLContext context = EGL14.EGL_NO_CONTEXT;
        EGLSurface surface = EGL14.EGL_NO_SURFACE;
        boolean attached = false;

        try {
            EGLConfig[] configs = new EGLConfig[1];
            int[] count = new int[1];
            check(
                EGL14.eglChooseConfig(
                    display,
                    new int[] {
                        EGL14.EGL_RED_SIZE, 8,
                        EGL14.EGL_GREEN_SIZE, 8,
                        EGL14.EGL_BLUE_SIZE, 8,
                        EGL14.EGL_ALPHA_SIZE, 8,
                        EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
                        EGL14.EGL_SURFACE_TYPE, EGL14.EGL_PBUFFER_BIT,
                        EGL14.EGL_NONE
                    },
                    0, configs, 0, 1, count, 0
                ) && count[0] > 0,
                "eglChooseConfig"
            );
            context = EGL14.eglCreateContext(
                display,
                configs[0],
                EGL14.EGL_NO_CONTEXT,
                new int[] {EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE},
                0
            );
            surface = EGL14.eglCreatePbufferSurface(
                display,
                configs[0],
                new int[] {
                    EGL14.EGL_WIDTH, width, EGL14.EGL_HEIGHT, height, EGL14.EGL_NONE
                },
                0
            );
            check(
                EGL14.eglMakeCurrent(display, surface, surface, context),
                "eglMakeCurrent"
            );
            int[] texture = new int[1];
            GLES20.glGenTextures(1, texture, 0);
            source.attachToGLContext(texture[0]);
            attached = true;
            waitForFreshFrame(source);
            return draw(source, texture[0], width, height);
        } finally {
            if (attached) {
                try {
                    source.detachFromGLContext();
                } catch (RuntimeException ignored) {
                    // Înregistrarea s-a încheiat între timp și textura a fost eliberată.
                }
            }

            EGL14.eglMakeCurrent(
                display,
                EGL14.EGL_NO_SURFACE,
                EGL14.EGL_NO_SURFACE,
                EGL14.EGL_NO_CONTEXT
            );

            if (surface != EGL14.EGL_NO_SURFACE) {
                EGL14.eglDestroySurface(display, surface);
            }

            if (context != EGL14.EGL_NO_CONTEXT) {
                EGL14.eglDestroyContext(display, context);
            }

            EGL14.eglReleaseThread();
        }
    }

    /** Sare peste cadrele vechi rămase în coadă, până la unul făcut acum. */
    private static void waitForFreshFrame(SurfaceTexture source)
        throws InterruptedException {
        long bootStart = SystemClock.elapsedRealtimeNanos();
        long monotonicStart = System.nanoTime();
        long deadline = SystemClock.elapsedRealtime() + WAIT_MILLIS;

        while (SystemClock.elapsedRealtime() < deadline) {
            source.updateTexImage();

            if (
                isFresh(
                    source.getTimestamp(),
                    bootStart,
                    monotonicStart,
                    System.nanoTime()
                )
            ) {
                return;
            }

            Thread.sleep(10);
        }

        throw new IllegalStateException(Say.in("The preview sent no new frame", "Previzualizarea nu a trimis un cadru nou"));
    }

    /** Camerele numără timpul fie de la pornirea telefonului, fie fără perioadele de somn. */
    static boolean isFresh(
        long timestamp,
        long bootStart,
        long monotonicStart,
        long monotonicNow
    ) {
        return timestamp >= bootStart - FRESH_NANOS
            || (timestamp >= monotonicStart - FRESH_NANOS
                && timestamp <= monotonicNow + FRESH_NANOS);
    }

    private static Bitmap draw(
        SurfaceTexture source,
        int texture,
        int width,
        int height
    ) {
        int program = GLES20.glCreateProgram();
        GLES20.glAttachShader(program, shader(GLES20.GL_VERTEX_SHADER, VERTEX));
        GLES20.glAttachShader(program, shader(GLES20.GL_FRAGMENT_SHADER, FRAGMENT));
        GLES20.glLinkProgram(program);
        GLES20.glUseProgram(program);
        GLES20.glViewport(0, 0, width, height);
        GLES20.glActiveTexture(GLES20.GL_TEXTURE0);
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, texture);
        GLES20.glTexParameteri(
            GLES11Ext.GL_TEXTURE_EXTERNAL_OES,
            GLES20.GL_TEXTURE_MIN_FILTER,
            GLES20.GL_LINEAR
        );
        float[] matrix = new float[16];
        source.getTransformMatrix(matrix);
        GLES20.glUniformMatrix4fv(
            GLES20.glGetUniformLocation(program, "matrix"),
            1,
            false,
            matrix,
            0
        );
        // glReadPixels începe de jos: desenul e întors, ca prima linie citită să fie cea de sus.
        attribute(program, "position", new float[] {-1, 1, 1, 1, -1, -1, 1, -1});
        attribute(program, "corner", new float[] {0, 0, 1, 0, 0, 1, 1, 1});
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4);
        ByteBuffer pixels = ByteBuffer.allocateDirect(width * height * 4)
            .order(ByteOrder.nativeOrder());
        GLES20.glReadPixels(
            0,
            0,
            width,
            height,
            GLES20.GL_RGBA,
            GLES20.GL_UNSIGNED_BYTE,
            pixels
        );
        check(GLES20.glGetError() == GLES20.GL_NO_ERROR, "OpenGL");
        pixels.rewind();
        Bitmap picture = Bitmap.createBitmap(
            width,
            height,
            Bitmap.Config.ARGB_8888
        );
        picture.copyPixelsFromBuffer(pixels);
        return picture;
    }

    private static void attribute(int program, String name, float[] values) {
        FloatBuffer data = ByteBuffer.allocateDirect(values.length * 4)
            .order(ByteOrder.nativeOrder())
            .asFloatBuffer();
        data.put(values).position(0);
        int location = GLES20.glGetAttribLocation(program, name);
        GLES20.glEnableVertexAttribArray(location);
        GLES20.glVertexAttribPointer(
            location, 2, GLES20.GL_FLOAT, false, 0, data
        );
    }

    private static int shader(int type, String text) {
        int shader = GLES20.glCreateShader(type);
        int[] compiled = new int[1];
        GLES20.glShaderSource(shader, text);
        GLES20.glCompileShader(shader);
        GLES20.glGetShaderiv(shader, GLES20.GL_COMPILE_STATUS, compiled, 0);
        check(compiled[0] == GLES20.GL_TRUE, "shader");
        return shader;
    }

    private static void check(boolean done, String step) {
        if (!done) {
            throw new IllegalStateException(Say.in("The frame could not be read: ", "Cadrul nu a putut fi citit: ") + step);
        }
    }
}
