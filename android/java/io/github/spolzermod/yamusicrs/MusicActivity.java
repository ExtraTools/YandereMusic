package io.github.spolzermod.yamusicrs;

import android.app.NativeActivity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

public final class MusicActivity extends NativeActivity {
    static { System.loadLibrary("yamusic"); }
    private static native void route(String target);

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
