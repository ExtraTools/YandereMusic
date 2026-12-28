package app.local.yamusicrs.likes;

import android.app.Activity;
import android.app.KeyguardManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.os.SystemClock;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.security.MessageDigest;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Только самообновление после действия пользователя. Автозагрузка заканчивается
 * на проверке файла. Установку и необходимость подтверждения решает Android.
 * Получатель результата не загружает Slint при перезапуске процесса.
 */
public final class UpdateInstaller extends BroadcastReceiver {
    private static final String PREFS = "user-install";
    private static final String RESULT = "app.local.yamusicrs.likes.INSTALL_RESULT";
    private static final String DISMISS = RESULT + ".DISMISS";
    private static final int NOTICE = 5;
    private static final long RETURN_WINDOW_MS = 120_000L;
    private static final AtomicBoolean ACTIVE = new AtomicBoolean();
    private static volatile WeakReference<Activity> visible = new WeakReference<>(null);

    // Обработчик установки может ответить между onPause и onResume, пока
    // поверх плеера ещё открыто системное окно. Читаем только на main looper.
    private static String onReturn;
    // Только системное окно уже проверенной сессии, если запрос пришёл в фоне.
    // Не открываем его сами при возврате в приложение.
    private static Intent confirmation;
    private static volatile boolean left;

    interface Host {
        void showInstallStatus(String text, boolean retry);
        void openPackage(UpdateProvider.Prepared apk);
    }

