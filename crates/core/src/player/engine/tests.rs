use super::*;
use super::loading::load_track;
use crate::player::queue::ListPlay;
use crate::player::wave_session::Resume;
use crate::player::{After, Player};
use std::collections::VecDeque;
use std::io::Cursor;

#[test]
fn queue_snapshot_is_reused_until_metadata_changes() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    engine.q.queue.push_back(track);
    engine.sync();
    let initial = engine.sh().upcoming.clone();
    engine.paused = true;
    engine.sync();
    assert!(Arc::ptr_eq(&initial, &engine.sh().upcoming));
    engine.q.queue[0].title = "updated".into();
    engine.sync();
    assert_eq!(engine.sh().upcoming[0].title, "updated");
    assert_eq!(initial[0].title, "track");
}

#[test]
fn offline_queue_rejects_stream_and_other_folder_for_the_same_track() {
    let stream = crate::api::parse_track(&serde_json::json!({"id": 77, "title": "test"})).unwrap();
    let mut file = stream.clone();
    file.kind = "rs-local".into();
    file.cover = Some("rs-art:1:77".into());
    let mut moved = file.clone();
    moved.cover = Some("rs-art:2:77".into());
    let key = PrefetchKey::for_track(&file);
    assert!(key.accepts(&file));
    assert!(!key.accepts(&stream));
    assert!(!key.accepts(&moved));
    assert!(!PrefetchKey::for_track(&stream).accepts(&file));
    let err = load_track(None, &file, 0, crate::audio::cache::Scope::new("", false)).err().unwrap();
    assert!(err.contains("Файл недоступен"));
}

#[test]
fn damaged_copy_falls_back_to_local_mp3() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let copies = [
        (std::fs::File::open(root.join("Cargo.toml")).unwrap(), "FLAC".to_string()),
        (std::fs::File::open(root.join("tests/fixtures/silence.mp3")).unwrap(), "MP3".to_string()),
    ];
    let (_, _, format, origin) = super::loading::local_audio(copies.into_iter()).unwrap();
    assert_eq!(format, "MP3");
    assert_eq!(origin, crate::player::AudioOrigin::Download);
}

#[test]
fn failed_download_does_not_finish_or_repeat_the_track() {
    for repeat in [Repeat::Off, Repeat::One] {
        let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        engine.q.repeat = repeat;
        engine.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"}));
        engine.current_buf = Some(Buf::failed_for_test());
        engine.loaded = true;
        engine.finish_track();
        assert_eq!(engine.errors_in_row, 1);
        assert!(engine.q.history.is_empty());
        assert!(engine.sh().error.as_ref().unwrap().0.contains("загрузка прервалась"));
    }
}

#[test]
fn excellent_quality_opens_flac_and_falls_back_to_playable_mp3() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    for (codec, valid_audio, expected) in [("flac-mp4", true, "FLAC"), ("mp3", true, "MP3"), ("flac-mp4", false, "MP3")] {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let api = Api::local_server(base.clone());
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            loop {
                let (mut client, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&client);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body = if path.starts_with("/get-file-info?") {
                    let (format, file) = if path.contains("quality=lossless") { (codec, "first") } else { ("mp3", "lossy") };
                    serde_json::json!({"result": {"downloadInfo": {"codec": format, "url": format!("{base}/{file}")}}})
                        .to_string()
                        .into_bytes()
                } else if path.starts_with("/tracks/7/download-info") {
                    br#"{"result":[]}"#.to_vec()
                } else if path == "/first" && valid_audio {
                    include_bytes!("../../../tests/fixtures/flac24.m4a").to_vec()
                } else {
                    assert!(matches!(path.as_str(), "/first" | "/lossy"));
                    include_bytes!("../../../tests/fixtures/silence.mp3").to_vec()
                };
                write!(client, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                client.write_all(&body).unwrap();
                let done = path == "/lossy" || (path == "/first" && expected == "FLAC");
                requests.push(path);
                if done {
                    return requests;
                }
            }
        });
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
        let (_, mut decoder, label, origin) = load_track(Some(&api), &track, 0, Default::default()).unwrap();
        assert_eq!(label, expected);
        assert_eq!(origin, crate::player::AudioOrigin::Network);
        assert_eq!(decoder.signal_info(None).codec, expected);
        assert!(decoder.next().is_some());
        let requests = worker.join().unwrap();
        assert!(requests[0].contains("quality=lossless"));
        assert_eq!(requests.iter().any(|p| p.contains("download-info")), expected == "MP3");
    }
}

#[test]
fn offline_list_ends_without_waiting_for_a_wave_request() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    engine.q.list = Some(ListPlay { deferred: VecDeque::new(), all: vec![track], after: After::Wave(Source::Wave) });
    engine.paused = false;
    engine.play_from_queue();
    assert!(engine.q.is_wave());
    assert!(!engine.wave.fetching);
    assert!(!engine.sh().loading);
    assert!(engine.paused);
}

