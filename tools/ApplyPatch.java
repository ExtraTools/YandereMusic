package app.local.yamusicrs.likes;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.DigestOutputStream;
import java.security.MessageDigest;
import java.util.HexFormat;

/** Для перехода с 1.3, где ещё нет экрана обновлений. Требуется Java 17. */
public final class ApplyPatch {
    public static void main(String[] args) throws Exception {
        if (args.length != 4) {
            throw new IllegalArgumentException("Укажи APK 1.3, патч, SHA-256 выпуска 1.4 и путь нового APK");
        }
        Path destination = Path.of(args[3]).toAbsolutePath();
        Path temp = Files.createTempFile(destination.getParent(), "music-", ".part");
        try {
            MessageDigest hash = MessageDigest.getInstance("SHA-256");
            try (InputStream patch = new BufferedInputStream(Files.newInputStream(Path.of(args[1])));
                 OutputStream output = new BufferedOutputStream(new DigestOutputStream(Files.newOutputStream(temp), hash))) {
                UpdatePatch.apply(Path.of(args[0]).toFile(), 4, patch, output);
            }
            if (!HexFormat.of().formatHex(hash.digest()).equalsIgnoreCase(args[2])) {
                throw new IOException("SHA-256 не совпадает с контрольной суммой выпуска 1.4");
            }
            Files.move(temp, destination);
            System.out.println("APK 1.4 готов. SHA-256 проверен.");
        } finally {
            Files.deleteIfExists(temp);
        }
    }
}
