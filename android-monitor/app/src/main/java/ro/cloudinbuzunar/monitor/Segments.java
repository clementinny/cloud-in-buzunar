package ro.cloudinbuzunar.monitor;

import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.StateListDrawable;
import android.util.AttributeSet;
import android.view.Gravity;
import android.widget.RadioButton;
import android.widget.RadioGroup;

/** A choice between a few values, all visible at once. */
public final class Segments extends RadioGroup {
    public Segments(Context context, AttributeSet attributes) {
        super(context, attributes);
        setOrientation(HORIZONTAL);
    }

    void setOptions(String... options) {
        float density = getResources().getDisplayMetrics().density;
        int cyan = getContext().getColor(R.color.cyan);
        removeAllViews();

        for (int index = 0; index < options.length; index++) {
            RadioButton option = new RadioButton(getContext());
            StateListDrawable plate = new StateListDrawable();
            plate.addState(
                new int[]{android.R.attr.state_checked},
                new CutDrawable(new int[]{0x3300F0FF}, cyan, 0, 8 * density, density)
            );
            plate.addState(
                new int[0],
                new CutDrawable(new int[]{0x66000000}, 0x338FA8C8, 0, 8 * density, density)
            );
            option.setId(index + 1);
            option.setText(options[index]);
            option.setButtonDrawable(null);
            option.setBackground(plate);
            option.setGravity(Gravity.CENTER);
            option.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
            option.setTextSize(13);
            option.setTextColor(new ColorStateList(
                new int[][]{{android.R.attr.state_checked}, {}},
                new int[]{cyan, getContext().getColor(R.color.text_secondary)}
            ));
            option.setMinHeight(Math.round(48 * density));
            option.setPadding(0, 0, 0, 0);
            LayoutParams place = new LayoutParams(0, LayoutParams.MATCH_PARENT, 1);
            place.setMarginStart(index == 0 ? 0 : Math.round(8 * density));
            addView(option, place);
        }
    }

    void setSelection(int index) {
        check(index + 1);
    }

    int getSelectedItemPosition() {
        return Math.max(0, getCheckedRadioButtonId() - 1);
    }

    @Override
    public void setEnabled(boolean enabled) {
        super.setEnabled(enabled);
        setAlpha(enabled ? 1 : 0.5f);

        for (int index = 0; index < getChildCount(); index++) {
            getChildAt(index).setEnabled(enabled);
        }
    }
}
