package app.local.yamusicrs.likes;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Только метаданные уведомления. Проверкой и установкой APK занимается UpdateProvider. */
final class ReleaseInfo {
    final String version;
    final int build;

    ReleaseInfo(String version, int build) {
        this.version = version;
        this.build = build;
    }

    private static boolean numeric(String text) {
        return text != null && text.matches("0|[1-9][0-9]{0,9}") && Long.parseLong(text) <= 0xffffffffL;
    }

    private static boolean validVersion(String text) {
        if (text == null || text.length() > 32) return false;
        String[] parts = text.split("\\.", -1);
        if (parts.length != 2 && parts.length != 3) return false;
        for (String part : parts) if (!numeric(part)) return false;
        return true;
    }

    // Как в android_release, порядок обновления задаёт versionCode, а не строка версии.
    boolean newer(int installed, int notified) {
        return installed > 0 && build > installed && build > notified
                && build <= 2_100_000_000 && validVersion(version);
    }

    static ReleaseInfo parse(String json) throws JSONException {
        JSONObject data = new JSONObject(json);
        if (!Boolean.FALSE.equals(data.opt("draft")) || !Boolean.FALSE.equals(data.opt("prerelease"))) return null;
        String tag = data.optString("tag_name", "");
        int split = tag.indexOf("-build");
        if (!tag.startsWith("v") || split < 2) return null;
        String version = tag.substring(1, split);
        String code = tag.substring(split + 6);
        if (!validVersion(version) || !numeric(code)) return null;
        long build = Long.parseLong(code);
        if (build < 1 || build > 2_100_000_000) return null;

        String name = "Music-" + version + "-build" + code + "-arm64.apk";
        String path = tag + "/" + name;
        JSONArray assets = data.optJSONArray("assets");
        for (int i = 0; assets != null && i < assets.length(); i++) {
            JSONObject asset = assets.optJSONObject(i);
            if (asset == null || !name.equals(asset.opt("name"))) continue;
            Object link = asset.opt("browser_download_url");
            if (!(UpdateDownload.RELEASES + path).equals(link) && !(UpdateDownload.PREVIOUS + path).equals(link)) return null;
            Object size = asset.opt("size");
            if (!(size instanceof Integer || size instanceof Long)
                    || ((Number) size).longValue() < 1 || ((Number) size).longValue() > UpdatePatch.MAX_APK
                    || !"uploaded".equals(asset.opt("state"))
                    || !asset.optString("digest", "").matches("sha256:[0-9a-fA-F]{64}")) return null;

            // Совместимость с выпусками 1.7.1 и 1.8.1 с коротким тегом.
            String title = data.optString("name", "");
            String prefix = "Музыка " + version + ".";
            if (version.indexOf('.') == version.lastIndexOf('.') && title.startsWith(prefix)
                    && numeric(title.substring(prefix.length()))) version = title.substring("Музыка ".length());
            return new ReleaseInfo(version, (int) build);
        }
        return null;
    }
}
