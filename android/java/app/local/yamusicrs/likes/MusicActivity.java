package app.local.yamusicrs.likes;

import android.app.NativeActivity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import java.io.IOException;
import android.os.ParcelFileDescriptor;

public final class MusicActivity extends NativeActivity implements UpdateInstaller.Host {
    static { System.loadLibrary("yamusic"); }
    private static native void route(String target);
    private static native void rescan();
    private static native boolean exportLogTo(int fd);

    private static final int PICK_APK = 10;
    private static final int PICK_PATCH = 11;

    private static final int INSTALL_ACCESS = 12;
    private static final int EXPORT_LOG = 13;
    private boolean pickingLog;
    private boolean resumed;
    private boolean installAfterPermission;

    private static native void reportAlpha(String status, int state, int percent);

    public void alphaAction(int action) {
        runOnUiThread(() -> AlphaInstall.command(this, action));
    }

    private static native void reportUpdate(String status, int state, int percent, int preparedBuild);

    static void updateStatus(String status, int state, int percent) {
        reportUpdate(status, state, percent, UpdateProvider.preparedBuild());
    }

    public boolean downloadUpdate(String url, String hash, long size, boolean patch, int build,
                               String apkHash, boolean automatic) {
        return UpdateProvider.download(this, url, hash, size, patch, build, apkHash, automatic);
    }

    public void restoreUpdate() { UpdateProvider.restore(this); }

    public void cancelUpdate() { UpdateProvider.cancel(); }

    public void installReady() {
        runOnUiThread(() -> {
            if (!UpdateInstaller.resumeConfirmation(this)) UpdateProvider.installReady(this);
        });
    }

    private static final int DOWNLOAD_NOTIFICATIONS = 14;
    private static volatile boolean askedForNotifications;
    private volatile boolean releaseNotices;

    public void configureReleaseNotifications(boolean enabled) {
        releaseNotices = enabled;
        ReleaseJob.configure(getApplicationContext(), enabled);
    }

    public void notifyRelease(String version, int build) {
        ReleaseJob.announce(getApplicationContext(), version, build);
    }

    public boolean releaseNotificationsAllowed() {
        return ReleaseJob.allowed(this);
    }

