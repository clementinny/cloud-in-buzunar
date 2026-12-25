package ro.cloudinbuzunar.monitor;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.LinearGradient;
import android.graphics.Outline;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.Shader;
import android.graphics.drawable.Drawable;

/** The shape of the whole app: a plate with two cut corners, a thin edge and two bright marks. */
final class CutDrawable extends Drawable {
    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint edge = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint mark = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Path shape = new Path();
    private final Path marks = new Path();
    private final int[] colors;
    private final float cut;
    private final float markLength;

    /** @param colors one colour, or several from left to right */
    CutDrawable(int[] colors, int edgeColor, int markColor, float cut, float density) {
        this.colors = colors;
        this.cut = cut;
        markLength = markColor == 0 ? 0 : 16 * density;
        fill.setColor(colors[0]);
        edge.setStyle(Paint.Style.STROKE);
        edge.setStrokeWidth(density);
        edge.setColor(edgeColor);
        mark.setStyle(Paint.Style.STROKE);
        mark.setStrokeWidth(2 * density);
        mark.setColor(markColor);
    }

    @Override
    protected void onBoundsChange(Rect bounds) {
        float inset = mark.getStrokeWidth() / 2;
        float left = bounds.left + inset;
        float top = bounds.top + inset;
        float right = bounds.right - inset;
        float bottom = bounds.bottom - inset;
        shape.reset();
        shape.moveTo(left + cut, top);
        shape.lineTo(right, top);
        shape.lineTo(right, bottom - cut);
        shape.lineTo(right - cut, bottom);
        shape.lineTo(left, bottom);
        shape.lineTo(left, top + cut);
        shape.close();
        marks.reset();
        marks.moveTo(left, top + cut + markLength);
        marks.lineTo(left, top + cut);
        marks.lineTo(left + cut, top);
        marks.lineTo(left + cut + markLength, top);
        marks.moveTo(right, bottom - cut - markLength);
        marks.lineTo(right, bottom - cut);
        marks.lineTo(right - cut, bottom);
        marks.lineTo(right - cut - markLength, bottom);

        if (colors.length > 1) {
            fill.setShader(
                new LinearGradient(left, 0, right, 0, colors, null, Shader.TileMode.CLAMP)
            );
        }
    }

    @Override
    public void draw(Canvas canvas) {
        canvas.drawPath(shape, fill);

        if (edge.getColor() != 0) {
            canvas.drawPath(shape, edge);
        }

        if (markLength > 0) {
            canvas.drawPath(marks, mark);
        }
    }

    @Override
    public void getOutline(Outline outline) {
        if (!shape.isEmpty()) {
            outline.setConvexPath(shape);
            outline.setAlpha(0);
        }
    }

    @Override
    public void setAlpha(int alpha) {
        // The view that owns the plate fades as a whole.
    }

    @Override
    public void setColorFilter(ColorFilter filter) {
        fill.setColorFilter(filter);
    }

    @Override
    public int getOpacity() {
        return PixelFormat.TRANSLUCENT;
    }
}
