package app.local.yamusicrs.likes;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;

import java.io.File;
import java.io.IOException;
import java.lang.ref.WeakReference;
import java.net.URL;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import javax.net.ssl.HttpsURLConnection;

/**
 * Opt-in companion app. The stable app's staged APK, permission result,
 * version history, credentials and update notifications are never reused here.
 */
final class AlphaInstall {
    interface Reporter { void status(String detail, int state, int percent); }
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final ExecutorService IO = Executors.newSingleThreadExecutor();
    private static final int GET = 0, LOADING = 1, READY = 2, OPEN = 3, CONFLICT = 4, FAILED = 5, CHECK = 6, WAIT = 7;
    private static final String MIME = "application/vnd.android.package-archive";
    private static final int ACCESS = 21;
    private static WeakReference<Activity> visible = new WeakReference<>(null);
    private static Reporter presenter;
    // All mutable state belongs to Android's main thread, except Job's volatile fields.
    private static Job active;
    private static int visit, lastState = GET, lastPercent;
    private static String lastText = "";
    private static boolean showing, asking, continueInstall;

    private AlphaInstall() { }

    static void resumed(Activity activity, Reporter reporter) {
        visible = new WeakReference<>(activity);
        presenter = reporter;
        if (!showing) return;
        boolean consent = continueInstall;
        continueInstall = false;
        if (active == null) inspect(activity, consent, false);
        else display(lastText, lastState, lastPercent);
    }

    static void paused(Activity activity) {
        if (visible.get() != activity) return;
        visible.clear();
        presenter = null;
        visit++; // A late download must not pop a system activity over another app.
    }

    static void permissionResult(Activity activity, int request) {
        if (request != ACCESS || !asking) return;
        asking = false;
        if (!showing) return;
        boolean allowed = activity.getPackageManager().canRequestPackageInstalls();
        if (visible.get() == activity) inspect(activity, allowed, false);
        else continueInstall = allowed;
    }

    /** -1 leaves the page, 0 opens it, 1 performs the visible action, 2 cancels. */
    static void command(Activity activity, int what) {
        if (what == -1) {
            showing = false;
            asking = continueInstall = false;
            visit++;
            return;
        }
        if (what == 0) {
            showing = true;
            if (active != null) display(lastText, lastState, lastPercent);
            else if (visible.get() == activity) inspect(activity, false, false);
            return;
        }
        if (!showing || visible.get() != activity) return;
        if (what == 2 && active != null && lastState == LOADING) {
            active.cancel();
            display("Отменяем загрузку…", CHECK, 0);
        } else if (what == 1 && active == null && !asking && lastState != CONFLICT) {
            inspect(activity, true, lastState == GET || lastState == FAILED);
        }
    }

    private static void display(String text, int state, int percent) {
        lastState = state;
        lastText = text;
        lastPercent = percent;
        if (showing && presenter != null) presenter.status(text, state, percent);
    }

    static File target(Context app) {
        return new File(new File(app.getCacheDir(), "alpha"), AlphaRelease.ASSET);
    }

    private static void inspect(Activity owner, boolean proceed, boolean fetch) {
        if (active != null) return;
        Job job = new Job(owner.getApplicationContext(), visit, proceed, fetch, lastState == OPEN);
        active = job;
        display("Проверяем Alpha…", CHECK, 0);
        IO.execute(job);
    }

    static int signatureFlags() {
        return Build.VERSION.SDK_INT >= 28 ? PackageManager.GET_SIGNING_CERTIFICATES : PackageManager.GET_SIGNATURES;
    }

    static boolean signed(PackageInfo info) {
        if (info == null || !AlphaRelease.APP.equals(info.packageName)) return false;
        Signature[] certs = Build.VERSION.SDK_INT >= 28 && info.signingInfo != null
                ? info.signingInfo.getApkContentsSigners() : info.signatures;
        return certs != null && certs.length == 1 && AlphaRelease.SIGNER.equals(
                UpdateDownload.hex(UpdateDownload.sha256().digest(certs[0].toByteArray())));
    }

    private static long build(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }

