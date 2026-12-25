package app.local.yamusicrs.likes;

import android.app.Activity;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.widget.Toast;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicBoolean;

/** Системный установщик получает доступ только на чтение одного проверенного APK. */
public final class UpdateProvider extends ContentProvider {
    private static final String MIME = "application/vnd.android.package-archive";
    private static final AtomicBoolean BUSY = new AtomicBoolean();

    static void message(Context context, String text) {
        Toast.makeText(context, text, Toast.LENGTH_LONG).show();
    }

    static void download(Activity activity, String url, String hash, long size, boolean patch) {
        if (!BUSY.compareAndSet(false, true)) {
            MusicActivity.updateStatus("Обновление уже готовится", 0);
            return;
        }
        new Thread(() -> {
            String result = "Не удалось скачать обновление. Проверь соединение и повтори";
            try {
                File directory = directory(activity);
                File source = File.createTempFile("download-", ".part", directory);
                File apk;
                try {
                    UpdateDownload.fetch(url, hash, size, source, percent ->
                            MusicActivity.updateStatus("Скачиваем " + (patch ? "патч" : "APK") + " · " + percent + "%", 1));
                    MusicActivity.updateStatus(patch ? "Применяем патч…" : "Проверяем APK…", 1);
                    try (InputStream input = new FileInputStream(source)) {
                        apk = stage(activity, input, patch);
                    }
                } finally {
                    source.delete();
                }
                activity.runOnUiThread(() -> install(activity, apk));
                result = "Файл проверен. Подтверди установку в Android";
            } catch (IOException | RuntimeException | PackageManager.NameNotFoundException e) {
                if (patch) result = "Не удалось применить патч. Повтори или выбери полный APK";
            } finally {
                BUSY.set(false);
                MusicActivity.updateStatus(result, 0);
            }
        }, "music-download-update").start();
    }

    static void prepare(Activity activity, Uri uri, boolean patch) {
        if (!BUSY.compareAndSet(false, true)) return;
        message(activity, patch ? "Проверяем и применяем патч…" : "Проверяем APK…");
        new Thread(() -> {
            try (InputStream input = activity.getContentResolver().openInputStream(uri)) {
                if (input == null) throw new IOException("Не удалось открыть файл");
                File apk = stage(activity, input, patch);
                activity.runOnUiThread(() -> install(activity, apk));
            } catch (IOException | RuntimeException | PackageManager.NameNotFoundException e) {
                String error = e instanceof IOException && e.getMessage() != null
                        ? e.getMessage() : "Не удалось прочитать обновление";
                activity.runOnUiThread(() -> message(activity, error));
            } finally {
                BUSY.set(false);
            }
        }, "music-update").start();
    }

    private static void copyApk(InputStream source, OutputStream output) throws IOException {
        byte[] buffer = new byte[65536];
        int size = 0;
        int n;
        while ((n = source.read(buffer)) != -1) {
            size += n;
            if (size > UpdatePatch.MAX_APK) throw new IOException("Файл больше 128 МБ");
            output.write(buffer, 0, n);
        }
    }

    private static File directory(Context context) throws IOException {
        File directory = new File(context.getCacheDir(), "updates");
        if (!directory.isDirectory() && !directory.mkdirs()) throw new IOException("Нет места для обновления");
        return directory;
    }

    @SuppressWarnings("deprecation") // На Android 8 доступен GET_SIGNATURES.
    private static File stage(Context context, InputStream stream, boolean patch)
            throws IOException, PackageManager.NameNotFoundException {
        PackageManager pm = context.getPackageManager();
        PackageInfo current = pm.getPackageInfo(context.getPackageName(), PackageManager.GET_SIGNATURES);
        File directory = directory(context);
        File[] previous = directory.listFiles();
        if (previous != null) {
            for (File file : previous) {
                if (System.currentTimeMillis() - file.lastModified() > 86400000L) file.delete();
            }
        }
        File apk = File.createTempFile("music-", ".apk", directory);
        boolean verified = false;
        try {
            int target = 0;
            try (OutputStream output = new BufferedOutputStream(new FileOutputStream(apk))) {
                InputStream input = new BufferedInputStream(stream);
                if (patch) {
                    target = UpdatePatch.apply(new File(context.getApplicationInfo().sourceDir),
                            current.versionCode, input, output);
                } else {
                    copyApk(input, output);
                }
            }
            PackageInfo update = pm.getPackageArchiveInfo(apk.getPath(), PackageManager.GET_SIGNATURES);
            if (update == null || !current.packageName.equals(update.packageName)
                    || current.signatures == null || current.signatures.length != 1
                    || !Arrays.equals(current.signatures, update.signatures)) {
                throw new IOException("Файл повреждён или подпись приложения не совпала");
            }
            if (update.versionCode <= current.versionCode || (patch && update.versionCode != target)) {
                throw new IOException("Версия обновления не подходит");
            }
            verified = true;
            return apk;
        } finally {
            if (!verified) apk.delete();
        }
    }

    private static void install(Activity activity, File apk) {
        if (activity.isFinishing() || activity.isDestroyed()) {
            apk.delete();
            return;
        }
        Uri uri = new Uri.Builder().scheme("content").authority(activity.getPackageName() + ".updates")
                .appendPath(apk.getName()).build();
        try {
            activity.startActivity(new Intent(Intent.ACTION_VIEW).setDataAndType(uri, MIME)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION));
        } catch (android.content.ActivityNotFoundException | SecurityException e) {
            apk.delete();
            message(activity, "Android не разрешил открыть установщик");
        }
    }

    private File file(Uri uri) {
        String name = uri.getLastPathSegment();
        if (name == null || !name.matches("music-[0-9]+\\.apk") || uri.getPathSegments().size() != 1) {
            throw new IllegalArgumentException("Неверный адрес APK");
        }
        return new File(new File(getContext().getCacheDir(), "updates"), name);
    }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) throw new FileNotFoundException("APK доступен только для чтения");
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        File apk = file(uri);
        String[] columns = projection != null ? projection
                : new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        MatrixCursor cursor = new MatrixCursor(columns);
        MatrixCursor.RowBuilder row = cursor.newRow();
        for (String column : columns) {
            if (OpenableColumns.DISPLAY_NAME.equals(column)) row.add(apk.getName());
            else if (OpenableColumns.SIZE.equals(column)) row.add(apk.length());
            else row.add(null);
        }
        return cursor;
    }

    @Override public String getType(Uri uri) { return MIME; }
    @Override public boolean onCreate() { return true; }
    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
    @Override public int delete(Uri uri, String selection, String[] args) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri uri, ContentValues values, String where, String[] args) { throw new UnsupportedOperationException(); }
}
