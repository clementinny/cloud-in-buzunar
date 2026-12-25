package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.content.res.TypedArray;
import android.util.AttributeSet;
import android.widget.LinearLayout;

/** A dark plate that groups the controls of one function. */
public final class NeonPanel extends LinearLayout {
    public NeonPanel(Context context, AttributeSet attributes) {
        super(context, attributes);
        setOrientation(VERTICAL);
        TypedArray values = context.obtainStyledAttributes(attributes, R.styleable.NeonPanel);
        int tone = values.getColor(R.styleable.NeonPanel_tone, context.getColor(R.color.cyan));
        values.recycle();
        float density = getResources().getDisplayMetrics().density;
        setBackground(new CutDrawable(
            new int[]{context.getColor(R.color.surface), context.getColor(R.color.surface_light)},
            tone & 0x00FFFFFF | 0x3D000000,
            tone,
            14 * density,
            density
        ));
    }
}
