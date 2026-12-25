package ro.cloudinbuzunar.monitor;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Base64;

import javax.crypto.Cipher;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;

/** Deschide mesajele sigilate de server: AES-256-GCM, cu nonce-ul în față. */
final class PushCrypto {
    private static final byte[] CONTEXT =
        "cloud-push-1".getBytes(StandardCharsets.UTF_8);
    private static final int NONCE_BYTES = 12;

    private PushCrypto() {}

    static String open(String key, String packet)
        throws GeneralSecurityException {
        byte[] secret = Base64.getUrlDecoder().decode(key);
        byte[] sealed = Base64.getUrlDecoder().decode(packet);

        if (secret.length != 32 || sealed.length < NONCE_BYTES + 16) {
            throw new GeneralSecurityException(Say.in("Invalid push message", "Mesaj push invalid"));
        }

        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(
            Cipher.DECRYPT_MODE,
            new SecretKeySpec(secret, "AES"),
            new GCMParameterSpec(128, sealed, 0, NONCE_BYTES)
        );
        cipher.updateAAD(CONTEXT);
        return new String(
            cipher.doFinal(sealed, NONCE_BYTES, sealed.length - NONCE_BYTES),
            StandardCharsets.UTF_8
        );
    }
}
