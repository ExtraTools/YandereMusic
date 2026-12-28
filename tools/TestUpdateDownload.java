package app.local.yamusicrs.likes;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.net.URL;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.List;
import java.util.Random;
import javax.net.ssl.HttpsURLConnection;

/** Проверки без интернета для того же кода копирования, что используется на Android. */
public final class TestUpdateDownload {
    private static class Offline implements UpdateDownload.Transport {
        @Override public HttpsURLConnection connect(URL url) {
            throw new AssertionError("Неожиданный сетевой запрос");
        }
        @Override public void check() throws IOException {}
    }

    private interface Attempt { void run() throws IOException; }

    private static void reject(Attempt attempt) {
        try {
            attempt.run();
            throw new AssertionError("Приняты неверные данные");
        } catch (IOException expected) {
            // Ожидается отказ.
        }
    }

    public static void main(String[] args) throws Exception {
        byte[] file = new byte[7 * 1024 * 1024 + 19];
        new Random(17).nextBytes(file);
        String hash = HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(file));
        List<Integer> percents = new ArrayList<>();
        Offline offline = new Offline();
        ByteArrayOutputStream target = new ByteArrayOutputStream();
        UpdateDownload.copy(new ByteArrayInputStream(file), target, hash, file.length, offline, percents::add);
        if (!Arrays.equals(file, target.toByteArray()) || percents.size() > 51
                || percents.get(percents.size() - 1) != 100) throw new AssertionError("Неверный результат");
        for (int i = 1; i < percents.size(); ++i) {
            if (percents.get(i - 1) >= percents.get(i)) throw new AssertionError("Неверный прогресс");
        }

        for (long size : new long[]{0, file.length - 1, file.length + 1, UpdatePatch.MAX_APK + 1L}) {
            reject(() -> UpdateDownload.copy(new ByteArrayInputStream(file),
                    java.io.OutputStream.nullOutputStream(), hash, size, offline, n -> {}));
        }
        file[100] ^= 1;
        reject(() -> UpdateDownload.copy(new ByteArrayInputStream(file),
                java.io.OutputStream.nullOutputStream(), hash, file.length, offline, n -> {}));
        target.reset();
        reject(() -> UpdateDownload.copy(new ByteArrayInputStream(file), target, hash, file.length, new Offline() {
            @Override public void check() throws IOException {
                if (target.size() > 0) throw new IOException("Отмена");
            }
        }, n -> {}));
        if (target.size() != 65536) throw new AssertionError("Отмена не остановила копирование");

        for (String url : new String[]{"http://github.com/ExtraTools/YandexMusicRS/releases/download/v1/test.apk",
                "https://github.com/ExtraTools/Other/releases/download/v1/test.apk",
                UpdateDownload.RELEASES + "../../Other/test.apk",
                UpdateDownload.RELEASES + "%2e%2e/test.apk",
                UpdateDownload.PREVIOUS + "v1/test.apk?source=other",
                "https://github.com.other.test/ExtraTools/YandexMusicRS/releases/download/v1/test.apk"}) {
            reject(() -> UpdateDownload.fetch(url, hash, file.length, new File("unused"), offline, n -> {}));
        }
        System.out.println("Загрузка, прогресс, размер, хеш, отмена и адрес источника проверены");
    }
}
