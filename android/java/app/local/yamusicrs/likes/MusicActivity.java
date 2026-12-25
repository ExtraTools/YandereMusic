package app.local.yamusicrs.likes;

import android.app.NativeActivity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

public final class MusicActivity extends NativeActivity {
    static { System.loadLibrary("yamusic"); }
    private static native void route(String target);
    private static native void rescan();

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