#[test]
fn saving_mode_defers_paused_audio_until_play_and_keeps_seek() {
    let (tx, rx) = mpsc::channel();
    let mut e = Engine::new(tx, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Волна", "durationMs": 91000}));
    e.resume_at = Some(("7".into(), 18.0));
    e.paused = true;
    e.prepare_current(false);
    assert!(!e.loaded && e.paused && !e.sh().loading);
    assert!(e.wave.listen.is_none());
    assert_eq!(e.sh().track.as_ref().unwrap().title, "Волна");
    assert_eq!(e.sh().position, 18.0);
    assert_eq!(e.sh().duration, 91.0);
    assert!(rx.try_recv().is_err());
    let generation = e.gen;
    e.seek_to(31.5);
    e.resume();
    assert!(!e.paused && e.sh().loading);
    assert_eq!(e.sh().position, 31.5);
    assert!(e.gen > generation);
    assert!(matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(Msg::Audio { gen, .. }) if gen == e.gen));
}

#[test]
fn failed_login_still_completes_local_lookup() {
    let (tx, rx) = mpsc::channel();
    let mut engine = Engine::new(tx, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    engine.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"}));
    engine.paused = false;
    engine.start_current();
    assert!(engine.sh().loading);
    let msg = rx.recv_timeout(Duration::from_secs(3)).expect("нет результата поиска локальной копии");
    engine.handle(msg);
    assert!(!engine.sh().loading);
    assert!(engine.paused);
    assert!(engine.sh().error.as_ref().unwrap().0.contains("Локальная копия"));
}

#[test]
fn superseded_prefetch_starts_a_new_worker() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let (tx, rx) = mpsc::channel();
    let mut engine = Engine::new(tx, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    engine.api = Some(Api::local_server(format!("http://{}", server.local_addr().unwrap())));
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    let key = PrefetchKey::current(&track.id);
    engine.prefetching = Some(PrefetchKey { quality: key.quality.wrapping_add(1), ..key.clone() });
    engine.q.queue.push_back(track);
    engine.sh().duration = 10.0;
    engine.paused = false;
    engine.prefetch_next();
    assert!(engine.prefetching.as_ref() == Some(&key));
    let worker = thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        let mut reader = BufReader::new(&client);
        let mut path = String::new();
        reader.read_line(&mut path).unwrap();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                break;
            }
        }
        write!(client, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
        path
    });
    let msg = rx.recv_timeout(Duration::from_secs(10)).expect("нет результата новой предзагрузки");
    assert!(matches!(msg, Msg::Prefetch { key: ref got, .. } if *got == key));
    let path = worker.join().unwrap();
    if key.quality == 0 {
        assert!(path.contains("quality=lossless"));
    } else {
        assert!(path.contains("/tracks/7/download-info"));
    }
}

#[test]
fn changing_quality_discards_ready_and_inflight_prefetch() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    let buf = Buf::from_bytes(include_bytes!("../../../tests/fixtures/silence.mp3"));
    let audio = || (buf.clone(), Decoded::open(buf.reader()).unwrap(), "MP3".into(), crate::player::AudioOrigin::Network);
    let mut key = PrefetchKey::current(&track.id);
    key.quality = key.quality.wrapping_add(1);
    engine.q.queue.push_back(track.clone());
    engine.q.current = Some(track);
    engine.prefetch = Some((key.clone(), audio()));
    engine.loaded = true;
    engine.paused = false;
    engine.crossfade = Duration::from_secs(1);
    engine.sh().duration = 10.0;
    engine.held_pos = Some(9.5);
    assert!(!engine.crossfade_due(), "кроссфейд принял трек в прежнем качестве");
    engine.start_current();
    assert!(engine.prefetch.is_none() && engine.current_buf.is_none() && engine.sh().error.is_none(), "устаревший трек передан в плеер");
    engine.prefetching = Some(key.clone());
    engine.handle(Msg::Prefetch { request: engine.prefetch_request.wrapping_sub(1), key: key.clone(), res: Ok(audio()) });
    assert!(engine.prefetching.is_some() && engine.prefetch.is_none());
    engine.handle(Msg::Prefetch { request: engine.prefetch_request, key, res: Ok(audio()) });
    assert!(engine.prefetching.is_none() && engine.prefetch.is_none() && engine.current_buf.is_none());
}

#[test]
fn login_retries_after_network_error() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.api = Some(Api::new(""));
    e.handle(Msg::Account(e.session, Err("сеть: operation timed out".into())));
    assert!(matches!(e.sh().status, Status::Failed(_)));
    assert!(e.api.is_some());
    let (at, n) = e.account_retry.expect("повтор назначен");
    assert_eq!(n, 1);
    assert!(at > Instant::now() + Duration::from_millis(1500));
    e.handle(Msg::Account(e.session, Err("сеть: connection refused".into())));
    assert_eq!(e.sh().status, Status::Connecting);
    assert_eq!(e.account_retry.map(|(_, n)| n), Some(2));
    e.handle(Msg::Account(e.session, Err("нет доступа (HTTP 401) — токен не подошёл или истёк.".into())));
    assert!(e.account_retry.is_none() && e.api.is_none());
    assert_eq!(account_retry_delay(1), Duration::from_secs(2));
    assert_eq!(account_retry_delay(5), Duration::from_secs(30));
    assert_eq!(account_retry_delay(9), Duration::from_secs(60));
}

