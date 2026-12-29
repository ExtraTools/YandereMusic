package app.local.yamusicrs.likes;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.Build;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.provider.OpenableColumns;
import android.widget.Toast;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.net.URL;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicReference;
import javax.net.ssl.HttpsURLConnection;

/** Установщику выдаётся доступ только на чтение проверенного APK. */
public final class UpdateProvider extends ContentProvider {
    private static final String MIME = "application/vnd.android.package-archive";
    // Состояния JNI в android/src/updates.rs.
    private static final int IDLE = 0, BUSY = 1, FULL = 3, VERIFY = 4, WAIT_WIFI = 5, EMPTY = 6, CANCELLED = 7;
    private static final int READY = 2;
    // APK прошёл проверку, но Android не открыл установщик.
    static final int READY_HINT = 8;
    private static final AtomicReference<Job> ACTIVE = new AtomicReference<>();
    private static volatile Prepared prepared;

    static int preparedBuild() {
        Prepared current = prepared;
        return current == null ? 0 : current.build;
    }

    static void message(Context context, String text) {
        Toast.makeText(context, text, Toast.LENGTH_LONG).show();
    }

    static final class Prepared {
        final File file;
        final int build;
        final String hash;

        Prepared(File file, int build, String hash) {
            this.file = file;
            this.build = build;
            this.hash = hash;
        }
    }

    private static final class Job implements UpdateDownload.Transport {
        final WeakReference<MusicActivity> owner;
        final Context context;
        volatile boolean cancelled;
        volatile HttpsURLConnection connection;
        ConnectivityManager manager;
        Network wifi;
        long checked;

        Job(MusicActivity activity) {
            owner = new WeakReference<>(activity);
            context = activity.getApplicationContext();
        }

        boolean unmeteredWifi() {
            if (manager == null) return false;
            try {
                NetworkCapabilities caps = wifi == null ? null : manager.getNetworkCapabilities(wifi);
                return caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                        && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                        && caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED);
            } catch (RuntimeException unavailable) {
                return false;
            }
        }

        boolean bindWifi() {
            manager = context.getSystemService(ConnectivityManager.class);
            if (manager == null) return false;
            wifi = manager.getActiveNetwork();
            return unmeteredWifi();
        }

        @Override public HttpsURLConnection connect(URL url) throws IOException {
            // Потеря Wi-Fi обрывает именно этот запрос. Маршрут остальных запросов не меняется.
            connection = (HttpsURLConnection) (wifi == null ? url.openConnection() : wifi.openConnection(url));
            return connection;
        }

        @Override public void check() throws IOException {
            if (cancelled) throw new IOException("Загрузка отменена");
            if (wifi != null && SystemClock.elapsedRealtime() - checked > 1000) {
                checked = SystemClock.elapsedRealtime();
                if (!unmeteredWifi()) throw new IOException("Сеть Wi-Fi недоступна");
            }
        }

        void finish(String label, int state) {
            ACTIVE.compareAndSet(this, null);
            MusicActivity.updateStatus(label, state, state == READY ? 100 : 0);
        }

