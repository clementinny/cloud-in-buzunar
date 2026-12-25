package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import org.junit.After;
import org.junit.Test;

import java.util.Locale;

public final class SayTest {
    private final Locale before = Locale.getDefault();

    @After
    public void restore() {
        Locale.setDefault(before);
    }

    @Test
    public void followsTheLanguageOfThePhone() {
        Locale.setDefault(new Locale("ro", "RO"));
        assertEquals("Oprit", Say.in("Off", "Oprit"));
        assertTrue(PhotoUploader.nothingNew("16:52", "24.12, 14:30", true).contains("Serverul răspunde"));
        for (Locale other : new Locale[]{Locale.US, Locale.GERMANY, new Locale("hu", "RO")}) {
            Locale.setDefault(other);
            assertEquals("Off", Say.in("Off", "Oprit"));
            assertTrue(PhotoUploader.nothingNew("16:52", "24.12, 14:30", true).contains("The server answers"));
        }
    }
}
