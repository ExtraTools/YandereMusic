package app.local.yamusicrs.likes;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import javax.net.ssl.HttpsURLConnection;
import org.json.JSONException;

/** Планировщик запускает проверку без Activity, аудиосервиса и загрузки libyamusic.so. */
public final class ReleaseJob extends JobService {
    static final String OPEN = "app.local.yamusicrs.likes.SHOW_UPDATES";
    private static final String CHANNEL = "releases";
    private static final int NOTICE = 3, JOB = 103;
    private static final String API = "https://api.github.com/repos/ExtraTools/YandereMusic/releases/latest";
    private static final int LIMIT = 256 * 1024;
    private static final long HOUR = 3_600_000L;

    // Публикация из Rust и JobScheduler проходит через одну очередь. Поток засыпает
    // после короткой работы и завершается, сетевой запрос эту очередь не занимает.
    private static final ThreadPoolExecutor CONTROL = new ThreadPoolExecutor(
            0, 1, 5, TimeUnit.SECONDS, new LinkedBlockingQueue<>(), r -> new Thread(r, "release-state"));
    private static ReleaseInfo waiting;
    private volatile Probe running;

    private static SharedPreferences prefs(Context app) {
        return app.getSharedPreferences(CHANNEL, MODE_PRIVATE);
    }

    @SuppressWarnings("deprecation") // Минимальная версия API 26, номер сборки ограничен 2 100 000 000.
    private static int installed(Context app) {
        try {
            return app.getPackageManager().getPackageInfo(app.getPackageName(), 0).versionCode;
        } catch (PackageManager.NameNotFoundException e) {
            return 0;
        }
    }

    static boolean allowed(Context app) {
        if (Build.VERSION.SDK_INT >= 33 && app.checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED) return false;
        NotificationManager manager = app.getSystemService(NotificationManager.class);
        if (manager == null || !manager.areNotificationsEnabled()) return false;
        NotificationChannel channel = manager.getNotificationChannel(CHANNEL);
        return channel == null || channel.getImportance() != NotificationManager.IMPORTANCE_NONE;
    }

    static void configure(Context app, boolean enabled) {
        CONTROL.execute(() -> {
            SharedPreferences p = prefs(app);
            if (p.getBoolean("enabled", false) != enabled) p.edit().putBoolean("enabled", enabled).commit();
            schedule(app);
        });
    }

    static void refresh(Context app) {
        CONTROL.execute(() -> schedule(app));
    }

    private static void schedule(Context app) {
        SharedPreferences p = prefs(app);
        NotificationManager manager = app.getSystemService(NotificationManager.class);
        JobScheduler scheduler = app.getSystemService(JobScheduler.class);
        boolean enabled = p.getBoolean("enabled", false);
        if (!enabled) waiting = null;
        int notified = p.getInt("notified", 0);
        if (manager != null && notified != 0 && (!enabled || notified <= installed(app))) manager.cancel(NOTICE);
        if (!enabled || !allowed(app)) {
            if (scheduler != null) scheduler.cancel(JOB);
            return;
        }
        if (waiting != null) {
            ReleaseInfo candidate = waiting;
            waiting = null;
            post(app, candidate);
        }
        // Не сбрасываем отсчёт при каждом возврате в приложение. После перезагрузки
        // телефона задание восстановится при запуске без разрешения RECEIVE_BOOT_COMPLETED.
        if (scheduler != null && scheduler.getPendingJob(JOB) == null) {
            JobInfo job = new JobInfo.Builder(JOB, new ComponentName(app, ReleaseJob.class))
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                    .setPeriodic(3 * HOUR, HOUR).build();
            try {
                scheduler.schedule(job);
            } catch (IllegalStateException | SecurityException ignored) {
                // Если система отклонила задание, останется штатная проверка в приложении.
            }
        }
    }

    static void announce(Context app, String version, int build) {
        CONTROL.execute(() -> post(app, new ReleaseInfo(version, build)));
    }

