package ro.cloudinbuzunar.monitor;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.SweepGradient;
import android.graphics.Typeface;
import android.os.SystemClock;
import android.util.AttributeSet;
import android.view.View;

/** The state of the server, large: a colour, a word and rings that turn while it is watched. */
public final class StatusOrb extends View {
    private static final int TICKS = 72;

    private final Paint line = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint glow = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint sweep = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint letters = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF ring = new RectF();
    private final float density;
    private String word = "";
    private String caption = "";
    private int tone;
    private boolean active;

    public StatusOrb(Context context, AttributeSet attributes) {
        super(context, attributes);
        density = getResources().getDisplayMetrics().density;
        tone = context.getColor(R.color.text_secondary);
        line.setStyle(Paint.Style.STROKE);
        letters.setTextAlign(Paint.Align.CENTER);
        letters.setTypeface(Typeface.create(Typeface.MONOSPACE, Typeface.BOLD));
    }

    void show(String caption, String word, int tone, boolean active) {
        this.caption = caption;
        this.word = word;
        this.tone = tone;
        this.active = active;
        prepare();
        invalidate();
    }

    @Override
    protected void onSizeChanged(int width, int height, int oldWidth, int oldHeight) {
        prepare();
    }

    private void prepare() {
        float radius = Math.min(getWidth(), getHeight()) / 2f;

        if (radius <= 0) {
            return;
        }

        float x = getWidth() / 2f;
        float y = getHeight() / 2f;
        glow.setShader(new RadialGradient(
            x, y, radius,
            new int[]{faded(0.34f), faded(0.13f), faded(0)},
            new float[]{0, 0.55f, 1},
            Shader.TileMode.CLAMP
        ));
        sweep.setShader(new SweepGradient(
            x, y,
            new int[]{faded(0), faded(0), faded(0.42f)},
            new float[]{0, 0.72f, 1}
        ));
    }

    private int faded(float strength) {
        return tone & 0x00FFFFFF | Math.round(255 * strength) << 24;
    }

    @Override
    protected void onDraw(Canvas canvas) {
        float x = getWidth() / 2f;
        float y = getHeight() / 2f;
        float radius = Math.min(x, y);
        boolean moving = active && ValueAnimator.areAnimatorsEnabled();
        long now = moving ? SystemClock.uptimeMillis() : 0;
        canvas.drawCircle(x, y, radius, glow);

        if (active) {
            canvas.save();
            canvas.rotate(now % 4000 * 360 / 4000f, x, y);
            canvas.drawCircle(x, y, radius * 0.66f, sweep);
            canvas.restore();
        }

        // Marks around the edge; a light runs over them.
        float head = now % 6000 * TICKS / 6000f;

        for (int index = 0; index < TICKS; index++) {
            float behind = (head - index + TICKS) % TICKS;
            float light = moving ? Math.max(0, 1 - behind / 20) : 0;
            boolean large = index % 6 == 0;
            double angle = 2 * Math.PI * index / TICKS - Math.PI / 2;
            float from = radius * (large ? 0.86f : 0.89f);
            float to = radius * 0.94f;
            float cos = (float) Math.cos(angle);
            float sin = (float) Math.sin(angle);
            line.setStrokeWidth((large ? 2 : 1.2f) * density);
            line.setColor(faded(0.28f + 0.72f * light));
            canvas.drawLine(x + from * cos, y + from * sin, x + to * cos, y + to * sin, line);
        }

        arcs(canvas, x, y, radius * 0.78f, 3, 74, now % 14000 * 360 / 14000f, 3, 0.95f);
        arcs(canvas, x, y, radius * 0.71f, 8, 24, -(now % 20000) * 360 / 20000f, 1.4f, 0.5f);
        line.setStrokeWidth(density);
        line.setColor(faded(0.35f));
        canvas.drawCircle(x, y, radius * 0.66f, line);

        if (moving) {
            float grown = now % 2600 / 2600f;
            line.setStrokeWidth(2 * density);
            line.setColor(faded(0.6f * (1 - grown)));
            canvas.drawCircle(x, y, radius * (0.4f + 0.58f * grown), line);
        }

        letters.setShadowLayer(0, 0, 0, 0);
        letters.setColor(getContext().getColor(R.color.text_secondary));
        letters.setTextSize(radius * 0.115f);
        letters.setLetterSpacing(0.3f);
        canvas.drawText(caption, x, y - radius * 0.2f, letters);
        letters.setLetterSpacing(0.04f);
        letters.setTextSize(radius * 0.3f);
        float widest = radius * 1.16f;
        float width = letters.measureText(word);

        if (width > widest) {
            letters.setTextSize(letters.getTextSize() * widest / width);
        }

        letters.setColor(0xFFFFFFFF);
        letters.setShadowLayer(9 * density, 0, 0, tone);
        canvas.drawText(word, x, y + radius * 0.11f, letters);

        if (moving) {
            postInvalidateDelayed(33);
        }
    }

    private void arcs(
        Canvas canvas, float x, float y, float radius,
        int count, float length, float turn, float width, float strength
    ) {
        ring.set(x - radius, y - radius, x + radius, y + radius);
        line.setStrokeWidth(width * density);
        line.setColor(faded(strength));

        for (int index = 0; index < count; index++) {
            canvas.drawArc(ring, turn + index * 360f / count, length, false, line);
        }
    }
}