    public boolean canRequestNotifications() {
        return android.os.Build.VERSION.SDK_INT >= 33 && !askedForNotifications
                && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)
                        != android.content.pm.PackageManager.PERMISSION_GRANTED;
    }

    public void requestDownloadNotifications() {
        if (android.os.Build.VERSION.SDK_INT < 33) return;
        runOnUiThread(() -> {
            String permission = android.Manifest.permission.POST_NOTIFICATIONS;
            if (!canRequestNotifications() || !resumed || isFinishing() || isDestroyed()) return;
            askedForNotifications = true;
            requestPermissions(new String[]{permission}, DOWNLOAD_NOTIFICATIONS);
        });
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        UpdateInstaller.resumed(this);
        AlphaInstall.resumed(this, MusicActivity::reportAlpha);
        // Пользователь мог изменить разрешение или канал в системных настройках.
        if (releaseNotices) ReleaseJob.refresh(getApplicationContext());
        if (installAfterPermission) {
            installAfterPermission = false;
            installReady();
        }
    }

    @Override protected void onPause() {
        resumed = false;
        AlphaInstall.paused(this);
        UpdateInstaller.paused(this);
        super.onPause();
    }

    @Override protected void onUserLeaveHint() {
        UpdateInstaller.userLeft(this);
        super.onUserLeaveHint();
    }

    @Override public void showInstallStatus(String text, boolean retry) {
        updateStatus(text, retry ? UpdateProvider.READY_HINT : 9, 100);
    }

    @Override public void openPackage(UpdateProvider.Prepared apk) {
        if (!resumed || isFinishing() || isDestroyed()) return;
        try {
            Uri uri = new Uri.Builder().scheme("content").authority(getPackageName() + ".updates")
                    .appendPath(apk.file.getName()).build();
            startActivity(new Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, "application/vnd.android.package-archive")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION));
        } catch (android.content.ActivityNotFoundException | SecurityException e) {
            showInstallStatus("Android не разрешил открыть установщик", true);
        }
    }

    // Не открываем внешнее окно, пока приложение свёрнуто.
    void requestInstall(UpdateProvider.Prepared apk) {
        if (!resumed || isFinishing() || isDestroyed()) return;
        try {
            if (!getPackageManager().canRequestPackageInstalls()) {
                Intent settings = new Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + getPackageName()));
                startActivityForResult(settings, INSTALL_ACCESS);
            } else {
                UpdateInstaller.start(this, apk);
            }
        } catch (android.content.ActivityNotFoundException | SecurityException e) {
            updateStatus("Android не разрешил открыть установщик", UpdateProvider.READY_HINT, 100);
        }
    }

    public void pickUpdate(boolean patch) {
        runOnUiThread(() -> {
            Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*");
            try {
                startActivityForResult(picker, patch ? PICK_PATCH : PICK_APK);
            } catch (android.content.ActivityNotFoundException e) {
                UpdateProvider.message(this, "Нет приложения для выбора файла");
            }
        });
    }

    public void exportLog() {
        runOnUiThread(() -> {
            if (pickingLog || !resumed || isFinishing() || isDestroyed()) return;
            Intent picker = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("text/plain")
                    .putExtra(Intent.EXTRA_TITLE, "Music-log.txt");
            try {
                startActivityForResult(picker, EXPORT_LOG);
                pickingLog = true;
            } catch (android.content.ActivityNotFoundException | SecurityException e) {
                UpdateProvider.message(this, "Не удалось открыть окно сохранения");
            }
        });
    }

    // У потока только контекст приложения. Ни окно, ни временную копию журнала не сохраняем.
    private static void writeLog(Context context, Uri uri) {
        boolean saved = false;
        try (ParcelFileDescriptor output = context.getContentResolver().openFileDescriptor(uri, "wt")) {
            saved = output != null && exportLogTo(output.getFd());
        } catch (IOException | RuntimeException e) {
            saved = false;
        }
        String text = saved ? "Журнал сохранён" : "Не удалось сохранить журнал";
        new Handler(Looper.getMainLooper()).post(() -> UpdateProvider.message(context, text));
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        AlphaInstall.permissionResult(this, request);
        if (request == EXPORT_LOG) {
            pickingLog = false;
            if (result != RESULT_OK) return;
            Uri uri = data == null ? null : data.getData();
            if (uri == null || !"content".equals(uri.getScheme())) {
                UpdateProvider.message(this, "Не удалось сохранить журнал");
                return;
            }
            Context app = getApplicationContext();
            new Thread(() -> writeLog(app, uri), "music-log-export").start();
        } else if (request == INSTALL_ACCESS) {
            if (getPackageManager().canRequestPackageInstalls()) {
                // Android вызывает onActivityResult до onResume.
                if (resumed) installReady();
                else installAfterPermission = true;
            } else {
                updateStatus("Для установки разреши обновления из этого приложения", UpdateProvider.READY_HINT, 100);
            }
        } else if ((request == PICK_APK || request == PICK_PATCH) && result == RESULT_OK && data != null) {
            Uri uri = data.getData();
            if (uri != null && "content".equals(uri.getScheme())) {
                UpdateProvider.prepare(this, uri, request == PICK_PATCH);
            }
        }
    }

    public void findMusic() {
        runOnUiThread(() -> {
            String permission = android.os.Build.VERSION.SDK_INT >= 33
                    ? android.Manifest.permission.READ_MEDIA_AUDIO : android.Manifest.permission.READ_EXTERNAL_STORAGE;
            if (checkSelfPermission(permission) == android.content.pm.PackageManager.PERMISSION_GRANTED) {
                rescan();
            } else {
                requestPermissions(new String[]{permission}, 2);
            }
        });
    }

    @Override public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code == 2) rescan();
        if (code == DOWNLOAD_NOTIFICATIONS && releaseNotices) {
            ReleaseJob.refresh(getApplicationContext());
        }
        if (code == DOWNLOAD_NOTIFICATIONS && (results.length == 0
                || results[0] != android.content.pm.PackageManager.PERMISSION_GRANTED)) {
            android.widget.Toast.makeText(this, "Уведомления выключены. Разрешить их можно в настройках Android",
                    android.widget.Toast.LENGTH_LONG).show();
        }
    }

    // NativeActivity получает поверхность раньше первого кадра Slint.
    // Держим системную заставку до отрисовки окна, независимо от сети и входа.
    private boolean presented;
    private Runnable dismissSplash;

    private static final class Splash {
        static void install(MusicActivity activity) {
            activity.getSplashScreen().setOnExitAnimationListener(view -> {
                activity.dismissSplash = view::remove;
                if (activity.presented) activity.finishSplash();
                else view.postDelayed(activity::finishSplash, 2500);
            });
        }
    }

    private void finishSplash() {
        Runnable remove = dismissSplash;
        dismissSplash = null;
        if (remove != null) remove.run();
    }

    // Вызывается один раз для каждого окна из потока Slint.
    // Режимы другого разрешения не повышают потолок этого окна.
    // Не меняем системную частоту и не принуждаем панель работать на максимуме.
    @SuppressWarnings("deprecation")
    public int maximumFrameRate() {
        try {
            android.view.Display d = getWindowManager().getDefaultDisplay();
            android.view.Display.Mode current = d.getMode();
            float highest = d.getRefreshRate();
            for (android.view.Display.Mode mode : d.getSupportedModes()) {
                if (mode.getPhysicalWidth() == current.getPhysicalWidth()
                        && mode.getPhysicalHeight() == current.getPhysicalHeight()) {
                    highest = Math.max(highest, mode.getRefreshRate());
                }
            }
            return Math.round(highest);
        } catch (RuntimeException unavailable) {
            return 0;
        }
    }

    public void firstFrame() {
        if (android.os.Build.VERSION.SDK_INT < 31) return;
        runOnUiThread(() -> {
            presented = true;
            if (dismissSplash != null) getWindow().getDecorView().postOnAnimation(this::finishSplash);
        });
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        SystemBars.layout(this);
        if (android.os.Build.VERSION.SDK_INT >= 31) Splash.install(this);
        if (state == null) accept(getIntent());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        accept(intent);
    }

    private void accept(Intent intent) {
        if (intent == null) return;
        if (ReleaseJob.OPEN.equals(intent.getAction())) {
            if ((intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) route("updates");
            return;
        }
        if (!Intent.ACTION_VIEW.equals(intent.getAction())) return;
        Uri uri = intent.getData();
        if (uri == null || !("https".equals(uri.getScheme()) || "http".equals(uri.getScheme()))) return;
        String target = MusicLinks.parse(uri.getEncodedAuthority(), uri.getEncodedPath());
        if (target != null) route(target);
    }
}
