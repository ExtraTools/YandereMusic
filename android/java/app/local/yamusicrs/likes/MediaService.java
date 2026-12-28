package app.local.yamusicrs.likes;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.database.ContentObserver;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import android.provider.Settings;

/** Плеер в шторке и на экране блокировки. Пока играет музыка, держит процесс на переднем плане. */
public class MediaService extends Service {
    static final int PLAY = 0, PAUSE = 1, NEXT = 2, PREV = 3, LIKE = 4, DISLIKE = 5;

    static native void action(int code);

    static native void seek(long ms);

    static native void volume(int level, int max);

    private static int lastLevel = -1, lastMax;

    // Кнопки меняют громкость STREAM_MUSIC и при погашенном экране.
    public static synchronized void readVolume(Context ctx) {
        AudioManager am = ctx.getApplicationContext().getSystemService(AudioManager.class);
        if (am == null) return;
        int max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC);
        int level = am.getStreamVolume(AudioManager.STREAM_MUSIC);
        if (max > 0 && (level != lastLevel || max != lastMax)) {
            lastLevel = level;
            lastMax = max;
            volume(level, max);
        }
    }

    // Подписка существует, пока звук активен. Опрос по таймеру не нужен.
    private static ContentObserver volumeObserver;
    private static boolean starting;
    private static State state;
    private static Bitmap artwork;
    private static Runnable delivery;
    private static long epoch;
    private static State pending;

    private static final class State {
        final String title, artist;
        final long generation, duration, position, at;
        final boolean playing, buffering, liked, hasTrack;

        State(String title, String artist, long generation, long duration, long position,
                boolean playing, boolean buffering, boolean liked, boolean hasTrack) {
            this.title = title;
            this.artist = artist;
            this.generation = generation;
            this.duration = duration;
            this.position = position;
            this.playing = playing;
            this.buffering = buffering;
            this.liked = liked;
            this.hasTrack = hasTrack;
            at = SystemClock.elapsedRealtime();
        }

        boolean active() { return playing || buffering; }

        String likeLabel() { return liked ? "Убрать из «Мне нравится»" : "Нравится"; }

        int likeIcon() { return liked ? R.drawable.ic_liked : R.drawable.ic_like; }

        boolean sameTrack(State previous) {
            return previous != null && previous.generation == generation && previous.duration == duration
                    && title.equals(previous.title) && artist.equals(previous.artist);
        }
    }

    private static final String CHANNEL = "playback";
    private static final int ID = 1;
    private static final Handler main = new Handler(Looper.getMainLooper());

    private static Context app;
    private static MediaSession session;
    private static SessionPublisher publisher;
    private static Notification notification;
    private static MediaService running;
    private static boolean playing;
    private static AudioFocusRequest focus;
    private enum Interruption { NONE, WAITING_FOR_FOCUS, RESUMING }
    private static Interruption interruption = Interruption.NONE;
    // Удерживаем уже запущенный сервис только на время кратковременного прерывания.
    // Если фокус так и не вернулся, снимаем запрос и остаёмся на обычной паузе.
    private static final long FOCUS_TIMEOUT_MS = 10 * 60 * 1000L;
    private static final Runnable focusTimeout = () -> {
        if (interruption != Interruption.NONE) command(PAUSE);
    };

    private static void endInterruption() {
        main.removeCallbacks(focusTimeout);
        interruption = Interruption.NONE;
    }
    private static BroadcastReceiver noisy;

    /** Вызов с нативного рабочего потока. Всё состояние сессии изменяет главный поток. */
    public static synchronized void update(Context ctx, String title, String artist, long generation, long duration,
            long position, boolean isPlaying, boolean buffering, boolean liked, boolean hasTrack) {
        // При перегрузке Binder главный поток получит последний снимок, без очереди старых переходов.
        pending = new State(title, artist, generation, duration, position, isPlaying, buffering, liked, hasTrack);
        if (delivery != null) return;
        Context context = ctx.getApplicationContext();
        long ticket = epoch;
        delivery = () -> {
            State next;
            synchronized (MediaService.class) {
                if (ticket != epoch) return;
                next = pending;
                pending = null;
                delivery = null;
            }
            if (next == null) return;
            app = context;
            State previous = state;
            if (previous == null || previous.generation != next.generation) artwork = null;
            state = next;
            publish(previous);
        };
        main.post(delivery);
    }

    /** Декодируем на потоке обложек. Предыдущий трек мог уже смениться. */
    public static void setArt(long generation, byte[] bytes) {
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(bytes, 0, bytes.length, options);
        int size = Math.max(options.outWidth, options.outHeight);
        if (size <= 0 || size > 4096) return;
        options.inJustDecodeBounds = false;
        options.inSampleSize = 1;
        while (size / options.inSampleSize > 512) options.inSampleSize *= 2;
        Bitmap art = BitmapFactory.decodeByteArray(bytes, 0, bytes.length, options);
        if (art == null) return;
        main.post(() -> {
            if (state == null || generation != state.generation) return;
            artwork = art;
            publish(null);
        });
    }

    public static synchronized void hide() {
        ++epoch;
        if (delivery != null) main.removeCallbacks(delivery);
        delivery = null;
        pending = null;
        main.post(() -> {
            if (running != null) {
                running.stopForeground(STOP_FOREGROUND_REMOVE);
                running.inForeground = false;
                running.stopSelf();
                running = null;
            }
            release();
        });
    }

    private static void release() {
        endInterruption();
        setPlaying(false);
        if (app != null) app.getSystemService(NotificationManager.class).cancel(ID);
        if (session != null) {
            session.setCallback(null);
            publisher.close();
            publisher = null;
        }
        session = null;
        state = null;
        notification = null;
        artwork = null;
        starting = false;
    }

    private static void publish(State previous) {
        try {
            show(app, state, previous);
        } catch (IllegalStateException | SecurityException e) {
            // Android 12+ может запретить запуск foreground-сервиса из фона.
            unavailable();
        }
    }

    private static void unavailable() {
        boolean active = state != null && state.active();
        release();
        if (running != null) {
            running.stopSelf();
            running = null;
        }
        if (active) action(PAUSE);
    }

    // setPlaybackState может ждать Binder несколько секунд. В очереди нужна только
    // последняя позиция с актуальными действиями. Освобождаем сессию на том же потоке.
    private static final class SessionPublisher {
        private final MediaSession target;
        private final Handler worker;

        SessionPublisher(MediaSession target) {
            this.target = target;
            HandlerThread thread = new HandlerThread("MusicSession");
            thread.start();
            worker = new Handler(thread.getLooper());
        }

        void submit(State next) {
            worker.removeCallbacksAndMessages(null);
            worker.post(() -> {
                try {
                    writePlaybackState(target, next);
                } catch (IllegalStateException | SecurityException e) {
                    main.post(() -> {
                        // Запоздалый отказ Binder от старого трека не должен прерывать новый.
                        if (publisher == this && state != null && state.generation == next.generation) unavailable();
                    });
                }
            });
        }

        void close() {
            worker.removeCallbacksAndMessages(null);
            worker.post(target::release);
            worker.getLooper().quitSafely();
        }
    }

    private static void show(Context ctx, State current, State previous) {
        if (session == null) {
            session = new MediaSession(ctx, "YandexMusicRS");
            publisher = new SessionPublisher(session);
            session.setCallback(new MediaSession.Callback() {
                public void onPlay() { command(PLAY); }
                public void onPause() { command(PAUSE); }
                public void onStop() { command(PAUSE); }
                public void onSkipToNext() { command(NEXT); }
                public void onSkipToPrevious() { command(PREV); }
                public void onSeekTo(long pos) {
                    if (state != null && state.hasTrack) seek(pos);
                }
                public void onCustomAction(String a, Bundle extras) {
                    if ("like".equals(a)) command(LIKE);
                    if ("dislike".equals(a)) command(DISLIKE);
                }
            });
            Intent open = ctx.getPackageManager().getLaunchIntentForPackage(ctx.getPackageName());
            if (open != null) session.setSessionActivity(PendingIntent.getActivity(ctx, 0, open, PendingIntent.FLAG_IMMUTABLE));
            session.setActive(true);
        }
        // Android 13 читает название из сессии при получении уведомления.
        // Меняем метаданные до публикации карточки, в том числе при приходе обложки.
        if (!current.sameTrack(previous)) {
            MediaMetadata.Builder meta = new MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, current.title)
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, current.artist);
            if (current.hasTrack) meta.putLong(MediaMetadata.METADATA_KEY_DURATION, current.duration);
            if (artwork != null) meta.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, artwork);
            session.setMetadata(meta.build());
        }
        publisher.submit(current);
        showNotification(ctx, current, previous);
    }

    private static void writePlaybackState(MediaSession target, State current) {
        if (!current.hasTrack) {
            target.setPlaybackState(new PlaybackState.Builder()
                    .setActions(PlaybackState.ACTION_PAUSE)
                    .setState(PlaybackState.STATE_BUFFERING, PlaybackState.PLAYBACK_POSITION_UNKNOWN, 0f, current.at)
                    .build());
            return;
        }
        target.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE
                        | PlaybackState.ACTION_SKIP_TO_NEXT | PlaybackState.ACTION_SKIP_TO_PREVIOUS
                        | PlaybackState.ACTION_SEEK_TO | PlaybackState.ACTION_STOP)
                .setState(current.buffering ? PlaybackState.STATE_BUFFERING
                        : current.playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                        current.position, current.playing ? 1f : 0f, current.at)
                .addCustomAction(new PlaybackState.CustomAction.Builder("dislike", "Не нравится",
                        R.drawable.ic_dislike).build())
                .addCustomAction(new PlaybackState.CustomAction.Builder("like", current.likeLabel(),
                        current.likeIcon()).build())
                .build());
    }

    private static void showNotification(Context ctx, State current, State previous) {
        String title = current.title, artist = current.artist;
        boolean isPlaying = current.active();
        // При изменении позиции или буферизации достаточно обновить MediaSession.
        // Повторный startForeground на каждом таком переходе блокирует главный поток в Binder.
        if (current.sameTrack(previous) && previous.active() == isPlaying && previous.liked == current.liked) {
            if (isPlaying && interruption == Interruption.RESUMING) endInterruption();
            return;
        }
        NotificationManager nm = ctx.getSystemService(NotificationManager.class);
        if (nm.getNotificationChannel(CHANNEL) == null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL, "Плеер", NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
        // До Android 13 кнопки берутся из уведомления, а не из сессии.
        Notification.Builder b = new Notification.Builder(ctx, CHANNEL)
                .setSmallIcon(R.drawable.ic_star)
                .setContentTitle(title)
                .setContentText(artist)
                .setLargeIcon(artwork)
                .setContentIntent(session.getController().getSessionActivity())
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setShowWhen(false)
                .setOngoing(isPlaying);
        Notification.MediaStyle style = new Notification.MediaStyle().setMediaSession(session.getSessionToken());
        if (current.hasTrack) {
            b.addAction(button(ctx, R.drawable.ic_dislike, "Не нравится", DISLIKE))
                    .addAction(button(ctx, R.drawable.ic_prev, "Предыдущий", PREV))
                    .addAction(isPlaying ? button(ctx, R.drawable.ic_pause, "Пауза", PAUSE)
                            : button(ctx, R.drawable.ic_play, "Слушать", PLAY))
                    .addAction(button(ctx, R.drawable.ic_next, "Следующий", NEXT))
                    .addAction(button(ctx, current.likeIcon(), current.likeLabel(), LIKE));
            style.setShowActionsInCompactView(1, 2, 3);
        } else {
            b.addAction(button(ctx, R.drawable.ic_pause, "Пауза", PAUSE));
            style.setShowActionsInCompactView(0);
        }
        notification = b.setStyle(style).build();

        if (isPlaying) {
            if (running != null) {
                if (running.inForeground) nm.notify(ID, notification);
                else running.foreground();
                setPlaying(true);
            } else if (!starting) {
                starting = true;
                if (ctx.startForegroundService(new Intent(ctx, MediaService.class)) == null) unavailable();
            }
        } else {
            setPlaying(false);
            // Android 12+ может запретить повторное повышение сервиса из фона при возврате фокуса.
            if (running != null && interruption == Interruption.NONE) running.detach();
            nm.notify(ID, notification);
        }
    }

    private static Notification.Action button(Context ctx, int icon, String title, int code) {
        Intent i = new Intent(ctx, MediaService.class).setAction(String.valueOf(code));
        PendingIntent pi = PendingIntent.getForegroundService(ctx, code, i, PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Action.Builder(android.graphics.drawable.Icon.createWithResource(ctx, icon), title, pi).build();
    }

    private static void command(int code) {
        // Гарнитура и уже отправленные PendingIntent могут ссылаться на старую карточку.
        if (state == null || (!state.hasTrack && code != PAUSE)) return;
        if (code == PAUSE) {
            endInterruption();
            setPlaying(false);
            if (!state.active() && running != null) running.detach();
        } else if (code == PLAY && interruption != Interruption.NONE) {
            // Явная команда пользователя требует нового запроса фокуса.
            endInterruption();
            setPlaying(false);
        }
        action(code);
    }

    private static void onFocus(int change) {
        if (focus == null || state == null) return;
        if (change == AudioManager.AUDIOFOCUS_LOSS) {
            command(PAUSE);
        } else if (change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT
                && (playing || interruption == Interruption.RESUMING)) {
            main.removeCallbacks(focusTimeout);
            interruption = Interruption.WAITING_FOR_FOCUS;
            main.postDelayed(focusTimeout, FOCUS_TIMEOUT_MS);
            action(PAUSE);
        } else if (change == AudioManager.AUDIOFOCUS_GAIN && interruption == Interruption.WAITING_FOR_FOCUS) {
            interruption = Interruption.RESUMING;
            action(PLAY);
        }
    }

    /** На Android 15 фокус запрашивается после успешного перехода сервиса в foreground. */
    private static void setPlaying(boolean now) {
        if (app == null) return;
        AudioManager am = app.getSystemService(AudioManager.class);
        if (!now) {
            playing = false;
            if (volumeObserver != null) {
                app.getContentResolver().unregisterContentObserver(volumeObserver);
                volumeObserver = null;
            }
            // При временной потере фокуса оставляем приёмник отключения наушников.
            if (interruption == Interruption.NONE) {
                if (noisy != null) {
                    app.unregisterReceiver(noisy);
                    noisy = null;
                }
                if (focus != null && am != null) am.abandonAudioFocusRequest(focus);
                focus = null;
            }
            return;
        }
        if (interruption == Interruption.WAITING_FOR_FOCUS) {
            // Ручное возобновление из окна во время прерывания не даёт права на старый фокус.
            if (playing) return;
            endInterruption();
            setPlaying(false);
        } else if (interruption == Interruption.RESUMING) {
            endInterruption();
        }
        if (playing) return;
        if (am == null) {
            command(PAUSE);
            return;
        }
        if (focus == null) {
            AudioFocusRequest request = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                            .build())
                    .setWillPauseWhenDucked(false)
                    .setOnAudioFocusChangeListener(MediaService::onFocus, main)
                    .build();
            if (am.requestAudioFocus(request) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                command(PAUSE);
                return;
            }
            focus = request;
        }
        playing = true;
        readVolume(app);
        if (volumeObserver == null) {
            ContentObserver observer = new ContentObserver(main) {
                @Override public void onChange(boolean selfChange) {
                    if (playing) readVolume(app);
                }
            };
            app.getContentResolver().registerContentObserver(Settings.System.CONTENT_URI, true, observer);
            volumeObserver = observer;
        }
        if (noisy == null) {
            BroadcastReceiver receiver = new BroadcastReceiver() {
                @Override public void onReceive(Context c, Intent i) {
                    if (AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(i.getAction())) command(PAUSE);
                }
            };
            IntentFilter filter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
            if (Build.VERSION.SDK_INT >= 33) app.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
            else app.registerReceiver(receiver, filter);
            noisy = receiver;
        }
    }

    private boolean inForeground;

    private void detach() {
        if (inForeground) stopForeground(STOP_FOREGROUND_DETACH);
        inForeground = false;
    }

    private void foreground() {
        if (notification == null) {
            return;
        }
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        } else {
            startForeground(ID, notification);
        }
        inForeground = true;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        starting = false;
        // PendingIntent может дожить до следующего процесса, в котором JNI ещё не зарегистрирован.
        if (state == null || notification == null || session == null) {
            stopSelfResult(startId);
            return START_NOT_STICKY;
        }
        running = this;
        try {
            foreground();
            if (state.active()) setPlaying(true);
            else if (interruption == Interruption.NONE) detach();
            String a = intent == null ? null : intent.getAction();
            if (a != null && a.length() == 1 && a.charAt(0) >= '0' && a.charAt(0) <= '5') {
                command(a.charAt(0) - '0');
            }
        } catch (IllegalStateException | SecurityException e) {
            unavailable();
        }
        return START_NOT_STICKY;
    }

    @Override
    public void onTaskRemoved(Intent root) {
        // На паузе освобождаем ресурсы. Играющий плеер переживает закрытие окна.
        if (state == null || !state.active()) {
            release();
            stopSelf();
        }
        super.onTaskRemoved(root);
    }

    @Override
    public void onDestroy() {
        if (running == this) {
            running = null;
            boolean active = state != null && state.active();
            release();
            if (active) action(PAUSE);
        }
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