#[test]
fn wave_skip_keeps_tracks_returned_by_back() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let t = |id: u32| {
        let mut t = crate::api::parse_track(&serde_json::json!({"id": id, "title": "t"})).unwrap();
        t.batch_id = "b".into();
        t
    };
    e.wave.session = "s".into();
    e.q.queue = VecDeque::from([t(2), t(3), t(9)]);
    e.q.returned = 2;
    e.play_from_queue();
    e.refresh_wave();
    assert_eq!(e.q.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["3"]);
}

#[test]
fn enqueued_list_keeps_its_order() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let t = |id: u32| crate::api::parse_track(&serde_json::json!({"id": id, "title": "t"})).unwrap();
    let ids = |e: &Engine| e.q.queue.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    e.q.queue.push_back(t(1));
    e.cmd(Cmd::Enqueue { tracks: vec![t(2), t(3)], next: true });
    assert_eq!(ids(&e), ["2", "3", "1"]);
    e.cmd(Cmd::Enqueue { tracks: vec![t(4), t(5)], next: false });
    assert_eq!(ids(&e), ["2", "3", "1", "4", "5"]);
}

#[test]
fn closing_while_restored_track_loads_keeps_ynison_position() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Track", "durationMs": 120000})).unwrap();
    engine.apply_resume(Resume {
        source: Source::Wave, tracks: vec![track], index: 0, position: 37.5, repeat: Repeat::Off, order: None,
    });
    assert!(!engine.loaded);
    let now = engine.ynison_now().unwrap();
    assert_eq!(now.playback.progress_ms, 37_500);
}

#[test]
fn seek_keeps_latest_position_until_audio_acknowledges_it() {
    let (tx, rx) = mpsc::channel();
    let mut e = Engine::new(tx.clone(), Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let player = Player { tx, shared: e.shared.clone(), likes: e.likes.clone(), dislikes: e.dislikes.clone(), eq: e.eq.clone() };
    e.loaded = true;
    e.held_pos = Some(10.0);
    e.sh().track = crate::api::parse_track(&serde_json::json!({"id": 1, "title": "seek"}));
    e.sh().duration = 100.0;

    for seconds in [80.0, 20.0] {
        assert_eq!(player.seek(seconds), Some(seconds));
        e.sync();
        assert_eq!(player.state().position, seconds);
    }
    e.handle(rx.recv().unwrap());
    e.sync();
    assert_eq!(e.held_pos, Some(10.0));
    assert_eq!(player.state().position, 20.0);
    e.handle(rx.recv().unwrap());
    e.sync();
    assert_eq!(e.held_pos, Some(20.0));
    e.held_pos = Some(21.0);
    e.sync();
    assert_eq!(player.state().position, 21.0);

    player.seek(90.0);
    e.gen += 1;
    e.held_pos = Some(0.0);
    e.handle(rx.recv().unwrap());
    e.sync();
    assert_eq!(player.state().position, 0.0);
}

#[test]
fn dislike_survives_an_earlier_like_reply() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let (bg, _jobs) = mpsc::channel();
    e.bg = bg;
    e.api = Some(Api::new(""));
    e.uid = "account".into();
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Track"})).unwrap();
    e.q.current = Some(track.clone());
    e.toggle_like(track, None);
    e.cmd(Cmd::Dislike(None));
    e.handle(Msg::ReactionFinished { uid: "account".into(), id: "7".into(), seq: 1, kind: Reaction::Like, remove: false, result: Ok(()) });
    assert!(!e.likes.lock().unwrap().contains("7"));
    assert!(e.dislikes.lock().unwrap().contains("7"));
    e.handle(Msg::Likes(e.session, Ok(vec!["7".into()])));
    assert!(!e.likes.lock().unwrap().contains("7"));
    e.handle(Msg::ReactionFinished {
        uid: "account".into(),
        id: "7".into(),
        seq: 2,
        kind: Reaction::Dislike,
        remove: false,
        result: Err("offline".into()),
    });
    assert!(e.likes.lock().unwrap().contains("7"));
    assert!(!e.dislikes.lock().unwrap().contains("7"));
}

#[test]
fn queued_likes_keep_the_last_saved_state_on_error() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let (bg, _jobs) = mpsc::channel();
    e.bg = bg;
    e.api = Some(Api::new(""));
    e.uid = "account".into();
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Track"})).unwrap();
    let reply = |seq, remove, result| Msg::ReactionFinished { uid: "account".into(), id: "7".into(), seq, kind: Reaction::Like, remove, result };
    e.toggle_like(track.clone(), None);
    e.toggle_like(track.clone(), None);
    e.handle(reply(1, false, Ok(())));
    assert!(!e.likes.lock().unwrap().contains("7"));
    e.handle(reply(2, true, Err("offline".into())));
    assert!(e.likes.lock().unwrap().contains("7"));
    e.toggle_like(track, None);
    e.handle(reply(3, true, Ok(())));
    e.handle(Msg::Likes(e.session, Ok(vec!["7".into(), "9".into()])));
    let likes = e.likes.lock().unwrap();
    assert!(!likes.contains("7"));
    assert!(likes.contains("9"));
}

