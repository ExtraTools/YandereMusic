package app.local.yamusicrs.likes;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URL;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.function.IntConsumer;
import javax.net.ssl.HttpsURLConnection;

/** Входной файл и готовый APK проверяются независимо по данным GitHub Releases. */
final class UpdateDownload {
    private UpdateDownload() {}

    interface Transport {
        HttpsURLConnection connect(URL url) throws IOException;
        void check() throws IOException;
    }

    static MessageDigest sha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new AssertionError(e);
        }
    }

    static String hex(byte[] bytes) {
        StringBuilder text = new StringBuilder(64);
        for (byte b : bytes) {
            text.append(Character.forDigit((b >> 4) & 15, 16));
            text.append(Character.forDigit(b & 15, 16));
        }
        return text.toString();
    }

    static String digest(File file) throws IOException {
        MessageDigest digest = sha256();
        try (FileInputStream stream = new FileInputStream(file)) {
            byte[] buffer = new byte[65536];
            int n;
            while ((n = stream.read(buffer)) != -1) digest.update(buffer, 0, n);
        }
        return hex(digest.digest());
    }

    // Два точных пути одного проекта до и после смены имени на GitHub.
    // Старое имя нужно для начатой загрузки при обновлении клиента.
    static final String RELEASES = "https://github.com/ExtraTools/YandexMusicRS/releases/download/";
    static final String PREVIOUS = "https://github.com/ExtraTools/YandereMusic/releases/download/";

    static void fetch(String url, String hash, long size, File target, Transport transport, IntConsumer progress)
            throws IOException {
        if (!(url.startsWith(RELEASES) || url.startsWith(PREVIOUS))
                || url.contains("..") || url.contains("%") || url.contains("?") || url.contains("#")
                || size <= 0 || size > UpdatePatch.MAX_APK || !hash.matches("[a-f0-9]{64}")) {
            throw new IOException("Неверный файл обновления");
        }
        transport.check();
        HttpsURLConnection connection = transport.connect(new URL(url));
        try {
            connection.setConnectTimeout(15000);
            connection.setReadTimeout(20000);
            connection.setRequestProperty("Accept-Encoding", "identity");
            if (connection.getResponseCode() != 200) throw new IOException("Файл выпуска недоступен");
            long advertised = connection.getContentLengthLong();
            if (advertised >= 0 && advertised != size) throw new IOException("Размер файла изменился");
            try (InputStream input = connection.getInputStream();
                 FileOutputStream output = new FileOutputStream(target)) {
                copy(input, output, hash, size, transport, progress);
            }
        } finally {
            connection.disconnect();
        }
    }

    static void copy(InputStream input, OutputStream output, String hash, long size,
                     Transport transport, IntConsumer progress) throws IOException {
        if (size <= 0 || size > UpdatePatch.MAX_APK) throw new IOException("Неверный размер обновления");
        MessageDigest digest = sha256();
        byte[] buffer = new byte[65536];
        long total = 0;
        int previous = -1;
        while (true) {
            transport.check();
            int n = input.read(buffer);
            if (n == -1) break;
            total += n;
            if (total > size) throw new IOException("Файл больше ожидаемого");
            output.write(buffer, 0, n);
            digest.update(buffer, 0, n);
            int percent = (int) (100 * total / size);
            if (percent / 2 != previous) {
                progress.accept(percent);
                previous = percent / 2;
            }
        }
        if (total != size || !hash.equals(hex(digest.digest()))) throw new IOException("Файл повреждён");
    }
}
