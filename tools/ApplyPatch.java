package app.local.yamusicrs.likes;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.DigestOutputStream;
import java.security.MessageDigest;
import java.util.HexFormat;

/** Восстановление APK из патча соседних сборок на компьютере. Требуется Java 17. */
public final class ApplyPatch {
    public static void main(String[] args) throws Exception {
        if (args.length != 4) {
            throw new IllegalArgumentException("Укажи исходный APK, патч, SHA-256 нового APK и путь для результата");
        }
        Path destination = Path.of(args[3]).toAbsolutePath();
        if (Files.exists(destination)) throw new IOException("Файл результата уже существует");
        if (!args[2].matches("[a-fA-F0-9]{64}")) throw new IOException("Укажи SHA-256 из выпуска");
        Path temp = Files.createTempFile(destination.getParent(), "music-", ".part");
        try {
            MessageDigest hash = MessageDigest.getInstance("SHA-256");
            int build;
            try (DataInputStream patch = new DataInputStream(new BufferedInputStream(Files.newInputStream(Path.of(args[1]))));
                 OutputStream output = new BufferedOutputStream(new DigestOutputStream(Files.newOutputStream(temp), hash))) {
                // Номер берём из YMP1. Декодер проверяет SHA-256 исходного APK,
                // результат сверяем с независимой суммой опубликованного выпуска.
                patch.mark(8);
                patch.readInt();
                int from = patch.readInt();
                patch.reset();
                build = UpdatePatch.apply(Path.of(args[0]).toFile(), from, patch, output);
            }
            if (!HexFormat.of().formatHex(hash.digest()).equalsIgnoreCase(args[2])) {
                throw new IOException("SHA-256 не совпадает с контрольной суммой выпуска");
            }
            Files.move(temp, destination);
            System.out.println("Готов APK сборки " + build + ". SHA-256 проверен.");
        } finally {
            Files.deleteIfExists(temp);
        }
    }
}
