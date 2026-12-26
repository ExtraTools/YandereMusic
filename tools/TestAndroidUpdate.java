package app.local.yamusicrs.likes;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Context;
import android.os.Bundle;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;

/** Проверка реального PackageManager без установки тестируемых обновлений. */
public final class TestAndroidUpdate extends Instrumentation {
    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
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
            reject(context, extract(context, "other-key.apk"), 2, null);
            reject(context, extract(context, "other-package.apk"), 2, null);
            reject(context, extract(context, "unsigned.apk"), 2, null);
            reject(context, new File(context.getApplicationInfo().sourceDir), 0, null);
            reject(context, valid, 3, hash);
            reject(context, valid, 2, "wrong");
            report.putString("rejected", "other key, other package, unsigned, already installed, wrong build, wrong digest");
            finish(Activity.RESULT_OK, report);
        } catch (Throwable error) {
            report.putString("failure", android.util.Log.getStackTraceString(error));
            finish(Activity.RESULT_CANCELED, report);
        }
    }
}
