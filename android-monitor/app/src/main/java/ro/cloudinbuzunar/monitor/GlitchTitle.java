package ro.cloudinbuzunar.monitor;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.os.SystemClock;
import android.util.AttributeSet;
import android.view.View;

/** The name of the app, as wide as the screen, which breaks up for a moment now and then. */
public final class GlitchTitle extends View {
    private static final long EVERY = 5200;
    private static final long BURST = 320;

    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final String text;
    private Shader gradient;

    public GlitchTitle(Context context, AttributeSet attributes) {
        super(context, attributes);
        text = String.valueOf(getContentDescription());
        paint.setTypeface(Typeface.create(Typeface.MONOSPACE, Typeface.BOLD));
    }

    @Override
    protected void onMeasure(int widthSpec, int heightSpec) {
        int width = MeasureSpec.getSize(widthSpec);
        paint.setTextSize(100);
        float largest = 46 * getResources().getDisplayMetrics().density;
        paint.setTextSize(Math.min(largest, 100 * width / paint.measureText(text)));
        setMeasuredDimension(width, Math.round(paint.getTextSize() * 1.25f));
    }

    @Override
    protected void onSizeChanged(int width, int height, int oldWidth, int oldHeight) {
        gradient = new LinearGradient(
            0, 0, paint.measureText(text), 0,
            new int[]{
                getContext().getColor(R.color.cyan),
                getContext().getColor(R.color.violet),
                getContext().getColor(R.color.pink)
            },
            null,
            Shader.TileMode.CLAMP
        );
    }

    @Override
    protected void onDraw(Canvas canvas) {
        float baseline = paint.getTextSize();
        long moment = SystemClock.uptimeMillis() % EVERY;
        boolean moving = ValueAnimator.areAnimatorsEnabled();
        boolean broken = moving && moment < BURST;

        if (broken) {
            float shift = paint.getTextSize() * (moment / 60 % 2 == 0 ? 0.07f : -0.05f);
            paint.setShader(null);
            paint.setColor(getContext().getColor(R.color.pink));
            canvas.drawText(text, shift, baseline, paint);
            paint.setColor(getContext().getColor(R.color.cyan));
            canvas.drawText(text, -shift, baseline, paint);
            // A band of the title slides sideways.
            float top = baseline * (0.3f + moment / 80 % 3 * 0.2f);
            canvas.save();
            canvas.clipRect(0, top, getWidth(), top + baseline * 0.16f);
            paint.setColor(0xFFFFFFFF);
            canvas.drawText(text, shift * 3, baseline, paint);
            canvas.restore();
        }

        paint.setColor(0xFFFFFFFF);
        paint.setShader(gradient);
        canvas.drawText(text, 0, baseline, paint);

        if (moving) {
            postInvalidateDelayed(broken ? 40 : EVERY - moment);
        }
    }
}
