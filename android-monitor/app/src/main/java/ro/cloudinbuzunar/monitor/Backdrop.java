package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.Shader;
import android.util.AttributeSet;
import android.view.View;

/** What lies behind the panels: two far lights and a floor of lines that runs to the horizon. */
public final class Backdrop extends View {
    private final Paint pink = new Paint();
    private final Paint blue = new Paint();
    private final Paint floor = new Paint(Paint.ANTI_ALIAS_FLAG);

    public Backdrop(Context context, AttributeSet attributes) {
        super(context, attributes);
        floor.setStrokeWidth(getResources().getDisplayMetrics().density);
    }

    @Override
    protected void onSizeChanged(int width, int height, int oldWidth, int oldHeight) {
        if (width <= 0 || height <= 0) {
            return;
        }

        pink.setShader(new RadialGradient(
            0, height * 0.04f, width * 0.95f, 0x4DFF2BD6, 0x00FF2BD6, Shader.TileMode.CLAMP
        ));
        blue.setShader(new RadialGradient(
            width, height * 0.34f, width, 0x3300F0FF, 0x0000F0FF, Shader.TileMode.CLAMP
        ));
        floor.setShader(new LinearGradient(
            0, height * 0.7f, 0, height, 0x009D4DFF, 0x739D4DFF, Shader.TileMode.CLAMP
        ));
    }

    @Override
    protected void onDraw(Canvas canvas) {
        int width = getWidth();
        int height = getHeight();
        canvas.drawColor(getContext().getColor(R.color.background));
        canvas.drawRect(0, 0, width, height, pink);
        canvas.drawRect(0, 0, width, height, blue);
        float horizon = height * 0.7f;

        for (int index = 1; index <= 12; index++) {
            float depth = index / 12f;
            float y = horizon + (height - horizon) * depth * depth;
            canvas.drawLine(0, y, width, y, floor);
        }

        for (int index = -12; index <= 12; index++) {
            canvas.drawLine(
                width / 2f + index * width * 0.05f, horizon,
                width / 2f + index * width * 0.24f, height, floor
            );
        }
    }
}
