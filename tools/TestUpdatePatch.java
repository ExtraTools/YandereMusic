package app.local.yamusicrs.likes;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

/** Проверка релизного патча тем же декодером, что работает на Android. */
public final class TestUpdatePatch {
    private static void reject(File base, int version, byte[] patch) {
        try {
            UpdatePatch.apply(base, version, new ByteArrayInputStream(patch), new ByteArrayOutputStream());
            throw new AssertionError("Принят неподходящий патч");
        } catch (IOException expected) {
            System.out.println("Отклонён: " + expected.getClass().getSimpleName() + " " + expected.getMessage());
        }
    }

    public static void main(String[] args) throws IOException {
        File base = new File(args[0]);
        int installed = Integer.parseInt(args[1]);
        byte[] patch = Files.readAllBytes(Path.of(args[2]));
        ByteArrayOutputStream result = new ByteArrayOutputStream();
        int target = UpdatePatch.apply(base, installed, new ByteArrayInputStream(patch), result);
        if (target != installed + 1 || !Arrays.equals(result.toByteArray(), Files.readAllBytes(Path.of(args[3])))) {
            throw new AssertionError("APK не совпал с выпуском");
        }
        System.out.println("APK совпал побайтно");
        reject(base, installed - 1, patch);
        reject(new File(args[3]), installed, patch);
        reject(base, installed, Arrays.copyOf(patch, patch.length - 100));
        patch[48] ^= 1;
        reject(base, installed, patch);
        patch[48] ^= 1;
        ByteBuffer.wrap(patch).putInt(8, installed + 2);
        reject(base, installed, patch);
        ByteBuffer.wrap(patch).putInt(4, 1).putInt(8, 3);
        reject(base, 1, patch);
    }
}