    private static void post(Context app, ReleaseInfo release) {
        SharedPreferences p = prefs(app);
        if (!p.getBoolean("enabled", false) || !release.newer(installed(app), p.getInt("notified", 0))) return;
        if (!allowed(app)) {
            // Ответ мог прийти, пока ещё открыто системное окно запроса разрешения.
            if (waiting == null || release.build > waiting.build) waiting = release;
            return;
        }
        NotificationManager manager = app.getSystemService(NotificationManager.class);
        NotificationChannel channel = new NotificationChannel(CHANNEL, "Обновления приложения",
                NotificationManager.IMPORTANCE_DEFAULT);
        manager.createNotificationChannel(channel);
        Intent open = new Intent(app, MusicActivity.class).setAction(OPEN)
                .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        Notification notice = new Notification.Builder(app, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_sys_download_done)
                .setContentTitle("Доступна версия " + release.version)
                .setContentText("Посмотреть изменения и варианты установки")
                .setContentIntent(PendingIntent.getActivity(app, NOTICE, open, PendingIntent.FLAG_IMMUTABLE))
                .setCategory(Notification.CATEGORY_STATUS).setAutoCancel(true).build();
        try {
            manager.notify(NOTICE, notice);
            p.edit().putInt("notified", release.build).commit();
            waiting = null;
        } catch (SecurityException ignored) {
            // Разрешение отозвано между проверкой и показом. Номер выпуска не отмечаем.
        }
    }

    @Override public boolean onStartJob(JobParameters params) {
        Probe probe = new Probe();
        running = probe;
        new Thread(() -> {
            try {
                if (prefs(this).getBoolean("enabled", false) && allowed(this)) probe.fetch();
            } catch (IOException | JSONException | SecurityException ignored) {
                // Проверим в очередное окно. Фоновая ошибка не прерывает проигрывание.
            } finally {
                CONTROL.execute(() -> {
                    try {
                        if (running == probe && probe.release != null) {
                            post(this, probe.release);
                            if (probe.release.build <= Math.max(installed(this), prefs(this).getInt("notified", 0))) {
                                prefs(this).edit().putString("etag", probe.etag).commit();
                            }
                        }
                    } finally {
                        new Handler(Looper.getMainLooper()).post(() -> {
                            if (running == probe) {
                                running = null;
                                jobFinished(params, false);
                            }
                        });
                    }
                });
            }
        }, "release-check").start();
        return true;
    }

    @Override public boolean onStopJob(JobParameters params) {
        Probe probe = running;
        running = null;
        if (probe != null) {
            HttpsURLConnection connection = probe.connection;
            if (connection != null) CONTROL.execute(connection::disconnect);
        }
        return false;
    }

    private final class Probe {
        volatile HttpsURLConnection connection;
        String etag;
        ReleaseInfo release;

        void fetch() throws IOException, JSONException {
            if (running != this) return;
            HttpsURLConnection http = (HttpsURLConnection) new URL(API).openConnection();
            connection = http;
            try {
                http.setConnectTimeout(6000);
                http.setReadTimeout(8000);
                http.setInstanceFollowRedirects(false);
                http.setRequestProperty("Accept", "application/vnd.github+json");
                http.setRequestProperty("User-Agent", "YandereMusic-Android");
                String saved = prefs(ReleaseJob.this).getString("etag", null);
                if (saved != null) http.setRequestProperty("If-None-Match", saved);
                long deadline = SystemClock.elapsedRealtime() + 18000;
                if (running != this || http.getResponseCode() != 200 || http.getContentLengthLong() > LIMIT) return;
                ByteArrayOutputStream data = new ByteArrayOutputStream();
                byte[] buffer = new byte[8192];
                try (InputStream input = http.getInputStream()) {
                    int n;
                    while ((n = input.read(buffer)) != -1) {
                        if (running != this || SystemClock.elapsedRealtime() > deadline || data.size() + n > LIMIT) return;
                        data.write(buffer, 0, n);
                    }
                }
                etag = http.getHeaderField("ETag");
                release = ReleaseInfo.parse(data.toString(StandardCharsets.UTF_8.name()));
            } finally {
                connection = null;
                http.disconnect();
            }
        }
    }
}
