package app.local.yamusicrs.likes;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.os.SystemClock;

/** Одна видимая передача на процесс. Файлами и состоянием очереди владеет Rust. */
public final class DownloadService extends Service {
    private static final String CHANNEL = "downloads";
    private static final int ID = 2;
    private static final int PAUSE = 1, RESUME = 2, CANCEL = 3, TIMEOUT = 4, UNAVAILABLE = 5;
    private static final int STOPPED = 0, TRANSFER = 1, PAUSED = 2, OFFLINE = 3, WIFI = 4;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final long PROCESS = SystemClock.elapsedRealtimeNanos();
    private static final long LEASE = 5 * 60_000L;
    private static native void command(long job, int action);

    // Обновления из JNI могут приходить с разных потоков. После постановки
    // на главный поток нас интересует только последняя версия.
    private static long revision;
    private static long unavailable;
    private static Work current;
    private static boolean starting;
    private static DownloadService running;

    private PowerManager.WakeLock lock;
    private long renewed;
    private long lastShown;
    private boolean foreground;
    private final Runnable redraw = () -> {
        if (running == this && current != null) display(current);
    };

    private static final class Work {
        final long job;
        final int state, done, total, errors;
        Work(long job, int state, int done, int total, int errors) {
            this.job = job;
            this.state = state;
            this.done = done;
            this.total = total;
            this.errors = errors;
        }
    }

    public static void update(Context context, long job, long version, int state,
                              int done, int total, int errors) {
        Context app = context.getApplicationContext();
        Work work = new Work(job, state, done, total, errors);
        MAIN.post(() -> {
            if (version <= revision) return;
            revision = version;
            Work before = current;
            if (state == STOPPED) {
                current = null;
                if (running != null) running.finish();
                return;
            }
            if (unavailable == job) return;
            current = work;
            if (running != null) {
                boolean immediate = before == null || before.job != job || before.state != state;
                running.schedule(immediate);
            } else if (!starting) {
                starting = true;
                try {
                    if (app.startForegroundService(new Intent(app, DownloadService.class)) != null) return;
                } catch (RuntimeException ignored) {
                    // Android 12+ может не разрешить старт после лайка в фоне.
                }
                starting = false;
                reject(job);
            }
        });
    }

    private static void reject(long job) {
        unavailable = job;
        current = null;
        command(job, UNAVAILABLE);
    }

    private PendingIntent action(Work work, int code) {
        Intent intent = new Intent(this, DownloadService.class)
                .setAction("download." + PROCESS + "." + work.job + "." + code)
                .putExtra("process", PROCESS).putExtra("job", work.job).putExtra("command", code);
        return PendingIntent.getService(this, code, intent,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    private Notification notification(Work work) {
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (!foreground && manager.getNotificationChannel(CHANNEL) == null) {
            NotificationChannel channel = new NotificationChannel(CHANNEL, "Загрузка музыки",
                    NotificationManager.IMPORTANCE_LOW);
            channel.setShowBadge(false);
            channel.setSound(null, null);
            manager.createNotificationChannel(channel);
        }
        boolean paused = work.state == PAUSED;
        String title = paused ? "Загрузка приостановлена" : work.state == WIFI ? "Ждём Wi-Fi"
                : work.state == OFFLINE ? "Ждём подключения к сети" : "Загрузка музыки";
        String progress = work.done + " из " + work.total;
        if (work.errors != 0) progress += "  ·  ошибок " + work.errors;
        Intent launch = new Intent(this, MusicActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        Notification.Builder builder = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_download)
                .setContentTitle(title)
                .setContentText("Обработано " + progress)
                .setProgress(work.total, work.done, false)
                .setOnlyAlertOnce(true).setOngoing(true).setShowWhen(false)
                .setCategory(Notification.CATEGORY_PROGRESS)
                .setContentIntent(PendingIntent.getActivity(this, 20, launch, PendingIntent.FLAG_IMMUTABLE))
                .addAction(new Notification.Action.Builder(
                        android.graphics.drawable.Icon.createWithResource(this, paused ? R.drawable.ic_play : R.drawable.ic_pause),
                        paused ? "Продолжить" : "Пауза", action(work, paused ? RESUME : PAUSE)).build())
                .addAction(new Notification.Action.Builder(
                        android.graphics.drawable.Icon.createWithResource(this, android.R.drawable.ic_menu_close_clear_cancel),
                        "Отменить", action(work, CANCEL)).build());
        if (Build.VERSION.SDK_INT >= 31) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        }
        return builder.build();
    }

    // Не перерисовываем шторку для каждого пропущенного файла.
    private void schedule(boolean immediate) {
        MAIN.removeCallbacks(redraw);
        long left = 500 - (SystemClock.uptimeMillis() - lastShown);
        if (immediate || left <= 0) redraw.run();
        else MAIN.postDelayed(redraw, left);
    }

    private void display(Work work) {
        try {
            Notification notice = notification(work);
            if (!foreground) {
                if (Build.VERSION.SDK_INT >= 29) {
                    startForeground(ID, notice, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
                } else {
                    startForeground(ID, notice);
                }
                foreground = true;
            } else {
                getSystemService(NotificationManager.class).notify(ID, notice);
            }
            lastShown = SystemClock.uptimeMillis();
            keepAwake(work.state == TRANSFER);
        } catch (RuntimeException denied) {
            reject(work.job);
            finish();
        }
    }

    // Блокировку держим при передаче с погашенным экраном. Продлеваем её
    // только при фактическом прогрессе, без таймера и без удержания на паузе.
    private void keepAwake(boolean active) {
        if (!active) {
            if (lock != null && lock.isHeld()) lock.release();
            return;
        }
        if (lock == null) {
            lock = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK,
                    "YandexMusicRS:Download");
            lock.setReferenceCounted(false);
        }
        long now = SystemClock.elapsedRealtime();
        if (!lock.isHeld() || now - renewed >= LEASE / 2) {
            lock.acquire(LEASE);
            renewed = now;
        }
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        starting = false;
        Work work = current;
        if (work == null) {
            // Очередь закончилась до старта сервиса или команда осталась от старого процесса.
            stopSelfResult(startId);
            return START_NOT_STICKY;
        }
        running = this;
        if (!foreground) display(work);
        if (foreground && intent != null && intent.getLongExtra("process", -1) == PROCESS
                && intent.getLongExtra("job", -1) == work.job) {
            int code = intent.getIntExtra("command", 0);
            if (code == PAUSE || code == RESUME || code == CANCEL) command(work.job, code);
        }
        return START_NOT_STICKY;
    }

    private void finish() {
        MAIN.removeCallbacks(redraw);
        keepAwake(false);
        if (foreground) stopForeground(STOP_FOREGROUND_REMOVE);
        foreground = false;
        if (running == this) running = null;
        stopSelf();
    }

    /** Android 15 ограничивает общее время dataSync. Сервис завершаем сразу. */
    @Override public void onTimeout(int startId, int type) {
        Work work = current;
        current = null;
        if (work != null) {
            unavailable = work.job;
            command(work.job, TIMEOUT);
        }
        finish();
    }

    @Override public void onDestroy() {
        MAIN.removeCallbacks(redraw);
        keepAwake(false);
        if (running == this) running = null;
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent intent) { return null; }
}