#[test]
fn explicit_filter_survives_repeat_and_previous() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let blocked = crate::api::parse_track(&serde_json::json!({"id":1,"title":"E","explicit":true})).unwrap();
    let allowed = crate::api::parse_track(&serde_json::json!({"id":2,"title":"A"})).unwrap();
    let previous = crate::api::ALLOW_EXPLICIT.swap(false, std::sync::atomic::Ordering::Relaxed);
    engine.q.list = Some(ListPlay { deferred: VecDeque::new(), all: vec![blocked.clone(), allowed.clone()], after: After::Loop });
    engine.q.repeat = Repeat::All;
    engine.play_from_queue();
    let repeated = engine.q.current.take().map(|t| t.id);
    engine.q.history = vec![allowed, blocked];
    engine.prev();
    let previous_track = engine.q.current.take().unwrap().id;
    let explicit = engine.q.list.as_ref().unwrap().all[0].clone();
    engine.q.list.as_mut().unwrap().all = vec![explicit.clone()];
    engine.q.list.as_mut().unwrap().after = After::Wave(Source::Wave);
    engine.q.repeat = Repeat::Off;
    engine.q.queue = VecDeque::from([explicit]);
    engine.play_from_queue();
    engine.set_allow_explicit(true);
    engine.cmd(Cmd::PlayPause);
    let resumed = engine.q.current.take().map(|t| t.id);
    crate::api::ALLOW_EXPLICIT.store(false, std::sync::atomic::Ordering::Relaxed);
    let kept = engine.q.list.as_ref().unwrap().all[0].clone();
    let mut other = kept.clone();
    other.id = "3".into();
    engine.q.current = Some(kept.clone());
    engine.cmd(Cmd::PlayList { source: Source::Wave, tracks: vec![other, kept], start: 1, after: After::Loop });
    let still = engine.q.current.as_ref().map(|t| t.id.clone());
    let told = engine.sh().error.is_some();
    crate::api::ALLOW_EXPLICIT.store(previous, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(still.as_deref(), Some("1"));
    assert!(told);
    assert_eq!(resumed.as_deref(), Some("1"));
    assert_eq!(repeated.as_deref(), Some("2"));
    assert_eq!(previous_track, "2");
}

#[test]
fn pause_releases_the_playback_stream() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let Some(before) = crate::audio::output::our_playback_streams() else { return };
    if !engine.ensure_audio() {
        return;
    }
    engine.loaded = true;
    engine.paused = false;
    std::thread::sleep(std::time::Duration::from_millis(400));
    let during = crate::audio::output::our_playback_streams().expect("pw-dump");
    engine.cmd(Cmd::PlayPause);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let after = crate::audio::output::our_playback_streams().expect("pw-dump");
    assert!(during > before, "выход не открылся: было {before}, стало {during}");
    assert!(engine.audio.is_none(), "пауза оставила звуковую карту открытой");
    assert!(engine.held_pos.is_some(), "пауза не запомнила позицию");
    assert_eq!(after, before, "после паузы поток PipeWire остался: {after}");
}

