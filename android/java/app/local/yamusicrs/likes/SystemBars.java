package app.local.yamusicrs.likes;

import android.app.Activity;
import android.os.Build;
import android.view.View;
import android.view.WindowInsetsController;

/** Цвет значков статус-бара и навигации поверх приложения. */
public final class SystemBars {
    private SystemBars() {}

    // До Android 15 рисуем под часами, оставляя системную панель навигации
    // за пределами окна. FLAG_TRANSLUCENT_STATUS блокирует тёмные значки.
    @SuppressWarnings("deprecation")
    static void layout(Activity activity) {
        if (Build.VERSION.SDK_INT < 35) {
            View view = activity.getWindow().getDecorView();
            view.setSystemUiVisibility(view.getSystemUiVisibility()
                    | View.SYSTEM_UI_FLAG_LAYOUT_STABLE | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN);
        }
    }

    /** Тёмные значки над светлым экраном, светлые над тёмным. */
    @SuppressWarnings("deprecation")
    public static void setLight(Activity activity, boolean status, boolean navigation) {
        activity.runOnUiThread(() -> {
            if (Build.VERSION.SDK_INT < 30) {
                View view = activity.getWindow().getDecorView();
                int flags = view.getSystemUiVisibility();
                int light = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
                view.setSystemUiVisibility(status ? flags | light : flags & ~light);
                return;
            }
            WindowInsetsController c = activity.getWindow().getInsetsController();
            if (c == null) return;
            int top = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS;
            int bottom = Build.VERSION.SDK_INT >= 35
                    ? WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS : 0;
            c.setSystemBarsAppearance((status ? top : 0) | (navigation ? bottom : 0), top | bottom);
        });
    }
}
