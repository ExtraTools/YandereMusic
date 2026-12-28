package app.local.yamusicrs.likes;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Arrays;

/** Этот тест запускается в своём пакете, с собственным UID и отдельным Android Keystore. */
public final class TestAndroidStorage extends Instrumentation {
    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        start();
    }

    private static void require(boolean value, String message) {
        if (!value) throw new AssertionError(message);
    }

    private static byte[] read(InputStream source) throws IOException {
        try (InputStream input = source; ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buf = new byte[4096];
            int len;
            while ((len = input.read(buf)) != -1) out.write(buf, 0, len);
            return out.toByteArray();
        }
    }

    private static void write(MusicStore entry, byte[] bytes) throws IOException {
        try (ParcelFileDescriptor.AutoCloseOutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(
                ParcelFileDescriptor.adoptFd(entry.open()))) {
            out.write(bytes);
            out.getFD().sync();
        }
    }

    @SuppressWarnings("deprecation")
    private static ArrayList<Uri> rows(ContentResolver resolver, String folder) {
        Uri collection = MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY);
        ArrayList<Uri> result = new ArrayList<>();
        try (Cursor cursor = resolver.query(MediaStore.setIncludePending(collection),
                new String[]{ MediaStore.MediaColumns._ID },
                MediaStore.MediaColumns.RELATIVE_PATH + " = ?", new String[]{"Music/" + folder + "/"}, null)) {
            require(cursor != null, "MediaStore не вернул курсор");
            while (cursor.moveToNext()) result.add(ContentUris.withAppendedId(collection, cursor.getLong(0)));
        }
        return result;
    }

    private static void verifyFile(Context ctx, String file, String name) throws Exception {
        byte[] source = read(ctx.getAssets().open(file));
        ContentResolver resolver = ctx.getContentResolver();
        String folder = "YandexMusic/Tracks/Economy/audit-" + Long.toHexString(new SecureRandom().nextLong());
        require(rows(resolver, folder).isEmpty(), "Папка теста занята");
        try {
            MusicStore cancelled = MusicStore.create(ctx, folder, name);
            write(cancelled, source);
            require(MusicStore.existing(ctx, folder).isEmpty(), "Незавершённый файл принят за готовый");
            cancelled.abort();
            require(rows(resolver, folder).isEmpty(), "Остаток после отмены");
            MusicStore first = MusicStore.create(ctx, folder, name);
            write(first, source);
            require(first.commit(), "Не удалось опубликовать трек");
            require(MusicStore.existing(ctx, folder).equals(source.length + "\t" + name + "\n"),
                    "Неверный размер или имя опубликованного файла");
            ArrayList<Uri> saved = rows(resolver, folder);
            require(saved.size() == 1, "Неверное количество записей");
            Uri uri = saved.get(0);
            try (Cursor cursor = resolver.query(uri, new String[]{MediaStore.MediaColumns.DISPLAY_NAME,
                        MediaStore.MediaColumns.IS_PENDING}, null, null, null)) {
                require(cursor != null && cursor.moveToFirst(), "Запись не читается");
                require(cursor.getString(0).equals(name) && cursor.getInt(1) == 0, "Неверное имя или IS_PENDING");
            }
            boolean rejected = false;
            try {
                MusicStore conflict = MusicStore.create(ctx, folder, name);
                conflict.abort();
            } catch (IOException expected) {
                rejected = true;
            }
            require(rejected, "Не обнаружен конфликт имён");
            require(rows(resolver, folder).size() == 1, "Создан дубликат");
            require(Arrays.equals(source, read(resolver.openInputStream(uri))), "Изменились байты трека");
            int fd = MusicStore.openSaved(ctx, folder, name);
            require(fd >= 0, "Локальная запись недоступна");
            require(Arrays.equals(source, read(new ParcelFileDescriptor.AutoCloseInputStream(
                    ParcelFileDescriptor.adoptFd(fd)))), "Ошибка локального воспроизведения");
        } finally {
            for (Uri item : rows(resolver, folder)) resolver.delete(item, null, null);
        }
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        try {
            String access = SessionSecrets.seal("token", "тест входа");
            String refresh = SessionSecrets.seal("refresh", "тест продления");
            require("тест входа".equals(SessionSecrets.open(access)), "Не удалось прочитать вход");
            SessionSecrets.forget("token");
            require(SessionSecrets.open(access) == null, "Ключ остался после выхода");
            require("тест продления".equals(SessionSecrets.open(refresh)), "Перепутаны ключи");
            SessionSecrets.forget("refresh");
            result.putString("keystore", "ok");
            verifyFile(getTargetContext(), "silence.mp3", "Исполнитель - Музыка.mp3");
            result.putString("mp3", "ok");
            verifyFile(getTargetContext(), "native.flac", "Исполнитель - Музыка.flac");
            result.putString("flac", "ok");
            finish(Activity.RESULT_OK, result);
        } catch (Throwable error) {
            result.putString("failure", android.util.Log.getStackTraceString(error));
            finish(Activity.RESULT_CANCELED, result);
        }
    }
}