#[test]
fn back_to_wave_stops_likes_and_starts_the_new_track_without_resume() {
    use crate::api::ynison::{Change, Event, Playing, Session, Update};
    use crate::player::ListKind;
    for paused in [false, true] {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let track = |id| crate::api::parse_track(&serde_json::json!({"id": id, "title": "test", "durationMs": 90000})).unwrap();
        let source = Source::List { kind: ListKind::Likes, id: "3".into(), title: "Любимое".into() };
        e.cmd(Cmd::PlayList { source, tracks: vec![track(1), track(2)], start: 0, after: After::Loop });
        e.q.history.push(track(3));
        e.q.repeat = Repeat::All;
        let buf = Buf::from_bytes(include_bytes!("../../../tests/fixtures/silence.mp3"));
        let audio = || (buf.clone(), Decoded::open(buf.reader()).unwrap(), "MP3".into(), crate::player::AudioOrigin::Network);
        e.current_buf = Some(buf.clone());
        e.loaded = true;
        e.paused = paused;
        if paused {
            e.held_pos = Some(42.0);
        } else {
            let (out, _mixer) = Output::for_test();
            e.fading = Some(out.sink());
            e.audio = Some((out, Sink::new().0));
        }
        e.sh().sleep_timer = Some(SleepTimer::AfterTrack("1".into()));
        e.sh().format = "MP3".into();
        let (session, updates, events) = Session::channel();
        let old = Playing { track_ids: vec!["1".into()], paused: true, ..Playing::default() };
        events.send(Event::Player(old, Change::Status)).unwrap();
        e.ynison.session = Some(session);
        let (bg, jobs) = mpsc::channel();
        e.bg = bg;
        e.api = Some(Api::new(""));
        let (gen, batch, request) = (e.gen, e.wave.batch_gen, e.ynison.remote_request);
        let key = PrefetchKey::current("2");
        e.prefetching = Some(key.clone());
        e.sync();
        e.cmd(Cmd::BackToWave);
        e.sync();
        e.tick();
        assert!(jobs.try_recv().is_ok() && e.wave.fetching);
        assert!(matches!(updates.try_recv(), Ok((1, Update::Status(s))) if s.paused));
        assert!(!e.loaded && !e.paused && e.held_pos.is_none() && e.current_buf.is_none());
        assert!(e.audio.is_none() && e.fading.is_none());
        assert!(e.q.current.is_none() && e.q.list.is_none() && e.q.history.is_empty());
        {
            let s = e.sh();
            assert!(s.track.is_none() && s.upcoming.is_empty() && s.sleep_timer.is_none());
            assert!(s.loading && !s.playing && !s.paused && s.format.is_empty() && s.signal.is_none());
            assert_eq!((s.source.clone(), s.repeat, s.position, s.duration), (Source::Wave, Repeat::Off, 0.0, 0.0));
            assert_ne!(s.track_generation, gen);
        }
        // Запоздалые ответы старой очереди не возвращают песню или паузу.
        e.handle(Msg::Audio { gen, res: Err("старая ошибка".into()) });
        e.handle(Msg::Batch { gen: batch, replace: true, res: Err("старый пакет".into()) });
        e.handle(Msg::Prefetch { request: e.prefetch_request, key, res: Ok(audio()) });
        e.handle(Msg::Remote { request, paused: true, res: Ok(None) });
        e.handle(Msg::TransferOut { session: e.session, request });
        assert!(e.sh().error.is_none() && e.prefetch.is_none() && e.wave.fetching && !e.paused);

        // Пакет и аудио подаём локально, без запросов к сервису и звуковой карты.
        e.api = None;
        let wave = crate::api::Batch {
            tracks: vec![track(4), track(5)], liked: vec![], seeds: vec![], batch_id: "new".into(), session: "new".into(),
        };
        e.handle(Msg::Batch { gen: e.wave.batch_gen, replace: true, res: Ok(wave) });
        let (out, _mixer) = Output::for_test();
        let sink = out.sink();
        e.audio = Some((out, sink));
        e.handle(Msg::Audio { gen: e.gen, res: Ok(audio()) });
        e.sync();
        assert!(e.sh().playing && !e.paused);
        assert_eq!(e.sh().track.as_ref().unwrap().id, "4");
        assert_eq!(e.sh().upcoming[0].id, "5");
        assert!(matches!(updates.try_recv(), Ok((_, Update::Queue(q))) if q.tracks[0].id == "4" && !q.playback.paused));
    }
}

#[test]
fn back_to_wave_cancels_stale_retries_and_respects_pause_during_loading() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let (bg, _jobs) = mpsc::channel();
    e.bg = bg;
    e.api = Some(Api::new(""));
    e.sh().status = Status::Ready;
    e.sh().sleep_timer = Some(SleepTimer::At(Instant::now() + Duration::from_secs(60)));
    e.retry_audio = Some(Instant::now());
    e.resume_at = Some(("7".into(), 13.0));
    e.wave.retry_at = Some(Instant::now());
    let (gen, request) = (e.gen, e.ynison.remote_request);
    e.cmd(Cmd::BackToWave);
    assert!(e.retry_audio.is_none() && e.wave.retry_at.is_none() && e.resume_at.is_none());
    assert!(matches!(e.sh().sleep_timer, Some(SleepTimer::At(_))));
    e.cmd(Cmd::Pause);
    let previous = || Resume {
        tracks: vec![crate::api::parse_track(&serde_json::json!({"id": 7, "title": "old"})).unwrap()],
        source: Source::Wave, index: 0, position: 13.0, repeat: Repeat::Off, order: None,
    };
    e.handle(Msg::Resume(gen, Ok(Some(previous()))));
    e.handle(Msg::Claimed { session: e.session, request, res: Ok(Some(previous())), done: Box::new(|r| assert!(r.is_err())) });
    assert!(e.q.current.is_none() && e.paused);
    e.handle(Msg::Batch { gen: e.wave.batch_gen, replace: true, res: Err("нет сети".into()) });
    assert!(e.paused && !e.sh().loading && e.wave.retry_at.is_none());
    e.cmd(Cmd::Resume);
    assert!(e.wave.fetching && e.sh().loading);
    e.handle(Msg::Batch { gen: e.wave.batch_gen, replace: false, res: Err("нет сети".into()) });
    assert!(e.wave.retry_at.is_some());
    e.cmd(Cmd::Pause);
    assert!(!e.sh().loading && e.wave.retry_at.is_none());
}

