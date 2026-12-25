package app.local.yamusicrs.likes;

import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.RandomAccessFile;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.zip.GZIPInputStream;

/** Восстанавливает подписанный APK из исходного APK и последовательности диапазонов. */
final class UpdatePatch {
    static final int MAX_APK = 128 * 1024 * 1024;
    private static final int MAGIC = 0x594d5031; // YMP1

    private UpdatePatch() {}

    private static MessageDigest sha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new AssertionError(e);
        }
    }

    static int apply(File base, int installed, InputStream source, OutputStream output) throws IOException {
        DataInputStream header = new DataInputStream(source);
        if (header.readInt() != MAGIC) throw new IOException("Выбери файл .ympatch");
        int from = header.readInt();
        int to = header.readInt();
        int remaining = header.readInt();
        if (from < 1 || from != installed || to <= from || to != from + 1) {
            throw new IOException("Нужен патч со сборки " + installed + " на " + (installed + 1));
        }
        if (remaining <= 0 || remaining > MAX_APK) throw new IOException("Неверный размер обновления");
        byte[] before = new byte[32];
        byte[] after = new byte[32];
        header.readFully(before);
        header.readFully(after);
        MessageDigest digest = sha256();
        byte[] buffer = new byte[65536];
        try (FileInputStream input = new FileInputStream(base)) {
            int n;
            while ((n = input.read(buffer)) != -1) digest.update(buffer, 0, n);
        }
        if (!MessageDigest.isEqual(before, digest.digest())) {
            throw new IOException("Патч для другого APK. Скачай полную версию");
        }

        try (RandomAccessFile old = new RandomAccessFile(base, "r");
             DataInputStream delta = new DataInputStream(new BufferedInputStream(new GZIPInputStream(source)))) {
            // Смещение -1 обозначает новые данные прямо в патче.
            int ranges = 0;
            while (remaining > 0) {
                int offset = delta.readInt();
                int length = delta.readInt();
                if (++ranges > 65536 || length < 1 || length > remaining || offset < -1
                        || (offset >= 0 && (long) offset + length > old.length())) {
                    throw new IOException("Повреждён диапазон патча");
                }
                remaining -= length;
                if (offset >= 0) old.seek(offset);
                while (length > 0) {
                    int n = Math.min(buffer.length, length);
                    if (offset == -1) delta.readFully(buffer, 0, n);
                    else old.readFully(buffer, 0, n);
                    digest.update(buffer, 0, n);
                    output.write(buffer, 0, n);
                    length -= n;
                }
            }
            if (delta.read() != -1 || !MessageDigest.isEqual(after, digest.digest())) {
                throw new IOException("Проверка восстановленного APK не прошла");
            }
        }
        return to;
    }
}
