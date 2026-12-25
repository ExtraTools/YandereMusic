package app.local.yamusicrs.likes;

import android.app.NativeActivity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

public final class MusicActivity extends NativeActivity {
    static { System.loadLibrary("yamusic"); }
    private static native void route(String target);
    private static native void rescan();

    private static final int PICK_APK = 10;
    private static final int PICK_PATCH = 11;

    static native void updateStatus(String status, int busy);

    public void downloadUpdate(String url, String hash, long size, boolean patch) {
        UpdateProvider.download(this, url, hash, size, patch);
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

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if ((request == PICK_APK || request == PICK_PATCH) && result == RESULT_OK && data != null) {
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
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state == null) accept(getIntent());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        accept(intent);
    }

    private void accept(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) return;
        Uri uri = intent.getData();
        if (uri == null || !("https".equals(uri.getScheme()) || "http".equals(uri.getScheme()))) return;
        String target = MusicLinks.parse(uri.getEncodedAuthority(), uri.getEncodedPath());
        if (target != null) route(target);
    }
}