#[test]
fn wave_drops_list_repeat_and_keeps_track_repeat() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    engine.q.repeat = Repeat::All;
    engine.cmd(Cmd::Wave(Source::Wave));
    let after_list = engine.q.repeat;
    engine.cmd(Cmd::Repeat(Repeat::One));
    engine.cmd(Cmd::Wave(Source::Seed { station: "activity:road-trip".into(), header: String::new(), title: String::new() }));
    assert_eq!(after_list, Repeat::Off);
    assert_eq!(engine.q.repeat, Repeat::One);
}

/// Сетевой тест: ссылка на поток → скачивание → декодирование (без токена — 30-сек превью).
#[test]
#[ignore]
fn stream_and_decode() {
    let api = Api::new("");
    let link = api.stream_url("57703", 0).expect("stream url");
    let bytes = api.fetch_bytes(&link.url).expect("download");
    assert!(bytes.len() > 50_000);
    let dec = Decoded::open(Cursor::new(bytes)).expect("decode");
    let samples = dec.take(44100).count();
    assert!(samples > 1000);
}

#[test]
fn logout_discards_late_account_and_playback_events() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let old = e.session;
    e.progress.insert("123".to_owned(), 40.0);
    e.sh().uid = "old".into();
    e.sh().has_plus = true;
    e.cmd(Cmd::SetSleepTimer(Some(SleepTimer::At(Instant::now()))));
    e.cmd(Cmd::Logout);
    assert!(e.progress.is_empty() && e.sh().sleep_timer.is_none());
    assert!(e.sh().uid.is_empty());
    assert!(!e.sh().has_plus);
    e.api = Some(Api::new(""));
    e.sh().status = Status::Connecting;
    e.paused = false;
    e.handle(Msg::Account(old, Err("нет доступа (HTTP 401)".into())));
    e.handle(Msg::TransferOut { session: old, request: e.ynison.remote_request });
    e.uid = "old".into();
    e.handle(Msg::Likes(old, Ok(vec!["1".into()])));
    e.handle(Msg::Dislikes(old, Ok(vec!["2".into()])));
    assert!(e.likes.lock().unwrap().is_empty());
    assert!(e.dislikes.lock().unwrap().is_empty());
    assert!(e.api.is_some() && !e.paused);
    assert_eq!(e.sh().status, Status::Connecting);
}

#[test]
fn sleep_and_system_pause_are_independent_of_ui_and_idempotent() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.paused = true;
    assert!(e.next_tick() > Duration::from_secs(60));
    e.cmd(Cmd::SetSleepTimer(Some(SleepTimer::At(Instant::now()))));
    assert_eq!(e.next_tick(), Duration::ZERO);
    e.paused = false;
    e.sh().loading = true;
    e.check_sleep();
    assert!(e.paused && e.sh().sleep_timer.is_none());
    e.cmd(Cmd::Pause);
    assert!(e.paused);
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "a"}));
    e.paused = false;
    e.cmd(Cmd::SetSleepTimer(Some(SleepTimer::AfterTrack("7".into()))));
    e.check_sleep();
    assert!(!e.paused);
    e.q.current = None;
    e.check_sleep();
    assert!(e.paused && e.sh().sleep_timer.is_none());
}

#[test]
fn sleep_after_track_wins_over_repeat_one() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.paused = false;
    e.loaded = true;
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "a"}));
    e.q.repeat = Repeat::One;
    e.held_pos = Some(30.0);
    e.cmd(Cmd::SetSleepTimer(Some(SleepTimer::AfterTrack("7".into()))));
    e.finish_track();
    assert!(e.paused);
    assert_eq!(e.pos(), 0.0);
    assert!(e.sh().sleep_timer.is_none());
    assert_eq!(e.q.current.as_ref().unwrap().id, "7");
}

#[test]
fn failed_prefetch_does_not_restart_on_every_tick() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.api = Some(Api::local_server("http://127.0.0.1:1".into()));
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    let key = PrefetchKey::current(&track.id);
    e.q.queue.push_back(track);
    e.sh().duration = 5.0;
    e.prefetch_next();
    assert!(e.prefetching.is_none());
    e.paused = false;
    e.prefetching = Some(key.clone());
    e.handle(Msg::Prefetch { request: e.prefetch_request, key, res: Err("нет сети".into()) });
    for _ in 0..100 {
        e.prefetch_next();
    }
    assert!(e.prefetching.is_none());
    assert_eq!(e.prefetch_request, 0);
}

#[test]
fn retry_timers_stop_when_inactive() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let failure = || Msg::Batch { res: Err("пустая волна".into()), replace: false, gen: 0 };
    e.handle(failure());
    assert!(e.wave.retry_at.is_none());
    e.paused = false;
    for secs in [5, 10, 20, 40] {
        e.handle(failure());
        assert!(e.wave.retry_at.unwrap() > Instant::now() + Duration::from_secs(secs - 1));
    }
    e.handle(failure());
    assert!(e.paused && e.wave.retry_at.is_none());
    e.api = Some(Api::local_server("http://127.0.0.1".into()));
    e.account_retry = Some((Instant::now(), 1));
    e.cmd(Cmd::Visible(false));
    assert!(e.next_tick() > Duration::from_secs(60));
    e.tick();
    assert_eq!(e.account_retry.unwrap().1, 1);
    e.cmd(Cmd::Visible(true));
    assert_eq!(e.next_tick(), Duration::ZERO);
    e.paused = false;
    e.handle(failure());
    e.cmd(Cmd::Pause);
    assert!(e.wave.retry_at.is_none());
}

