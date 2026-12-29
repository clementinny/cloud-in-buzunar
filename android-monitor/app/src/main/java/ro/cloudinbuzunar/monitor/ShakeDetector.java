package ro.cloudinbuzunar.monitor;

import java.util.Arrays;

/**
 * Tells a lasting vibration from a knock. The same steps, with the same numbers, are in
 * firmware/thingy53/src/shake.c: an earthquake counts only when both devices have felt it.
 */
final class ShakeDetector {
    static final int HZ = 50;

    enum Change { NOTHING, BEGAN, ENDED }

    private static final int WINDOW = HZ * 2;
    private static final int SETTLE = HZ * 5;
    private static final int LONGEST = HZ * 60;
    private static final int BEGIN_COUNT = 50;
    private static final int END_COUNT = 15;
    /** Times the usual energy: about two and a half times its amplitude. */
    private static final double OVER_USUAL = 6;
    private static final double USUAL_SHARE = 1.0 / (HZ * 30);
    /** One hard knock must not move the idea of where gravity points. */
    private static final double MEAN_LIMIT = 20;
    private static final double MEAN_SHARE = 0.005;

    private final double least;
    private final double[] mean = new double[3];
    private final double[][] last = new double[4][3];
    private final boolean[] busy = new boolean[WINDOW];
    private double usual;
    private double total;
    private int position;
    private int count;
    private int settling;
    private boolean started;
    private boolean active;

    /** Since the first strong sample; the strongest in mg. They stay readable after ENDED. */
    int samples;
    double horizontal;
    double vertical;

    ShakeDetector(double floor) {
        least = floor * floor;
        usual = least / OVER_USUAL;
    }

    /** The level that counts as strong now, in mg. */
    double level() {
        return Math.sqrt(strong());
    }

    private double strong() {
        return Math.max(least, usual * OVER_USUAL);
    }

    Change sample(double x, double y, double z) {
        double[] now = {x, y, z};

        if (!started) {
            started = true;
            settling = SETTLE;
            System.arraycopy(now, 0, mean, 0, 3);
        }

        double[] away = last[3];
        System.arraycopy(last, 0, last, 1, 3);
        last[0] = away;

        for (int axis = 0; axis < 3; axis++) {
            away[axis] = now[axis] - mean[axis];
            mean[axis] += settling > 0
                ? away[axis] * 0.05
                : Math.max(-MEAN_LIMIT, Math.min(MEAN_LIMIT, away[axis])) * MEAN_SHARE;
        }

        if (settling > 0) {
            settling--;
            return Change.NOTHING;
        }

        double energy = 0;
        double along = 0;
        double weight = 0;

        // The mean of four samples: what remains is slower than about ten hertz.
        for (int axis = 0; axis < 3; axis++) {
            double smooth = (last[0][axis] + last[1][axis] + last[2][axis] + last[3][axis]) / 4;
            energy += smooth * smooth;
            along += smooth * mean[axis];
            weight += mean[axis] * mean[axis];
        }

        boolean over = energy > strong();

        if (!active) {
            usual += (Math.min(energy, 4 * strong() / OVER_USUAL) - usual) * USUAL_SHARE;
        }

        count += (over ? 1 : 0) - (busy[position] ? 1 : 0);
        busy[position] = over;
        position = (position + 1) % WINDOW;

        if (count == 0 && !active) {
            samples = 0;
            total = 0;
            horizontal = 0;
            vertical = 0;
            return Change.NOTHING;
        }

        samples++;
        total += energy;
        along = weight > 0 ? along * along / weight : 0;
        horizontal = Math.max(horizontal, Math.sqrt(Math.max(0, energy - along)));
        vertical = Math.max(vertical, Math.sqrt(along));

        if (!active && count >= BEGIN_COUNT) {
            active = true;
            return Change.BEGAN;
        }

        if (active && (count < END_COUNT || samples >= LONGEST)) {
            if (samples >= LONGEST) {
                // A machine nearby, or the phone was carried away: this is now the usual.
                settling = SETTLE;
                usual = Math.max(usual, total / samples);
                Arrays.fill(busy, false);
                count = 0;
            }

            active = false;
            return Change.ENDED;
        }

        return Change.NOTHING;
    }
}