    static boolean verified(PackageManager pm, File apk, AlphaRelease release) throws IOException {
        if (release == null || apk.length() != release.size || !release.hash.equals(UpdateDownload.digest(apk))) return false;
        int flags = signatureFlags();
        if (Build.VERSION.SDK_INT <= 29) flags |= PackageManager.GET_SIGNATURES;
        PackageInfo info = pm.getPackageArchiveInfo(apk.getAbsolutePath(), flags);
        return signed(info) && build(info) == AlphaRelease.BUILD && AlphaRelease.VERSION.equals(info.versionName)
            && info.applicationInfo != null && (info.applicationInfo.flags &
                (android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE | android.content.pm.ApplicationInfo.FLAG_TEST_ONLY)) == 0;
    }

    private static final class Job implements UpdateDownload.Transport, Runnable {
        final Context app;
        final boolean proceed, fetch, open;
        final int request;
        volatile boolean cancelled;
        volatile HttpsURLConnection current;

        Job(Context context, int token, boolean proceed, boolean fetch, boolean open) {
            this.app = context;
            this.request = token;
            this.proceed = proceed;
            this.fetch = fetch;
            this.open = open;
        }

        void cancel() {
            cancelled = true;
            HttpsURLConnection connection = current;
            if (connection != null) new Thread(connection::disconnect, "AlphaCancel").start();
        }

        @Override public void check() throws IOException {
            if (cancelled) throw new IOException("Отменено");
        }

        @Override public HttpsURLConnection connect(URL url) throws IOException {
            for (int hop = 0; hop <= 4; hop++) {
                check();
                if (!trusted(url)) throw new IOException("Неверный адрес выпуска");
                HttpsURLConnection c = (HttpsURLConnection) url.openConnection();
                current = c;
                c.setUseCaches(false);
                c.setInstanceFollowRedirects(false);
                c.setConnectTimeout(15000);
                c.setReadTimeout(20000);
                c.setRequestProperty("Accept-Encoding", "identity");
                c.setRequestProperty("User-Agent", "YandexMusicRS-Android");
                boolean keep = false;
                try {
                    check();
                    int code = c.getResponseCode();
                    if (code != 301 && code != 302 && code != 303 && code != 307 && code != 308) {
                        keep = true;
                        return c;
                    }
                    String location = c.getHeaderField("Location");
                    if (location == null) throw new IOException("Файл выпуска не найден");
                    url = new URL(url, location);
                } finally {
                    if (!keep) c.disconnect();
                }
            }
            throw new IOException("Недоступен файл выпуска");
        }

        private static AlphaRelease available; // Accessed only by the single I/O worker.
        private static long checkedAt;

        private AlphaRelease release() throws IOException {
            if (available != null && android.os.SystemClock.elapsedRealtime() - checkedAt < 300000) return available;
            HttpsURLConnection c = (HttpsURLConnection) new URL(AlphaRelease.ENDPOINT).openConnection();
            current = c;
            try {
                c.setUseCaches(false);
                c.setInstanceFollowRedirects(false);
                c.setConnectTimeout(8000);
                c.setReadTimeout(10000);
                c.setRequestProperty("Accept", "application/vnd.github+json");
                c.setRequestProperty("User-Agent", "YandexMusicRS-Android");
                int code = c.getResponseCode();
                if (code == 404) return null;
                if (code != 200) throw new IOException("Проверка Alpha недоступна");
                try (java.io.InputStream in = c.getInputStream()) {
                    available = AlphaRelease.read(in);
                    checkedAt = android.os.SystemClock.elapsedRealtime();
                    return available;
                }
            } finally {
                c.disconnect();
                current = null;
            }
        }

        void progress(int value) {
            UI.post(() -> {
                if (active == this && !cancelled) display("Загрузка Alpha · " + value + "%", LOADING, value);
            });
        }

        void result(int state, String text) {
            UI.post(() -> {
                if (active != this) return;
                active = null;
                if (cancelled) {
                    display("Загрузка отменена", GET, 0);
                    return;
                }
                display(text, state, state == GET ? 0 : 100);
                Activity a = visible.get();
                if (!proceed || !showing || a == null || visit != request || a.isFinishing() || a.isDestroyed()) return;
                if (state == OPEN && open) launch(a);
                else if (state == READY) install(a);
            });
        }