#[test]
fn seek_while_loading_survives_network_failure_and_pause_cancels_retry() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.api = Some(Api::local_server("http://127.0.0.1".into()));
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"}));
    e.sh().track = e.q.current.clone();
    e.paused = false;
    e.sh().loading = true;
    e.cmd(Cmd::Seek(42.5));
    e.on_load_error("сеть: нет подключения".into());
    e.sync();
    assert_eq!(e.sh().position, 42.5);
    assert!(e.retry_audio.is_some() && !e.paused);
    e.cmd(Cmd::Pause);
    assert!(e.retry_audio.is_none() && e.paused);
    assert!(!e.sh().loading);
    e.sync();
    assert_eq!(e.sh().position, 42.5);
}

#[test]
fn repeated_load_failure_can_be_retried_manually() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "a"}));
    e.errors_in_row = 4;
    e.paused = false;
    e.sh().loading = true;
    e.on_load_error("сеть".into());
    assert!(e.paused && !e.sh().loading);
    e.cmd(Cmd::Resume);
    assert!(e.sh().loading);
    assert!(!e.paused);
    assert_eq!(e.errors_in_row, 0);
}

#[test]
fn stalled_start_gets_time_and_repeated_failure_stops_reopening() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let (out, _mixer) = Output::for_test();
    let sink = out.sink();
    sink.append(rodio::source::Zero::new(rodio::ChannelCount::new(2).unwrap(), rodio::SampleRate::new(44_100).unwrap()));
    e.audio = Some((out, sink));
    e.loaded = true;
    e.paused = false;
    e.current_buf = Some(Buf::from_bytes(b"test"));
    e.stall = (0.0, Instant::now() - Duration::from_secs(4));
    e.broke_at = Some(Instant::now());
    e.check_stall();
    assert!(e.audio.is_some() && !e.paused);
    e.stall.1 = Instant::now() - Duration::from_secs(15);
    e.check_stall();
    assert!(e.audio.is_none() && e.paused && e.held_pos == Some(0.0));
    assert!(e.sh().error.is_some());
}

#[test]
fn stream_cache_rechecks_access_and_replaces_corrupt_audio() {
    use crate::audio::cache::Scope;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let dir = std::env::temp_dir().join(format!("music-playback-{}", std::process::id()));
    let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
    // Отдельный сервер для каждого запуска. На попадании в кэш доступен только запрос прав.
    let play = |uid: &str, preview: bool, expect_file: bool| {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let api = Api::local_server(base.clone());
        let worker = thread::spawn(move || {
            for i in 0..=usize::from(expect_file) {
                let (mut client, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&client);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
                }
                let body = if i == 0 {
                    assert!(path.starts_with("/get-file-info?"));
                    serde_json::json!({"result":{"downloadInfo":{
                        "codec":"flac-mp4","url":format!("{base}/track"),"preview":preview
                    }}}).to_string().into_bytes()
                } else {
                    assert_eq!(path, "/track");
                    include_bytes!("../../../tests/fixtures/flac24.m4a").to_vec()
                };
                write!(client, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                client.write_all(&body).unwrap();
            }
        });
        let (buf, mut decoder, label, origin) = load_track(Some(&api), &track, 0, Scope::for_test(dir.clone(), uid)).unwrap();
        use crate::player::AudioOrigin;
        assert_eq!(origin, if expect_file { AudioOrigin::Network } else { AudioOrigin::Cache });
        assert_eq!(label, if expect_file { "FLAC" } else { "Кэш · FLAC" });
        assert!(decoder.next().is_some());
        worker.join().unwrap();
        let start = Instant::now();
        while !buf.done() || (expect_file && !preview && fs::read_dir(&dir).unwrap().flatten()
                .any(|e| e.path().extension().is_some_and(|s| s == "part"))) {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        }
    };
    fs::create_dir_all(&dir).unwrap();
    play("a", false, true);
    play("a", false, false);
    assert!(load_track(None, &track, 0, Scope::for_test(dir.clone(), "a")).is_err());
    play("a", true, true);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    let path = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    fs::write(&path, vec![0; fs::metadata(&path).unwrap().len() as usize]).unwrap();
    play("a", false, true);
    play("a", false, false);
    play("b", false, true);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn background_cadence_keeps_short_deadlines_and_transition_precision() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.paused = false;
    e.loaded = true;
    e.current_buf = Some(Buf::from_bytes(b"test"));
    e.sh().duration = 120.0;
    e.sh().position = 60.0;
    assert_eq!(e.next_tick(), Duration::from_millis(200));
    e.cmd(Cmd::Visible(false));
    assert_eq!(e.next_tick(), Duration::from_millis(800));
    e.ynison.volume_due = Some(Instant::now() + Duration::from_millis(110));
    assert!(e.next_tick() <= Duration::from_millis(110));
    e.ynison.volume_due = None;
    e.sh().sleep_timer = Some(SleepTimer::At(Instant::now()));
    assert_eq!(e.next_tick(), Duration::ZERO);
    e.sh().sleep_timer = None;
    e.sh().position = 118.0;
    assert_eq!(e.next_tick(), Duration::from_millis(200));
    e.sh().position = 50.0;
    e.sh().buffering = true;
    assert_eq!(e.next_tick(), Duration::from_millis(200));
    e.sh().buffering = false;
    e.current_buf = Some(Buf::failed_for_test());
    assert_eq!(e.next_tick(), Duration::from_millis(200));
}

