package app.local.yamusicrs.likes;

import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;
import java.io.IOException;

/** Одна новая запись MediaStore. Существующие записи никогда не открываем для записи. */
final class MusicStore {
    private final ContentResolver resolver;
    private final Uri uri;
    private final String relative, name;

    private MusicStore(ContentResolver resolver, Uri uri, String relative, String name) {
        this.resolver = resolver;
        this.uri = uri;
        this.relative = relative;
        this.name = name;
    }

    /** До публикации провайдер хранит файл под скрытым именем. DISPLAY_NAME при этом
     * может совпадать с уже готовой записью, поэтому проверяем и сам каталог. */
    @SuppressWarnings("deprecation")
    private static boolean occupied(ContentResolver resolver, String relative, String name, long ignore) {
        Uri collection = MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY);
        String where = MediaStore.MediaColumns.RELATIVE_PATH + " = ? AND "
                + MediaStore.MediaColumns.DISPLAY_NAME + " = ?";
        try (Cursor cursor = resolver.query(MediaStore.setIncludePending(collection),
                new String[]{ MediaStore.MediaColumns._ID }, where, new String[]{ relative, name }, null)) {
            if (cursor == null) return true;
            while (cursor.moveToNext()) {
                if (cursor.getLong(0) != ignore) return true;
            }
        }
        return false;
    }

    /** Одна выборка на всю очередь. На Android 10 у приложения может не быть
     * прямого доступа к своим файлам по пути, но они видны через MediaStore. */
    static String existing(Context context, String folder) throws IOException {
        String relative = Environment.DIRECTORY_MUSIC + "/" + folder + "/";
        Uri collection = MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY);
        String[] fields = { MediaStore.MediaColumns.RELATIVE_PATH, MediaStore.MediaColumns.DISPLAY_NAME, MediaStore.MediaColumns.SIZE };
        String where = MediaStore.MediaColumns.RELATIVE_PATH + " LIKE ? AND "
                + MediaStore.MediaColumns.IS_PENDING + " = 0 AND " + MediaStore.MediaColumns.SIZE + " > 0";
        StringBuilder names = new StringBuilder();
        try (Cursor cursor = context.getContentResolver().query(collection, fields, where,
                new String[]{ relative + "%" }, null)) {
            if (cursor == null) throw new IOException("Не удалось прочитать медиатеку");
            while (cursor.moveToNext()) {
                String path = cursor.getString(0), name = cursor.getString(1);
                if (path == null || name == null || !path.startsWith(relative)) continue;
                if (name.contains("\n") || path.contains("\n") || name.contains("/")) continue;
                // Размер уже есть в этом курсоре. Не открываем каждый файл через FUSE.
                names.append(cursor.getLong(2)).append('\t')
                        .append(path.substring(relative.length())).append(name).append('\n');
            }
        }
        return names.toString();
    }

    /** Android 10 может разрешать чтение только по content URI. */
    static int openSaved(Context context, String folder, String name) throws IOException {
        String relative = Environment.DIRECTORY_MUSIC + "/" + folder + "/";
        Uri collection = MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY);
        String where = MediaStore.MediaColumns.RELATIVE_PATH + " = ? AND "
                + MediaStore.MediaColumns.DISPLAY_NAME + " = ? AND "
                + MediaStore.MediaColumns.IS_PENDING + " = 0 AND " + MediaStore.MediaColumns.SIZE + " > 0";
        ContentResolver resolver = context.getContentResolver();
        try (Cursor cursor = resolver.query(collection, new String[]{MediaStore.MediaColumns._ID},
                where, new String[]{relative, name}, null)) {
            if (cursor == null || !cursor.moveToFirst()) return -1;
            Uri uri = ContentUris.withAppendedId(collection, cursor.getLong(0));
            try (ParcelFileDescriptor file = resolver.openFileDescriptor(uri, "r")) {
                return file == null ? -1 : file.detachFd();
            }
        }
    }

    /** На Android 10+ путь задаётся относительно корня общего хранилища. */
    static MusicStore create(Context context, String folder, String name) throws IOException {
        if (!folder.startsWith("YandexMusic/") || folder.contains("..") || folder.contains("\\")
                || name.contains("/") || name.contains("\\") || name.isEmpty()) {
            throw new IOException("Недопустимый путь");
        }
        String relative = Environment.DIRECTORY_MUSIC + "/" + folder + "/";
        String mime;
        if (name.endsWith(".flac")) mime = "audio/flac";
        else if (name.endsWith(".mp3")) mime = "audio/mpeg";
        else throw new IOException("Неизвестный формат");

        ContentResolver resolver = context.getContentResolver();
        Uri collection = MediaStore.Audio.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY);
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
        values.put(MediaStore.MediaColumns.MIME_TYPE, mime);
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, relative);
        values.put(MediaStore.MediaColumns.IS_PENDING, 1);
        if (occupied(resolver, relative, name, -1)) throw new IOException("Имя файла занято");
        Uri uri = resolver.insert(collection, values);
        if (uri == null) throw new IOException("Не удалось создать файл");
        MusicStore entry = new MusicStore(resolver, uri, relative, name);
        try {
            // При конфликте имён провайдер может сам добавить суффикс. Не создаём дубликат.
            String[] fields = { MediaStore.MediaColumns.DISPLAY_NAME, MediaStore.MediaColumns.RELATIVE_PATH };
            try (Cursor cursor = resolver.query(uri, fields, null, null, null)) {
                if (cursor == null || !cursor.moveToFirst() || !name.equals(cursor.getString(0))
                        || !relative.equals(cursor.getString(1))) {
                    throw new IOException("Имя файла занято или изменено системой");
                }
            }
            return entry;
        } catch (IOException | RuntimeException e) {
            entry.abort();
            throw e;
        }
    }

    /** После detachFd единственный владелец дескриптора — Rust File. */
    int open() throws IOException {
        try (ParcelFileDescriptor file = resolver.openFileDescriptor(uri, "w")) {
            if (file == null) throw new IOException("Не удалось открыть файл");
            return file.detachFd();
        } catch (IOException | RuntimeException e) {
            abort();
            throw e;
        }
    }

    boolean commit() {
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.IS_PENDING, 0);
        try {
            if (!occupied(resolver, relative, name, ContentUris.parseId(uri))
                    && resolver.update(uri, values, null, null) == 1) return true;
        } catch (RuntimeException ignored) {
            // При ошибке удаляем только выделенную этой операцией строку.
        }
        abort();
        return false;
    }

    void abort() {
        try {
            resolver.delete(uri, MediaStore.MediaColumns.IS_PENDING + " = 1", null);
        } catch (RuntimeException ignored) {
            // Неподтверждённая запись невидима и будет удалена MediaStore по истечении срока.
        }
    }
}