        @Override public void run() {
            File apk = target(app);
            File part = new File(apk.getParentFile(), "loading.tmp.apk");
            try {
                PackageManager pm = app.getPackageManager();
                try {
                    PackageInfo found = pm.getPackageInfo(AlphaRelease.APP, signatureFlags());
                    if (!signed(found)) {
                        result(CONFLICT, "Приложение с этим именем имеет другую подпись");
                        return;
                    }
                    if (build(found) >= AlphaRelease.BUILD) {
                        if (apk.exists()) apk.delete();
                        result(OPEN, "Alpha уже установлена");
                        return;
                    }
                } catch (PackageManager.NameNotFoundException absent) { /* Fresh install */ }
                android.content.SharedPreferences receipt = app.getSharedPreferences("bld-" + AlphaRelease.TAG, 0);
                if (apk.exists()) {
                    AlphaRelease saved = AlphaRelease.values(receipt.getLong("size", 0), receipt.getString("hash", ""));
                    if (verified(pm, apk, saved)) {
                        result(READY, "Alpha проверена и готова к установке");
                        return;
                    }
                    if (!apk.delete()) throw new IOException();
                }
                AlphaRelease release;
                try {
                    release = release();
                } catch (IOException | RuntimeException error) {
                    result(WAIT, "Не удалось проверить доступ. Проверь подключение к сети");
                    return;
                }
                if (release == null) {
                    result(WAIT, "Тестирование скоро откроется. Проверь доступ чуть позже");
                    return;
                }
                if (!fetch) {
                    result(GET, "");
                    return;
                }
                if (!apk.getParentFile().isDirectory() && !apk.getParentFile().mkdirs()) throw new IOException();
                progress(0);
                HttpsURLConnection c = connect(new URL(AlphaRelease.URL));
                try {
                    if (c.getResponseCode() != 200) throw new IOException("Недоступен файл выпуска");
                    long expected = c.getContentLengthLong();
                    if (expected >= 0 && expected != release.size) throw new IOException("Неверный размер");
                    try (java.io.InputStream in = c.getInputStream();
                         java.io.FileOutputStream out = new java.io.FileOutputStream(part)) {
                        UpdateDownload.copy(in, out, release.hash, release.size, this, this::progress);
                    }
                } finally {
                    c.disconnect();
                }
                check();
                UI.post(() -> { if (active == this && !cancelled) display("Проверяем подпись…", CHECK, 100); });
                if (!verified(pm, part, release)) {
                    result(FAILED, "Проверка APK не пройдена. Попробуй скачать ещё раз");
                    return;
                }
                check();
                if (!part.renameTo(apk)) throw new IOException();
                receipt.edit().putString("hash", release.hash).putLong("size", release.size).apply();
                result(READY, "Alpha проверена и готова к установке");
            } catch (IOException | RuntimeException error) {
                result(FAILED, "Не удалось получить Alpha. Проверь сеть и свободное место");
            } finally {
                current = null;
                if (part.exists()) part.delete();
            }
        }
    }

    static boolean trusted(URL url) {
        String host = url.getHost();
        return "https".equals(url.getProtocol()) && url.getUserInfo() == null &&
                (url.getPort() == -1 || url.getPort() == 443) &&
                ("github.com".equals(host) || "release-assets.githubusercontent.com".equals(host)
                    || "objects.githubusercontent.com".equals(host) || "github-releases.githubusercontent.com".equals(host));
    }

    private static void launch(Activity activity) {
        try {
            Intent intent = activity.getPackageManager().getLaunchIntentForPackage(AlphaRelease.APP);
            if (intent == null || intent.getComponent() == null ||
                    !AlphaRelease.APP.equals(intent.getComponent().getPackageName())) throw new ActivityNotFoundException();
            activity.startActivity(intent);
        } catch (RuntimeException unavailable) {
            display("Открой Alpha через список приложений", OPEN, 100);
        }
    }

    static Intent installer(Context context) {
        Uri uri = new Uri.Builder().scheme("content").authority(context.getPackageName() + ".updates")
                .appendPath(AlphaRelease.ASSET).build();
        Intent intent = new Intent(Intent.ACTION_VIEW).setDataAndType(uri, MIME);
        intent.setClipData(ClipData.newRawUri("Alpha", uri));
        return intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
    }

    private static void install(Activity activity) {
        try {
            if (!activity.getPackageManager().canRequestPackageInstalls()) {
                asking = true;
                display("Разреши установку приложений из RS", READY, 100);
                activity.startActivityForResult(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + activity.getPackageName())), ACCESS);
            } else {
                activity.startActivity(installer(activity));
            }
        } catch (RuntimeException unavailable) {
            asking = false;
            display("Android не открыл установщик. Проверь разрешения RS", READY, 100);
        }
    }
}
