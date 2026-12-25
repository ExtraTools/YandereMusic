package io.github.spolzermod.yamusicrs;

public class TestMusicLinks {
    public static void main(String[] args) {
        String host = "music.yandex.ru";
        assert "shared-track:22".equals(MusicLinks.parse(host, "/album/11/track/22"));
        assert "shared-track:22".equals(MusicLinks.parse(host, "/track/22/"));
        assert "album:11".equals(MusicLinks.parse(host, "/album/11"));
        assert "artist:23".equals(MusicLinks.parse(host, "/artist/23"));
        assert "playlist:john.doe:1".equals(MusicLinks.parse(host, "/users/john.doe/playlists/1"));
        assert MusicLinks.parse(host + ".invalid", "/track/22") == null;
        assert MusicLinks.parse(host, "/track/22/extra") == null;
        assert MusicLinks.parse(host, "/users/../playlists/1") == null;
        assert MusicLinks.parse(host, "/album/11/track/%2F") == null;
    }
}
