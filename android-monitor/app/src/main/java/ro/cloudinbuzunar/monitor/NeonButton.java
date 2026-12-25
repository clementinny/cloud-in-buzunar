package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.content.res.ColorStateList;
import android.content.res.TypedArray;
import android.graphics.Typeface;
import android.graphics.drawable.RippleDrawable;
import android.util.AttributeSet;
import android.view.MotionEvent;
import android.widget.Button;

/** A button with cut corners: full of light for the main action, only an edge for the others. */
public final class NeonButton extends Button {
    private static final int PRIMARY = 0;
    private static final int DANGER = 2;

    public NeonButton(Context context, AttributeSet attributes) {
        super(context, attributes);
        TypedArray values = context.obtainStyledAttributes(attributes, R.styleable.NeonButton);
        int kind = values.getInt(R.styleable.NeonButton_kind, 1);
        values.recycle();
        float density = getResources().getDisplayMetrics().density;
        int cyan = context.getColor(R.color.cyan);
        int tone = kind == DANGER ? context.getColor(R.color.danger) : cyan;
        int[] fill = kind == PRIMARY
            ? new int[]{cyan, context.getColor(R.color.violet), context.getColor(R.color.pink)}
            : new int[]{tone & 0x00FFFFFF | 0x14000000};
        CutDrawable plate = new CutDrawable(
            fill,
            kind == PRIMARY ? 0 : tone & 0x00FFFFFF | 0x8C000000,
            0,
            11 * density,
            density
        );
        CutDrawable mask = new CutDrawable(new int[]{0xFFFFFFFF}, 0, 0, 11 * density, density);
        setBackground(new RippleDrawable(ColorStateList.valueOf(0x59FFFFFF), plate, mask));
        setStateListAnimator(null);
        setTextColor(kind == PRIMARY ? 0xFFFFFFFF : tone);
        setTextSize(14);
        setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        setLetterSpacing(0.05f);
        setAllCaps(true);
        setMinHeight(Math.round(52 * density));
        int side = Math.round(16 * density);
        int height = Math.round(12 * density);
        setPadding(side, height, side, height);

        if (kind == PRIMARY) {
            setShadowLayer(4 * density, 0, 0, 0xCC05010D);
        }
    }

    @Override
    public void setEnabled(boolean enabled) {
        super.setEnabled(enabled);
        setAlpha(enabled ? 1 : 0.38f);
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        int action = event.getActionMasked();

        if (isEnabled() && action == MotionEvent.ACTION_DOWN) {
            animate().scaleX(0.97f).scaleY(0.97f).setDuration(70);
        } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
            animate().scaleX(1).scaleY(1).setDuration(140);
        }

        return super.onTouchEvent(event);
    }
}
