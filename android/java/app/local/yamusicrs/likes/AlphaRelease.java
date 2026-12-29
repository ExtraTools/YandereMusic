package app.local.yamusicrs.likes;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Independent companion. The repository, tag, artifact, ID and signer are
 * fixed by RS. GitHub only supplies the size and SHA-256 after publication. */
final class AlphaRelease {
    static final String APP = "app.local.yandexmusicbld";
    static final String VERSION = "0.1.0";
    static final int BUILD = 2;
    static final String TAG = "v" + VERSION + "-build" + BUILD;
    static final String ASSET = "YandexMusicBLD-" + VERSION + "-arm64-v8a.apk";
    static final String URL = "https://github.com/ExtraTools/YandexMusicBLD/releases/download/" + TAG + "/" + ASSET;
    static final String ENDPOINT = "https://api.github.com/repos/ExtraTools/YandexMusicBLD/releases/tags/" + TAG;
    static final String SIGNER = "7873f9b97a7aa4c704623c650e97280bd922c58434ff845f640ce87622238752";
    static final int MAX_BYTES = 16 * 1024 * 1024;
    final long size;
    final String hash;

    private AlphaRelease(long size, String hash) {
        this.size = size;
        this.hash = hash;
    }

    static AlphaRelease values(long bytes, String hash) {
        if (bytes < 1 || bytes > MAX_BYTES || hash == null || !hash.matches("[a-f0-9]{64}")) return null;
        return new AlphaRelease(bytes, hash);
    }

    static AlphaRelease parse(String json) throws IOException {
        try {
            JSONObject release = new JSONObject(json);
            if (!TAG.equals(release.optString("tag_name")) || !Boolean.FALSE.equals(release.opt("draft"))) return null;
            JSONArray assets = release.getJSONArray("assets");
            AlphaRelease result = null;
            for (int i = 0; i < assets.length(); i++) {
                JSONObject asset = assets.getJSONObject(i);
                if (!ASSET.equals(asset.optString("name"))) continue;
                if (result != null || !"uploaded".equals(asset.optString("state"))
                        || !URL.equals(asset.optString("browser_download_url"))) return null;
                String digest = asset.optString("digest");
                if (!digest.startsWith("sha256:")) return null;
                result = values(asset.optLong("size", -1), digest.substring(7));
                if (result == null) return null;
            }
            return result;
        } catch (JSONException malformed) {
            throw new IOException("Не удалось прочитать данные Alpha", malformed);
        }
    }

    static AlphaRelease read(InputStream in) throws IOException {
        byte[] chunk = new byte[8192];
        ByteArrayOutputStream data = new ByteArrayOutputStream();
        int n;
        while ((n = in.read(chunk)) != -1) {
            if (data.size() + n > 1024 * 1024) throw new IOException("Слишком большой ответ");
            data.write(chunk, 0, n);
        }
        return parse(new String(data.toByteArray(), StandardCharsets.UTF_8));
    }
}