        void ready(Prepared result, boolean install) {
            prepared = result;
            if (cancelled) {
                result.file.delete();
                prepared = null;
                finish("Загрузка отменена", CANCELLED);
                return;
            }
            finish("Обновление проверено и готово к установке", READY);
            MusicActivity activity = owner.get();
            if (install && activity != null) {
                activity.runOnUiThread(() -> {
                    if (prepared == result) activity.requestInstall(result);
                });
            }
        }
    }

    private static Job begin(MusicActivity activity) {
        if (UpdateInstaller.active()) return null;
        Job job = new Job(activity);
        return ACTIVE.compareAndSet(null, job) ? job : null;
    }

    static void cancel() {
        Job job = ACTIVE.get();
        if (job == null) return;
        job.cancelled = true;
        HttpsURLConnection stream = job.connection;
        if (stream != null) new Thread(stream::disconnect, "music-cancel-update").start();
    }

    static boolean download(MusicActivity activity, String url, String hash, long size, boolean patch,
                         int build, String apkHash, boolean automatic) {
        Job job = begin(activity);
        if (job == null) return false;
        new Thread(() -> {
            File source = null;
            boolean applying = false;
            try {
                File dir = directory(job.context);
                File existing = target(dir, build);
                if (existing.isFile()) {
                    try {
                        Prepared found = verify(job.context, existing, build, apkHash);
                        job.ready(found, !automatic);
                        return;
                    } catch (IOException e) {
                        existing.delete();
                    }
                }
                job.check();
                if (automatic && !job.bindWifi()) {
                    job.finish("Обновление доступно. Ждём безлимитный Wi-Fi", WAIT_WIFI);
                    return;
                }
                long needed = size + (patch ? 2 * size : 0) + (16L << 20);
                if (dir.getUsableSpace() < needed) {
                    job.finish("Освободи место для обновления", IDLE);
                    return;
                }
                source = File.createTempFile("download-", patch ? ".part" : ".apk", dir);
                UpdateDownload.fetch(url, hash, size, source, job, percent ->
                        MusicActivity.updateStatus("Скачиваем " + (patch ? "патч" : "APK") + " · " + percent + "%", BUSY, percent));
                job.check();
                applying = true;
                MusicActivity.updateStatus(patch ? "Применяем патч…" : "Проверяем APK…", VERIFY, 100);
                Prepared result;
                if (patch) {
                    try (InputStream input = new java.io.FileInputStream(source)) {
                        result = stage(job.context, input, dir, true, build, apkHash);
                    }
                } else {
                    result = publish(job.context, source, build, apkHash);
                }
                job.ready(result, !automatic);
            } catch (IOException | RuntimeException | PackageManager.NameNotFoundException e) {
                if (job.cancelled) job.finish("Загрузка отменена", CANCELLED);
                else if (patch && applying) job.finish("Патч не подошёл. Выбран полный APK", FULL);
                else if (!applying && automatic && job.wifi != null && !job.unmeteredWifi()) {
                    job.finish("Соединение прервалось. Ждём безлимитный Wi-Fi", WAIT_WIFI);
                } else if (e instanceof java.net.SocketTimeoutException) {
                    job.finish("GitHub не ответил вовремя. Повтори загрузку", IDLE);
                } else if (e instanceof javax.net.ssl.SSLException) {
                    job.finish("Не удалось установить защищённое соединение с GitHub", IDLE);
                } else if (e instanceof java.net.UnknownHostException || e instanceof java.net.SocketException) {
                    job.finish("Нет соединения с GitHub. Проверь сеть", IDLE);
                } else if (patch) job.finish("Не удалось получить патч. Повтори или скачай APK", IDLE);
                else job.finish(applying ? "APK не прошёл проверку" : "Не удалось скачать APK. Повтори позже", IDLE);
            } finally {
                if (source != null) source.delete();
            }
        }, "music-download-update").start();
        return true;
    }

    static void prepare(MusicActivity activity, Uri uri, boolean patch) {
        Job job = begin(activity);
        if (job == null) return;
        MusicActivity.updateStatus(patch ? "Проверяем и применяем патч…" : "Проверяем APK…", VERIFY, 0);
        new Thread(() -> {
            try {
                Prepared result;
                File dir = directory(job.context);
                try (InputStream input = job.context.getContentResolver().openInputStream(uri)) {
                    if (input == null) throw new IOException("Не удалось открыть файл");
                    result = stage(job.context, input, dir, patch, 0, null);
                }
                job.ready(result, true);
            } catch (IOException | RuntimeException | PackageManager.NameNotFoundException e) {
                String error = e instanceof IOException && e.getMessage() != null
                        ? e.getMessage() : "Не удалось прочитать обновление";
                job.finish(error, patch ? FULL : IDLE);
            }
        }, "music-local-update").start();
    }

    // Возвращаем кнопку установки после перезапуска, в том числе без доступа к GitHub.
    // Результат проверки из прошлого процесса не используем.
    static void restore(MusicActivity activity) {
        Job job = begin(activity);
        if (job == null) return;
        new Thread(() -> {
            try {
                File dir = directory(job.context);
                File[] files = dir.listFiles();
                Prepared newest = null;
                if (files != null) {
                    for (File file : files) {
                        String name = file.getName();
                        if (!name.matches("music-[0-9]+\\.apk")) continue;
                        try {
                            int number = Integer.parseInt(name.substring(6, name.length() - 4));
                            if (number < 1 || (newest != null && number <= newest.build)) {
                                file.delete();
                                continue;
                            }
                            Prepared next = verify(job.context, file, number, null);
                            if (newest != null) newest.file.delete();
                            newest = next;
                        } catch (NumberFormatException | IOException e) {
                            file.delete();
                        }
                    }
                }
                if (newest != null) {
                    job.ready(newest, false);
                    return;
                }
            } catch (IOException | RuntimeException | PackageManager.NameNotFoundException ignored) {
                // Android мог очистить каталог после запуска.
            }
            prepared = null;
            job.finish("", EMPTY);
        }, "music-check-staged").start();
    }

    static void installReady(MusicActivity activity) {
        Job job = begin(activity);
        if (job == null) return;
        MusicActivity.updateStatus("Проверяем APK…", VERIFY, 100);
        new Thread(() -> {
            Prepared current = prepared;
            try {
                if (current == null) throw new IOException("Файл удалён");
                job.ready(verify(job.context, current.file, current.build, current.hash), true);
            } catch (IOException | RuntimeException | PackageManager.NameNotFoundException e) {
                prepared = null;
                job.finish("Файл обновления недоступен. Скачай его ещё раз", IDLE);
            }
        }, "music-install-update").start();
    }

    private static File target(File dir, int build) {
        return new File(dir, "music-" + build + ".apk");
    }

    private static File directory(Context context) throws IOException {
        File dir = new File(context.getCacheDir(), "updates");
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("Нет места для обновления");
        File[] previous = dir.listFiles();
        if (previous != null) {
            for (File file : previous) {
                if (file.getName().startsWith("download-")
                        || System.currentTimeMillis() - file.lastModified() > 7 * 86400000L) file.delete();
            }
        }
        return dir;
    }

    @SuppressWarnings("deprecation")
    private static Prepared stage(Context context, InputStream stream, File dir, boolean patch, int build, String apkHash)
            throws IOException, PackageManager.NameNotFoundException {
        File apk = File.createTempFile("download-", ".apk", dir);
        try {
            try (OutputStream output = new BufferedOutputStream(new FileOutputStream(apk))) {
                InputStream input = new BufferedInputStream(stream);
                if (patch) {
                    int installed = context.getPackageManager().getPackageInfo(context.getPackageName(), 0).versionCode;
                    int target = UpdatePatch.apply(new File(context.getApplicationInfo().sourceDir), installed, input, output);
                    if (build != 0 && build != target) throw new IOException("Сборка патча не совпала с выпуском");
                    build = target;
                } else {
                    byte[] buffer = new byte[65536];
                    int size = 0;
                    int n;
                    while ((n = input.read(buffer)) != -1) {
                        size += n;
                        if (size > UpdatePatch.MAX_APK) throw new IOException("Файл больше 128 МБ");
                        output.write(buffer, 0, n);
                    }
                }
            }
            return publish(context, apk, build, apkHash);
        } finally {
            apk.delete();
        }
    }

    private static Prepared publish(Context context, File apk, int build, String apkHash)
            throws IOException, PackageManager.NameNotFoundException {
        Prepared result = verify(context, apk, build, apkHash);
        File file = target(apk.getParentFile(), result.build);
        if (!apk.renameTo(file)) throw new IOException("Не удалось сохранить обновление");
        return new Prepared(file, result.build, result.hash);
    }

    @SuppressWarnings("deprecation")
    private static Signature[] signers(PackageInfo info) {
        if (Build.VERSION.SDK_INT < 28) return info.signatures;
        return info.signingInfo == null ? null : info.signingInfo.getApkContentsSigners();
    }

    @SuppressWarnings("deprecation")
    static Prepared verify(Context context, File apk, int build, String apkHash)
            throws IOException, PackageManager.NameNotFoundException {
        if (apk.length() <= 0 || apk.length() > UpdatePatch.MAX_APK) throw new IOException("Неверный размер APK");
        String actual = UpdateDownload.digest(apk);
        if (apkHash != null && !apkHash.equals(actual)) throw new IOException("Контрольная сумма APK не совпала");
        PackageManager pm = context.getPackageManager();
        int flags = Build.VERSION.SDK_INT < 28 ? PackageManager.GET_SIGNATURES : PackageManager.GET_SIGNING_CERTIFICATES;
        PackageInfo current = pm.getPackageInfo(context.getPackageName(), flags);
        // На Android 9–10 разбор архива без GET_SIGNATURES может пропустить сбор
        // сертификатов. Запрашиваем оба флага, но сравниваем всё так же строго
        // getApkContentsSigners(), а не старый сертификат из цепочки ротации.
        int archiveFlags = Build.VERSION.SDK_INT <= 29 ? flags | PackageManager.GET_SIGNATURES : flags;
        PackageInfo update = pm.getPackageArchiveInfo(apk.getPath(), archiveFlags);
        Signature[] installed = signers(current);
        if (update == null || !current.packageName.equals(update.packageName)
                || installed == null || installed.length != 1 || !Arrays.equals(installed, signers(update))) {
            throw new IOException("Файл повреждён или подпись приложения не совпала");
        }
        long version = Build.VERSION.SDK_INT < 28 ? update.versionCode : update.getLongVersionCode();
        if (version <= current.versionCode || version > 2100000000L || (build != 0 && version != build)) {
            throw new IOException("Версия обновления не подходит");
        }
        return new Prepared(apk, update.versionCode, actual);
    }

    private File file(Uri uri) {
        String name = uri.getLastPathSegment();
        if (AlphaRelease.ASSET.equals(name) && uri.getPathSegments().size() == 1) {
            return AlphaInstall.target(getContext());
        }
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
