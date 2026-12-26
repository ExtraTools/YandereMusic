package app.local.yamusicrs.likes;

import android.app.Activity;
import android.os.Build;
import android.view.WindowInsetsController;

/** Цвет значков статус-бара и навигации поверх приложения. */
public final class SystemBars {
    private SystemBars() {}

    /** Тёмные значки над светлым экраном, светлые над тёмным. */
    public static void setLight(Activity activity, boolean status, boolean navigation) {
        // До Android 15 у панелей свой тёмный фон, светлые значки на нём видны всегда.
        if (Build.VERSION.SDK_INT < 35) {
            return;
        }
        activity.runOnUiThread(() -> {
            WindowInsetsController c = activity.getWindow().getInsetsController();
            if (c == null) {
                return;
            }
            int top = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS;
            int bottom = WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            c.setSystemBarsAppearance((status ? top : 0) | (navigation ? bottom : 0), top | bottom);
        });
    }
}
