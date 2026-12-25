package app.local.yamusicrs.likes;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.function.IntConsumer;
import javax.net.ssl.HttpsURLConnection;

/** Загрузка выбранного файла выпуска с проверкой размера и SHA-256 из GitHub Releases. */
final class UpdateDownload {
    private UpdateDownload() {}

    static void fetch(String url, String hash, long size, File target, IntConsumer progress) throws IOException {
        if (!url.startsWith("https://github.com/ExtraTools/YandereMusic/releases/download/")
                || size <= 0 || size > UpdatePatch.MAX_APK) throw new IOException("Неверный файл обновления");
        HttpsURLConnection connection = (HttpsURLConnection) new URL(url).openConnection();
        connection.setConnectTimeout(15000);
        connection.setReadTimeout(30000);
        connection.setRequestProperty("Accept-Encoding", "identity");
        try {
            if (connection.getResponseCode() != 200) throw new IOException("Файл выпуска недоступен");
            try (InputStream input = connection.getInputStream();
                 FileOutputStream output = new FileOutputStream(target)) {
                MessageDigest digest = MessageDigest.getInstance("SHA-256");
                byte[] buffer = new byte[65536];
                long total = 0;
                int previous = -1;
                int n;
                while ((n = input.read(buffer)) != -1) {
                    total += n;
                    if (total > size) throw new IOException("Файл больше ожидаемого");
                    output.write(buffer, 0, n);
                    digest.update(buffer, 0, n);
                    int percent = (int) (100 * total / size);
                    if (percent != previous) {
                        progress.accept(percent);
                        previous = percent;
                    }
                }
                StringBuilder actual = new StringBuilder(64);
                for (byte b : digest.digest()) {
                    actual.append(Character.forDigit((b >> 4) & 15, 16));
                    actual.append(Character.forDigit(b & 15, 16));
                }
                if (total != size || !hash.equals(actual.toString())) throw new IOException("Файл повреждён");
            } catch (NoSuchAlgorithmException e) {
                throw new AssertionError(e);
            }
        } finally {
            connection.disconnect();
        }
    }
}
