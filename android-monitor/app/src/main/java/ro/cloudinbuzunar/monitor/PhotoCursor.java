package ro.cloudinbuzunar.monitor;

import java.util.Set;
import java.util.TreeSet;

/**
 * Până unde s-a ajuns cu pozele: secunda ultimei poze tratate și pozele din acea secundă, fiindcă
 * o rafală are mai multe poze cu aceeași oră. Se bazează pe oră, nu pe numărul pozei, care se
 * schimbă dacă Android își reface biblioteca.
 */
final class PhotoCursor {
    final long added;
    private final Set<Long> ids;

    PhotoCursor(long added, Set<Long> ids) {
        this.added = added;
        this.ids = ids;
    }

    static PhotoCursor startingAt(long seconds) {
        return new PhotoCursor(seconds, new TreeSet<>());
    }

    /** `null` dacă textul salvat nu poate fi citit. */
    static PhotoCursor parse(String text) {
        if (text == null) {
            return null;
        }

        try {
            String[] parts = text.split("\\|", -1);
            Set<Long> ids = new TreeSet<>();

            for (String id : parts[1].split(",")) {
                if (!id.isEmpty()) {
                    ids.add(Long.parseLong(id));
                }
            }

            return new PhotoCursor(Long.parseLong(parts[0]), ids);
        } catch (RuntimeException error) {
            return null;
        }
    }

    boolean handled(long photoAdded, long id) {
        return photoAdded < added || (photoAdded == added && ids.contains(id));
    }

    PhotoCursor after(long photoAdded, long id) {
        Set<Long> next = new TreeSet<>();

        if (photoAdded == added) {
            next.addAll(ids);
        }

        next.add(id);
        return new PhotoCursor(photoAdded, next);
    }

    @Override
    public String toString() {
        StringBuilder text = new StringBuilder().append(added).append('|');
        String separator = "";

        for (long id : ids) {
            text.append(separator).append(id);
            separator = ",";
        }

        return text.toString();
    }
}
