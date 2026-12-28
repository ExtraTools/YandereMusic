package app.local.yamusicrs.likes;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Локальные ответы GitHub, без сети, ключа подписи и установки обновления. */
public final class TestReleaseInfo {
    private static JSONObject fixture(String version, String build) throws JSONException {
        String tag = "v" + version + "-build" + build;
        String apk = "Music-" + version + "-build" + build + "-arm64.apk";
        String link = "https://github.com/ExtraTools/YandexMusicRS/releases/download/" + tag + "/" + apk;
        JSONObject asset = new JSONObject().put("name", apk).put("size", 128)
                .put("state", "uploaded").put("browser_download_url", link)
                .put("digest", "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        return new JSONObject().put("tag_name", tag).put("draft", false).put("prerelease", false)
                .put("assets", new JSONArray().put(new JSONObject().put("name", "other")).put(asset));
    }

    private static void reject(JSONObject data) throws JSONException {
        if (ReleaseInfo.parse(data.toString()) != null) throw new AssertionError("Приняты неверные метаданные");
    }

    public static void main(String[] args) throws JSONException {
        String older = fixture("2.3", "30").toString().replace("YandexMusicRS", "YandereMusic");
        if (ReleaseInfo.parse(older) == null) throw new AssertionError("Совместимость адресов");
        ReleaseInfo release = ReleaseInfo.parse(fixture("1.9.3", "17").toString());
        if (!release.version.equals("1.9.3") || release.build != 17 || !release.newer(16, 15)
                || release.newer(17, 0) || release.newer(18, 0) || release.newer(16, 17)
                || release.newer(16, 18) || release.newer(0, 0)) throw new AssertionError("Сравнение версий");
        release = ReleaseInfo.parse(fixture("1.8", "11").put("name", "Музыка 1.8.1").toString());
        if (!release.version.equals("1.8.1")) throw new AssertionError("Короткий тег");
        for (String code : new String[]{"0", "017", "-1", "2100000001", "4294967296"}) reject(fixture("1.9.3", code));
        for (String version : new String[]{"1", "1.09.3", "1.9.", "1.9.3.1", "1.9.3-beta", "4294967296.0"}) {
            reject(fixture(version, "17"));
        }
        reject(fixture("1.9", "17").put("draft", true));
        reject(fixture("1.9", "17").put("prerelease", true));
        reject(fixture("1.9", "17").put("assets", new JSONArray()));
        for (Object[] bad : new Object[][] {
                {"name", "Music-1.9-build17-x86.apk"}, {"state", "new"}, {"digest", "sha256:abcd"},
                {"size", 0}, {"size", 0.1}, {"size", "128"}, {"size", UpdatePatch.MAX_APK + 1},
                {"browser_download_url", "https://github.com/other/project/releases/download/v1.9-build17/Music-1.9-build17-arm64.apk"}
        }) {
            JSONObject data = fixture("1.9", "17");
            data.getJSONArray("assets").getJSONObject(1).put((String) bad[0], bad[1]);
            reject(data);
        }
    }
}