    private static SharedPreferences state(Context app) {
        return app.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    static void resumed(Activity activity) {
        visible = new WeakReference<>(activity);
        if (confirmation != null) {
            retry("Android ждёт подтверждения. Нажми «Установить»");
        } else if (!ACTIVE.get()) {
            removeNotice(activity);
            if (onReturn != null) {
                ((Host) activity).showInstallStatus(onReturn, true);
                onReturn = null;
            }
        }
    }

    static void paused(Activity activity) {
        if (visible.get() == activity) visible.clear();
    }

    static void userLeft(Activity activity) {
        if (ACTIVE.get()) {
            left = true;
            state(activity).edit().putBoolean("reopen", false).apply();
        }
    }

    private static Activity foreground() {
        Activity a = visible.get();
        return a == null || a.isDestroyed() || a.isFinishing() ? null : a;
    }

    private static void retry(String message) {
        Activity a = foreground();
        if (a == null) onReturn = message;
        else ((Host) a).showInstallStatus(message, true);
    }

    static boolean active() { return ACTIVE.get(); }

    // Вернуться к той же установке можно и из приложения, и из уведомления.
    static boolean resumeConfirmation(Activity owner) {
        if (confirmation == null) return false;
        if (owner == foreground()) {
            try {
                owner.startActivity(confirmation);
                confirmation = null;
                removeNotice(owner);
                ((Host) owner).showInstallStatus("Подтверди установку в Android", false);
            } catch (RuntimeException e) {
                retry("Открой системное окно через уведомление Android");
            }
        }
        return true;
    }

    static void start(Activity owner, UpdateProvider.Prepared apk) {
        if (owner != foreground() || !ACTIVE.compareAndSet(false, true)) return;
        Context app = owner.getApplicationContext();
        left = false;
        onReturn = null;
        ((Host) owner).showInstallStatus("Передаём обновление Android…", false);
        new Thread(() -> stage(app, apk), "music-install-session").start();
    }

    private static void stage(Context app, UpdateProvider.Prepared apk) {
        PackageInstaller installer = null;
        int id = -1;
        boolean committed = false;
        boolean fallback = false;
        String error = "Не удалось начать установку. Повтори попытку";
        try {
            installer = app.getPackageManager().getPackageInstaller();
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
                    PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(app.getPackageName());
            params.setSize(apk.file.length());
            if (Build.VERSION.SDK_INT >= 31) {
                params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
            }
            id = installer.createSession(params);
            try (PackageInstaller.Session session = installer.openSession(id)) {
                if (!writeApk(session, apk)) {
                    error = "Файл изменился. Скачай обновление ещё раз";
                    return;
                }
                // Пока писали файл, пользователь мог перейти в другое приложение.
                if (left || visible.get() == null) {
                    error = "Обновление готово. Нажми «Установить»";
                    return;
                }
                // Разрешаем ОС дополнить только явный Intent приватного получателя.
                // Случайный URI отличает даже повторную установку того же APK.
                String tag = "rs-install:" + UUID.randomUUID();
                Intent result = new Intent(app, UpdateInstaller.class).setAction(RESULT)
                        .setData(Uri.parse(tag)).addFlags(Intent.FLAG_RECEIVER_FOREGROUND);
                int flags = PendingIntent.FLAG_UPDATE_CURRENT;
                if (Build.VERSION.SDK_INT >= 31) flags |= PendingIntent.FLAG_MUTABLE;
                PendingIntent receipt = PendingIntent.getBroadcast(app, id, result, flags);
                if (!state(app).edit().clear().putInt("id", id).putInt("build", apk.build)
                        .putLong("started", SystemClock.elapsedRealtime()).putString("tag", tag)
                        .putBoolean("reopen", true).commit()) return;
                if (left || visible.get() == null) {
                    error = "Обновление готово. Нажми «Установить»";
                    return;
                }
                session.commit(receipt.getIntentSender());
                committed = true;
            }
        } catch (IOException e) {
            error = "Не удалось подготовить установку. Проверь свободное место";
        } catch (RuntimeException e) {
            // Отдельные прошивки оставляют сторонним источникам только системное окно.
            fallback = true;
        } finally {
            if (!committed) {
                if (id >= 0 && installer != null) {
                    try { installer.abandonSession(id); } catch (RuntimeException ignored) {}
                }
                state(app).edit().clear().apply();
                final boolean open = fallback;
                final String hint = error;
                new Handler(Looper.getMainLooper()).post(() -> {
                    ACTIVE.set(false);
                    Activity a = foreground();
                    if (a == null || !open || left) {
                        retry(hint);
                    } else {
                        Host host = (Host) a;
                        host.showInstallStatus("Подтверди установку в Android", true);
                        host.openPackage(apk);
                    }
                });
            }
        }
    }

    private static boolean writeApk(PackageInstaller.Session session, UpdateProvider.Prepared apk)
            throws IOException {
        // Имя пакета, подпись, код версии и SHA-256 уже проверены в UpdateProvider.
        // Повторно сверяем именно байты, отданные системе, без второго APK в памяти.
        long size = apk.file.length();
        if (size <= 0 || size > UpdatePatch.MAX_APK) return false;
        MessageDigest hash = UpdateDownload.sha256();
        try (FileInputStream in = new FileInputStream(apk.file);
             OutputStream out = session.openWrite("base.apk", 0, size)) {
            byte[] buffer = new byte[65536];
            int n;
            while ((n = in.read(buffer)) != -1) {
                if ((size -= n) < 0) return false;
                hash.update(buffer, 0, n);
                out.write(buffer, 0, n);
            }
            if (size != 0 || !apk.hash.equals(UpdateDownload.hex(hash.digest()))) return false;
            session.fsync(out);
            return true;
        }
    }

    @SuppressWarnings("deprecation")
    @Override public void onReceive(Context context, Intent intent) {
        Context app = context.getApplicationContext();
        SharedPreferences p = state(app);
        int target = p.getInt("build", 0);
        if (target <= 0) return;
        boolean replaced = Intent.ACTION_MY_PACKAGE_REPLACED.equals(intent.getAction());
        boolean dismissed = DISMISS.equals(intent.getAction());
        if (!replaced && !((RESULT.equals(intent.getAction()) || dismissed)
                && p.getString("tag", "").equals(intent.getDataString())
                && p.getInt("id", -2) == intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1))) return;
        int status = dismissed ? PackageInstaller.STATUS_FAILURE_ABORTED
                : replaced ? PackageInstaller.STATUS_SUCCESS
                : intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        Activity a = foreground();
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent prompt = intent.getParcelableExtra(Intent.EXTRA_INTENT);
            if (prompt != null) {
                // Только ответ PackageInstaller на нашу сессию. Не читаем файлы,
                // ссылки или произвольные Intent из экспортированной Activity.
                prompt.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_NO_USER_ACTION);
                if (a != null) {
                    try {
                        ((Host) a).showInstallStatus("Подтверди установку в Android", false);
                        a.startActivity(prompt);
                        return;
                    } catch (RuntimeException ignored) {}
                }
                if (notify(app, prompt, "Подтверди установку", "Открыть системное окно Android", intent)) {
                    // Если это уведомление смахнули, deleteIntent разблокирует повтор.
                    ACTIVE.set(true);
                    confirmation = prompt;
                    if (a != null) retry("Подтверди установку через уведомление Android");
                    return;
                }
            }
        }
        if (dismissed || status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            try {
                app.getPackageManager().getPackageInstaller().abandonSession(p.getInt("id", -1));
            } catch (RuntimeException ignored) {}
        }
        long elapsed = SystemClock.elapsedRealtime() - p.getLong("started", -RETURN_WINDOW_MS);
        boolean reopen = p.getBoolean("reopen", false) && elapsed >= 0 && elapsed < RETURN_WINDOW_MS;
        p.edit().clear().apply();
        confirmation = null;
        ACTIVE.set(false);
        removeNotice(app);
        if (status != PackageInstaller.STATUS_SUCCESS) {
            retry(status == PackageInstaller.STATUS_FAILURE_ABORTED ? "Установка отменена"
                    : status == PackageInstaller.STATUS_FAILURE_STORAGE ? "Для обновления не хватает места"
                    : status == PackageInstaller.STATUS_FAILURE_BLOCKED ? "Android заблокировал установку"
                    : "Android не установил обновление. Повтори попытку");
            return;
        }
        try {
            if (app.getPackageManager().getPackageInfo(app.getPackageName(), 0).versionCode != target) return;
        } catch (PackageManager.NameNotFoundException e) {
            return;
        }
        if (a != null) return;
        Intent launch = new Intent(app, MusicActivity.class)
                .setAction(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        // Пользователь мог уйти с экрана во время обновления. Не будим телефон.
        PowerManager power = app.getSystemService(PowerManager.class);
        KeyguardManager keyguard = app.getSystemService(KeyguardManager.class);
        if (reopen && power != null && power.isInteractive() && keyguard != null && !keyguard.isKeyguardLocked()) {
            try { app.startActivity(launch); } catch (RuntimeException ignored) {}
        }
        // Android может молча отклонить переход из фона. Если окно уже вернулось,
        // уведомление не понадобится. На отказ в уведомлениях отвечаем без ошибки.
        PendingResult result = goAsync();
        new Handler(Looper.getMainLooper()).postDelayed(() -> {
            try {
                if (foreground() == null) {
                    notify(app, launch, "Обновление установлено", "Открыть Яндекс Музыку RS", null);
                }
            } finally {
                result.finish();
            }
        }, 1800);
    }

    private static void removeNotice(Context app) {
        try {
            NotificationManager manager = app.getSystemService(NotificationManager.class);
            if (manager != null) manager.cancel(NOTICE);
        } catch (RuntimeException ignored) {}
    }

    private static boolean notify(Context app, Intent action, String title, String detail, Intent request) {
        try {
            if (!ReleaseJob.allowed(app)) return false;
            NotificationManager manager = app.getSystemService(NotificationManager.class);
            if (manager == null) return false;
            manager.createNotificationChannel(new NotificationChannel(ReleaseJob.CHANNEL,
                    "Обновления приложения", NotificationManager.IMPORTANCE_DEFAULT));
            PendingIntent tap = PendingIntent.getActivity(app, NOTICE, action,
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            Notification.Builder note = new Notification.Builder(app, ReleaseJob.CHANNEL)
                    .setSmallIcon(android.R.drawable.stat_sys_download_done)
                    .setContentTitle(title).setContentText(detail).setContentIntent(tap)
                    .setOnlyAlertOnce(true).setAutoCancel(true);
            if (request != null) {
                int id = request.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1);
                Intent close = new Intent(app, UpdateInstaller.class).setAction(DISMISS)
                        .setData(request.getData()).putExtra(PackageInstaller.EXTRA_SESSION_ID, id);
                note.setDeleteIntent(PendingIntent.getBroadcast(app, id, close,
                        PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_ONE_SHOT));
            }
            manager.notify(NOTICE, note.build());
            return true;
        } catch (RuntimeException ignored) {
            return false;
        }
    }
}
