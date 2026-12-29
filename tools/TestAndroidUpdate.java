package app.local.yamusicrs.likes;

import android.app.Activity;
import android.app.Instrumentation;
import android.app.Notification;
import android.app.NotificationManager;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.net.Uri;
import android.os.SystemClock;
import android.os.Bundle;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;

/** Проверка реального PackageManager без установки тестируемых обновлений. */
public final class TestAndroidUpdate extends Instrumentation {
    private boolean testNotice, testAlpha;

    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        testNotice = args != null && "true".equals(args.getString("notice"));
        testAlpha = args != null && "true".equals(args.getString("alpha"));
        start();
    }

    private static File extract(Context context, String name) throws IOException {
        File file = new File(context.getCacheDir(), name);
        try (InputStream input = context.getAssets().open(name);
             FileOutputStream output = new FileOutputStream(file)) {
            byte[] buffer = new byte[16384];
            int n;
            while ((n = input.read(buffer)) != -1) output.write(buffer, 0, n);
        }
        return file;
    }

    private static void reject(Context context, File apk, int build, String hash) throws Exception {
        try {
            UpdateProvider.verify(context, apk, build, hash);
            throw new AssertionError("Принят неподходящий APK " + apk.getName());
        } catch (IOException expected) {
            // До системного установщика такой файл не доходит.
        }
    }

    // Имитируем только ответ ОС. Уведомление и его deleteIntent настоящие.
    // Реальные пакеты и сессии установки на устройстве не создаём.
    private void checkDismissal(Context context) throws Exception {
        SharedPreferences prefs = context.getSharedPreferences("user-install", Context.MODE_PRIVATE);
        String action = "app.local.yamusicrs.likes.INSTALL_RESULT";
        String uri = "rs-install:" + java.util.UUID.randomUUID();
        int id = Integer.MAX_VALUE;
        prefs.edit().putString("tag", uri).putInt("build", 2).putInt("id", id).apply();
        Intent request = new Intent(action).setData(Uri.parse(uri))
                .putExtra(PackageInstaller.EXTRA_SESSION_ID, id)
                .putExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_PENDING_USER_ACTION)
                .putExtra(Intent.EXTRA_INTENT, new Intent(context, MusicActivity.class));
        UpdateInstaller receiver = new UpdateInstaller();
        runOnMainSync(() -> receiver.onReceive(context, request));
        if (!UpdateInstaller.active()) throw new AssertionError("Нет ожидающего подтверждения");
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        Notification found = null;
        long deadline = SystemClock.uptimeMillis() + 5000;
        while (found == null && SystemClock.uptimeMillis() < deadline) {
            for (android.service.notification.StatusBarNotification item : manager.getActiveNotifications()) {
                if (item.getId() == 5) found = item.getNotification();
            }
            if (found == null) SystemClock.sleep(50);
        }
        if (found == null || found.deleteIntent == null || found.contentIntent == null)
            throw new AssertionError("Нет обработчика смахивания или подтверждения");
        Intent stale = new Intent(action + ".DISMISS").setData(Uri.parse("rs-install:old"))
                .putExtra(PackageInstaller.EXTRA_SESSION_ID, id);
        runOnMainSync(() -> receiver.onReceive(context, stale));
        if (!UpdateInstaller.active()) throw new AssertionError("Старое уведомление отменило новую установку");
        found.deleteIntent.send();
        deadline = SystemClock.uptimeMillis() + 5000;
        while (UpdateInstaller.active() && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(50);
        if (UpdateInstaller.active() || prefs.contains("id"))
            throw new AssertionError("После смахивания повторная установка всё ещё заблокирована");
    }

    private void alpha(Context c, File stable) throws Exception {
        android.content.pm.PackageManager pm = c.getPackageManager();
        AlphaRelease wrongApp = AlphaRelease.values(stable.length(), UpdateDownload.digest(stable));
        if (AlphaInstall.verified(pm, stable, wrongApp) || AlphaInstall.signed(pm.getPackageInfo(c.getPackageName(),AlphaInstall.signatureFlags()))) {
            throw new AssertionError("Стабильный пакет принят за Alpha");
        }
        for (String url : new String[] {AlphaRelease.URL, "https://release-assets.githubusercontent.com/t"}) {
            if (!AlphaInstall.trusted(new java.net.URL(url))) throw new AssertionError("URL выпуска");
        }
        for (String url : new String[] {"https://example.org/a", "http://github.com/x", "https://github.com.example.org/x", "https://user@github.com/x", "https://github.com:444/x"}) {
            if (AlphaInstall.trusted(new java.net.URL(url))) throw new AssertionError("Ожидался отказ для " + url);
        }
        File candidate = extract(c, "alpha.apk");
        String digest = UpdateDownload.digest(candidate);
        org.json.JSONObject asset = new org.json.JSONObject().put("name", AlphaRelease.ASSET)
                .put("state", "uploaded").put("browser_download_url", AlphaRelease.URL)
                .put("size", candidate.length()).put("digest", "sha256:" + digest);
        org.json.JSONObject metadata = new org.json.JSONObject().put("tag_name", AlphaRelease.TAG).put("draft", false)
                .put("assets",new org.json.JSONArray().put(asset));
        String json = metadata.toString();
        AlphaRelease artifact = AlphaRelease.read(new java.io.ByteArrayInputStream(json.getBytes("UTF-8")));
        if (!AlphaInstall.verified(pm, candidate, artifact)) throw new AssertionError("Подпись или параметры BLD");
        for (String invalid : new String[] { json.replace(AlphaRelease.TAG, "v2.3.2-build32"),
                json.replace("github.com", "example.org"), json.replace("uploaded", "open"),
                json.replace("sha256:", "none:"), json.replace("false", "true"),
                json.replace(digest, "broken"), metadata.put("assets",new org.json.JSONArray()).toString(),
                metadata.put("assets",new org.json.JSONArray().put(asset).put(asset)).toString() }) {
            if (AlphaRelease.parse(invalid) != null) throw new AssertionError("Неподходящий выпуск Alpha");
        }
        reject(c, candidate, 0, null);
        File target = AlphaInstall.target(c);
        if (!target.getParentFile().mkdirs() || !candidate.renameTo(target)) throw new AssertionError("Публикация APK");
        Intent intent = AlphaInstall.installer(c);
        Uri uri = intent.getData();
        if (uri == null || !Intent.ACTION_VIEW.equals(intent.getAction()) ||
                !AlphaRelease.ASSET.equals(uri.getLastPathSegment()) ||
                !(c.getPackageName()+".updates").equals(uri.getAuthority()) ||
                !uri.equals(intent.getClipData().getItemAt(0).getUri()) ||
                intent.getFlags() != Intent.FLAG_GRANT_READ_URI_PERMISSION) throw new AssertionError("Права установщика");
        try (InputStream input = c.getContentResolver().openInputStream(uri)) {
            java.security.MessageDigest md = UpdateDownload.sha256();
            byte[] data = new byte[65536];
            int n;
            while ((n = input.read(data)) != -1) md.update(data, 0, n);
            if (!digest.equals(UpdateDownload.hex(md.digest()))) throw new AssertionError("Содержимое URI");
        }
        try {
            c.getContentResolver().openFileDescriptor(uri, "rw").close();
            throw new AssertionError("Разрешена запись");
        } catch (java.io.FileNotFoundException expected) { }
        try (java.io.RandomAccessFile tamper = new java.io.RandomAccessFile(target, "rw")) {
            int value = tamper.readByte();
            tamper.seek(0);
            tamper.writeByte(value ^ 1);
        }
        if (AlphaInstall.verified(pm,target,artifact)) throw new AssertionError("Повреждённая Alpha");
    }

    @Override public void onStart() {
        Bundle report = new Bundle();
        try {
            TestReleaseInfo.main(new String[0]);
            report.putString("metadata", "ok");
            Context context = getTargetContext();
            File valid = extract(context, "next.apk");
            String hash = UpdateDownload.digest(valid);
            UpdateProvider.Prepared checked = UpdateProvider.verify(context, valid, 2, hash);
            if (checked.build != 2 || !hash.equals(checked.hash)) throw new AssertionError("Версия или SHA-256");
            report.putString("valid", "ok");
            if (testAlpha) { alpha(context, valid); report.putString("alpha", "verified"); }
            reject(context, extract(context, "other-key.apk"), 2, null);
            reject(context, extract(context, "other-package.apk"), 2, null);
            reject(context, extract(context, "unsigned.apk"), 2, null);
            reject(context, new File(context.getApplicationInfo().sourceDir), 0, null);
            reject(context, valid, 3, hash);
            reject(context, valid, 2, "wrong");
            report.putString("rejected", "other key, other package, unsigned, already installed, wrong build, wrong digest");
            if (testNotice) {
                checkDismissal(context);
                report.putString("notice", "dismissed, stale ignored, retry enabled");
            }
            finish(Activity.RESULT_OK, report);
        } catch (Throwable error) {
            report.putString("failure", android.util.Log.getStackTraceString(error));
            finish(Activity.RESULT_CANCELED, report);
        }
    }
}
