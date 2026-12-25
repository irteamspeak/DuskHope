package app.duskhope.client;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Saved passwords, encrypted with a key that never leaves Android's keystore. A copy of the app's files
 * is worth nothing on another phone.
 *
 * Slow on some phones: android.rs calls it from its own threads.
 */
public final class Secrets {
    private static final String STORE = "AndroidKeyStore", KEY = "passwords";
    private static final String AES = "AES/GCM/NoPadding";
    private static final int IV = 12;

    private static SharedPreferences saved(Context context) {
        return context.getSharedPreferences("passwords", Context.MODE_PRIVATE);
    }

    private static synchronized SecretKey key() throws GeneralSecurityException, java.io.IOException {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        SecretKey key = (SecretKey) store.getKey(KEY, null);
        if (key != null) return key;
        KeyGenerator make = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
        make.init(new KeyGenParameterSpec.Builder(KEY, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build());
        return make.generateKey();
    }

    /** An empty password removes it. Returns what went wrong, or null. */
    public static String save(Context context, String id, String password) {
        if (password.isEmpty()) {
            saved(context).edit().remove(id).commit();
            return null;
        }
        try {
            Cipher cipher = Cipher.getInstance(AES);
            cipher.init(Cipher.ENCRYPT_MODE, key());
            byte[] iv = cipher.getIV();
            byte[] text = cipher.doFinal(password.getBytes(StandardCharsets.UTF_8));
            byte[] all = Arrays.copyOf(iv, iv.length + text.length);
            System.arraycopy(text, 0, all, iv.length, text.length);
            return saved(context).edit().putString(id, Base64.encodeToString(all, Base64.NO_WRAP)).commit() ? null : "no space";
        } catch (GeneralSecurityException | java.io.IOException | RuntimeException e) {
            Log.w("DuskHope", "password not saved", e);
            return e.toString();
        }
    }

    /** Null when there is none, or it can't be read any more (restored on another phone). */
    public static String load(Context context, String id) {
        String text = saved(context).getString(id, null);
        if (text == null) return null;
        try {
            byte[] all = Base64.decode(text, Base64.NO_WRAP);
            Cipher cipher = Cipher.getInstance(AES);
            cipher.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(128, all, 0, IV));
            return new String(cipher.doFinal(all, IV, all.length - IV), StandardCharsets.UTF_8);
        } catch (GeneralSecurityException | java.io.IOException | RuntimeException e) {
            Log.w("DuskHope", "saved password not readable", e);
            return null;
        }
    }
}
