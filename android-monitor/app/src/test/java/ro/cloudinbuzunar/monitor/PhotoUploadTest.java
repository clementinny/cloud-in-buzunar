package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.util.Arrays;
import java.util.Collections;

public final class PhotoUploadTest {
    @Test
    public void oldPhotosAreNeverTaken() {
        PhotoCursor cursor = PhotoCursor.startingAt(1000);
        assertTrue(cursor.handled(999, 50));
        assertFalse(cursor.handled(1000, 51));
        assertFalse(cursor.handled(1001, 3));
    }

    @Test
    public void aBurstInTheSameSecondIsSentWhole() {
        PhotoCursor cursor = PhotoCursor.startingAt(1000).after(1005, 7);
        assertTrue(cursor.handled(1005, 7));
        assertFalse(cursor.handled(1005, 8));
        cursor = PhotoCursor.parse(cursor.after(1005, 8).toString());
        assertEquals("1005|7,8", cursor.toString());
        assertTrue(cursor.handled(1005, 7));
        assertTrue(cursor.handled(1005, 8));
        assertEquals("1006|2", cursor.after(1006, 2).toString());
    }

    @Test
    public void pressingTheButtonAlwaysAnswers() {
        String found = PhotoUploader.nothingNew("16:52", "24.12, 14:30", true);
        assertTrue(found.contains("16:52") && found.contains("24.12, 14:30"));
        assertTrue(found.contains(Say.in("The server answers", "Serverul răspunde")));
        assertTrue(
            PhotoUploader.nothingNew("16:52", "24.12, 14:30", false)
                .contains("Tailscale")
        );
    }

    @Test
    public void damagedSettingsAreNotTrusted() {
        assertNull(PhotoCursor.parse(null));
        assertNull(PhotoCursor.parse(""));
        assertNull(PhotoCursor.parse("abc|1"));
        assertEquals("5|", PhotoCursor.parse("5|").toString());
    }

    @Test
    public void onlyEncryptedAddressesAreAdded() {
        assertEquals(
            Arrays.asList("https://100.64.0.9:8443", "https://192.0.2.10:8443"),
            PhotoUploadStore.candidates(
                "https://100.64.0.9:8443",
                "https://192.0.2.10:8443\nhttps://100.64.0.9:8443\nhttp://192.0.2.10:8080\n"
            )
        );
        assertEquals(
            Collections.singletonList("https://a"),
            PhotoUploadStore.candidates("https://a", "")
        );
    }
}
