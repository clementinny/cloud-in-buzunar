package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.util.AttributeSet;
import android.view.View;
import android.widget.TextView;

/** The last message of the app, on a line that stays at the bottom of the screen. */
public final class ConsoleText extends TextView {
    private final Paint line = new Paint();

    public ConsoleText(Context context, AttributeSet attributes) {
        super(context, attributes);
        line.setColor(context.getColor(R.color.pink));
        line.setStrokeWidth(getResources().getDisplayMetrics().density);
    }

    @Override
    protected void onTextChanged(CharSequence text, int start, int before, int after) {
        super.onTextChanged(text, start, before, after);
        setVisibility(text.length() == 0 ? View.GONE : View.VISIBLE);
    }

    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        canvas.drawLine(0, 0, getWidth(), 0, line);
        int color = getPaint().getColor();
        getPaint().setColor(line.getColor());
        canvas.drawText(
            ">",
            getPaddingLeft() - 1.8f * getPaint().measureText(">"),
            getBaseline(),
            getPaint()
        );
        getPaint().setColor(color);
    }
}
