package io.github.spolzermod.yamusicrs;

final class MusicLinks {
    static String parse(String host, String path) {
        if (host == null || !host.matches("music[.]yandex[.](ru|by|kz|com)")
                || path == null || path.length() > 256) return null;
        if (path.matches("/(album/[0-9]+/)?track/[0-9]+/?"))
            return "shared-track:" + path.split("/track/")[1].replace("/", "");
        if (path.matches("/(album|artist)/[0-9]+/?")) {
            String[] p = path.split("/");
            return p[1] + ":" + p[2];
        }
        if (path.matches("/users/[A-Za-z0-9_-][A-Za-z0-9_.-]*/playlists/[0-9]+/?")) {
            String[] p = path.split("/");
            return "playlist:" + p[2] + ":" + p[4];
        }
        return null;
    }
}
