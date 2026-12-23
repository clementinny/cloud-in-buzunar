package ro.cloudinbuzunar.monitor;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;

import javax.crypto.Cipher;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;

public class PushTest {
    private static String encode(byte[] data) {
        return Base64.getUrlEncoder().withoutPadding().encodeToString(data);
    }

    private static String seal(byte[] key, String text) throws Exception {
        byte[] nonce = new byte[12];
        Arrays.fill(nonce, (byte) 7);
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(
            Cipher.ENCRYPT_MODE,
            new SecretKeySpec(key, "AES"),
            new GCMParameterSpec(128, nonce)
        );
        cipher.updateAAD("cloud-push-1".getBytes(StandardCharsets.UTF_8));
        byte[] sealed = cipher.doFinal(text.getBytes(StandardCharsets.UTF_8));
        byte[] packet = Arrays.copyOf(nonce, 12 + sealed.length);
        System.arraycopy(sealed, 0, packet, 12, sealed.length);
        return encode(packet);
    }

    @Test
    public void opensOnlyMessagesSealedWithTheSameKey() throws Exception {
        byte[] key = new byte[32];
        Arrays.fill(key, (byte) 3);
        String packet = seal(key, "{\"title\":\"Încărcător\"}");
        assertEquals("{\"title\":\"Încărcător\"}", PushCrypto.open(encode(key), packet));

        byte[] other = key.clone();
        other[0] = 4;
        assertThrows(
            GeneralSecurityException.class,
            () -> PushCrypto.open(encode(other), packet)
        );
        assertThrows(
            GeneralSecurityException.class,
            () -> PushCrypto.open(encode(key), "AAAA")
        );
    }

    @Test
    public void homeIsRecognisedByNetworkPrefix() throws Exception {
        InetAddress local = InetAddress.getByName("fe80::1");
        InetAddress home = InetAddress.getByName("2001:db8:12:3400:aa::1");
        InetAddress other = InetAddress.getByName("2001:db8:12:3401:aa::1");
        InetAddress ipv4 = InetAddress.getByName("192.168.1.20");
        assertTrue(HomeNetwork.matches("2001:db8:12:3400", Arrays.asList(ipv4, local, home)));
        assertFalse(HomeNetwork.matches("2001:db8:12:3400", Arrays.asList(ipv4, local, other)));
        assertFalse(HomeNetwork.matches("2001:db8:12:3400", Collections.emptyList()));
    }

    @Test
    public void sameAlertIsShownOnce() {
        String known = AlertNotifier.remember("", "41");
        assertEquals("41", known);
        assertNull(AlertNotifier.remember(known, "41"));
        assertEquals("41,4", AlertNotifier.remember(known, "4"));

        for (int id = 100; id < 400; id++) {
            known = AlertNotifier.remember(known, String.valueOf(id));
        }

        assertEquals(200, known.split(",").length);
        assertTrue(known.endsWith(",399"));
    }

    @Test
    public void oldPreviewFramesAreSkipped() {
        long second = 1_000_000_000L;
        long boot = 900 * second;
        long monotonic = 500 * second;
        assertTrue(PreviewReader.isFresh(boot + 10, boot, monotonic, monotonic + 10));
        assertTrue(PreviewReader.isFresh(monotonic + 10, boot, monotonic, monotonic + 20));
        assertFalse(PreviewReader.isFresh(boot - 5 * second, boot, monotonic, monotonic));
        assertFalse(PreviewReader.isFresh(monotonic - 5 * second, boot, monotonic, monotonic));
        assertFalse(PreviewReader.isFresh(0, boot, monotonic, monotonic));
    }

    @Test
    public void serverPhoneDoesNotRegister() {
        assertTrue(PushRegistration.isThisPhone("http://127.0.0.1:8080"));
        assertFalse(PushRegistration.isThisPhone("https://192.0.2.5:8443"));
    }
}
