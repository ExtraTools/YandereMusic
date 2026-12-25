package app.local.yamusicrs.likes;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Ключи входа не покидают Android Keystore. В config.json лежат только зашифрованные значения. */
final class SessionSecrets {
    private static String alias(String name) {
        if (!"token".equals(name) && !"refresh".equals(name)) throw new IllegalArgumentException();
        return "music.session.v1." + name;
    }

    private static KeyStore store() throws Exception {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        return store;
    }

    static String seal(String name, String secret) throws Exception {
        String alias = alias(name);
        SecretKey key = (SecretKey) store().getKey(alias, null);
        if (key == null) {
            KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
            generator.init(new KeyGenParameterSpec.Builder(alias,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256).build());
            key = generator.generateKey();
        }
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key);
        byte[] ciphertext = cipher.doFinal(secret.getBytes(StandardCharsets.UTF_8));
        return "v1:" + name + ":" + Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP)
                + ":" + Base64.encodeToString(ciphertext, Base64.NO_WRAP);
    }

    static String open(String value) throws Exception {
        String[] parts = value.split(":", -1);
        if (parts.length != 4 || !"v1".equals(parts[0])) return null;
        SecretKey key = (SecretKey) store().getKey(alias(parts[1]), null);
        if (key == null) return null;
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128, Base64.decode(parts[2], Base64.NO_WRAP)));
        return new String(cipher.doFinal(Base64.decode(parts[3], Base64.NO_WRAP)), StandardCharsets.UTF_8);
    }

    static void forget(String name) throws Exception {
        store().deleteEntry(alias(name));
    }
}