#[test]
fn seek_survives_output_loss_pause_and_end_of_track_timer() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "a"}));
    let mp3 = include_bytes!("../../../tests/fixtures/silence.mp3");
    // Звуковые кадры без ID3 и старой длительности в Info.
    let buf = Buf::from_bytes(&mp3[mp3.len() - 8 * 192..].repeat(16));
    e.current_buf = Some(buf);
    e.loaded = true;
    e.paused = false;
    let (out, _blocked) = Output::for_test();
    let sink = out.sink();
    e.audio = Some((out, sink));
    assert!(e.restore_at(0.0));
    // Поток устройства уже не читает звук. Перемотка не ждёт колбэка.
    assert!(e.seek_to(1.5));
    assert_eq!(e.pos(), 1.5);
    e.broke_at = Some(Instant::now());
    e.audio.as_ref().unwrap().0.fail_for_test(rodio::cpal::ErrorKind::DeviceNotAvailable);
    e.check_broken();
    assert!(e.paused && e.audio.is_none() && e.clock.is_none());
    assert_eq!(e.held_pos, Some(1.5));

    for finish in [false, true] {
        let at = e.held_pos.unwrap();
        let (out, mut samples) = Output::for_test();
        let sink = out.sink();
        e.audio = Some((out, sink));
        assert!(e.restore_at(at));
        assert_eq!(e.pos(), at);
        assert!(e.sink().unwrap().is_paused());
        e.play();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !e.sink().unwrap().empty() && (finish || e.pos() < at + 0.1) {
            for _ in 0..512 { samples.next(); }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(e.pos() >= at + 0.1);
        if finish {
            e.q.repeat = Repeat::One;
            e.sh().sleep_timer = Some(SleepTimer::AfterTrack("7".into()));
            e.tick();
            assert_eq!(e.held_pos, Some(0.0));
            assert!(e.sh().sleep_timer.is_none());
        } else {
            let pos = e.pos();
            e.pause();
            assert_eq!(e.held_pos, Some(pos));
        }
        assert!(e.paused && e.audio.is_none() && e.clock.is_none());
    }
}

#[test]
fn output_fault_wakes_once_and_cannot_reopen_a_replacement() {
    use rodio::cpal::ErrorKind;
    let (tx, rx) = mpsc::channel();
    let mut e = Engine::new(tx.clone(), Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let (old, _mixer) = Output::for_test();
    old.on_broken(move || tx.send(Msg::OutputFault).unwrap());
    old.fail_for_test(ErrorKind::Xrun);
    assert!(rx.try_recv().is_err() && old.failure().is_none());
    old.fail_for_test(ErrorKind::DeviceNotAvailable);
    old.fail_for_test(ErrorKind::DeviceNotAvailable);
    let msg = rx.try_recv().unwrap();
    assert!(rx.try_recv().is_err());
    let (new, _mixer) = Output::for_test();
    let sink = new.sink();
    e.audio = Some((new, sink));
    e.handle(msg);
    assert!(e.audio.is_some() && e.broke_at.is_none());
    let (early, _mixer) = Output::for_test();
    early.fail_for_test(ErrorKind::DeviceNotAvailable);
    let tx = e.tx.clone();
    early.on_broken(move || tx.send(Msg::OutputFault).unwrap());
    assert!(matches!(rx.try_recv(), Ok(Msg::OutputFault)));
}

#[test]
fn partial_read_retains_track_releases_output_and_waits_until_retry() {
    let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    e.api = Some(Api::local_server("http://127.0.0.1".into()));
    e.q.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "a"}));
    e.paused = false;
    e.loaded = true;
    e.current_buf = Some(Buf::failed_for_test());
    e.held_pos = Some(28.5);
    e.finish_track();
    assert_eq!(e.resume_at, Some(("7".into(), 28.5)));
    assert!(e.current_buf.is_none() && !e.loaded && e.sh().loading);
    assert!(e.next_tick() > Duration::from_millis(300));
    let (out, _mixer) = Output::for_test();
    let sink = out.sink();
    e.audio = Some((out, sink));
    e.on_load_error("сеть: нет подключения".into());
    assert!(e.audio.is_none());
    e.retry_audio = Some(Instant::now());
    assert_eq!(e.next_tick(), Duration::ZERO);
    e.cmd(Cmd::Pause);
    assert!(e.paused && e.retry_audio.is_none());
}
