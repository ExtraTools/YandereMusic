//! Продолжение скачанного списка после закрытия приложения. Не сохраняем
//! пути, названия и данные входа. Файлы заново разрешает актуальный каталог.
use super::{Engine, QueueState};
use crate::api::Track;
use crate::player::{ListKind, Repeat, Source, DEVICE_LIBRARY, DEVICE_PAGE};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const MAX_TRACKS: usize = 8192;
const MAX_SIZE: usize = 2 * 1024 * 1024;
const FILE: &str = "device-session-v1.json";

#[derive(Serialize, Deserialize)]
struct Saved {
    owner: String,
    ids: Vec<String>,
    index: usize,
    position_ms: u64,
    duration_ms: u64,
    repeat: u8,
    shuffle: bool,
    page: bool,
}

pub(crate) struct Restored {
    tracks: Vec<Track>,
    index: usize,
    position: f32,
    repeat: Repeat,
    shuffle: bool,
    page: bool,
}

impl Saved {
    fn capture(
        q: &QueueState,
        owner: String,
        position: f32,
        duration: f32,
        page: bool,
    ) -> Option<Self> {
        let current = q.current.as_ref().filter(|t| t.from_device())?;
        let mut ids: Vec<_> = q
            .history
            .iter()
            .rev()
            .take(q.list_history.min(MAX_TRACKS / 2))
            .filter(|t| t.from_device())
            .map(|t| t.id.clone())
            .collect();
        ids.reverse();
        let index = ids.len();
        ids.push(current.id.clone());
        ids.extend(
            q.queue
                .iter()
                .filter(|t| t.from_device())
                .take(MAX_TRACKS - ids.len())
                .map(|t| t.id.clone()),
        );
        let repeat = match q.repeat {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        };
        Some(Self {
            owner,
            ids,
            index,
            position_ms: (position * 1000.) as u64,
            duration_ms: (duration * 1000.) as u64,
            repeat,
            shuffle: q.shuffle,
            page,
        })
    }

    fn resolve(self, library: &[Track], explicit: bool) -> Option<Restored> {
        if self.ids.len() > MAX_TRACKS || self.index >= self.ids.len() {
            return None;
        }
        let by_id: HashMap<_, _> = library
            .iter()
            .filter(|t| t.from_device() && (explicit || !t.explicit))
            .map(|t| (t.id.as_str(), t))
            .collect();
        let mut tracks = Vec::with_capacity(self.ids.len());
        let mut index = None;
        for (i, id) in self.ids.iter().enumerate() {
            if let Some(t) = by_id.get(id.as_str()) {
                if i == self.index {
                    index = Some(tracks.len());
                }
                tracks.push((*t).clone());
            }
        }
        // Не переносим позицию исчезнувшего файла на другую песню.
        let index = index?;
        let t = &mut tracks[index];
        if t.duration_ms == 0 {
            t.duration_ms = self.duration_ms.min(24 * 3600 * 1000);
        }
        let position = if self.position_ms < t.duration_ms {
            self.position_ms as f32 / 1000.
        } else {
            0.
        };
        let repeat = match self.repeat {
            1 => Repeat::All,
            2 => Repeat::One,
            _ => Repeat::Off,
        };
        Some(Restored {
            tracks,
            index,
            position,
            repeat,
            shuffle: self.shuffle,
            page: self.page,
        })
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let data = serde_json::to_vec(self)?;
        if data.len() > MAX_SIZE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let temp = path.with_extension("tmp");
        crate::config::write_private(&temp, &data)?;
        std::fs::rename(temp, path)
    }

    fn load(path: &Path, owner: &str) -> Option<Self> {
        let mut data = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(MAX_SIZE as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() > MAX_SIZE {
            return None;
        }
        let saved: Self = serde_json::from_slice(&data).ok()?;
        (saved.owner == owner).then_some(saved)
    }
}

pub(super) fn read(owner: &str) -> Option<Restored> {
    let saved = Saved::load(&crate::config::dir().join(FILE), owner)?;
    let library = DEVICE_LIBRARY.get()?();
    saved.resolve(&library, crate::api::allow_explicit())
}

#[derive(PartialEq)]
struct Mark {
    generation: u64,
    paused: bool,
    queued: usize,
    repeat: Repeat,
    shuffle: bool,
    page: bool,
    seek: u64,
}

#[derive(Default)]
pub(super) struct Local {
    pub owner: Option<String>,
    last: Option<(Mark, Instant)>,
}

impl Engine {
    pub(super) fn restore_device(&mut self, data: Restored) {
        if !self.paused || self.q.current.is_some() {
            return;
        }
        self.clear_queue();
        self.q.reset();
        self.q.repeat = data.repeat;
        self.q.shuffle = data.shuffle;
        self.set_source(Source::List {
            kind: ListKind::Tracks,
            id: "device".into(),
            title: "Скачанные".into(),
        });
        self.q.restore_list(data.tracks, data.index, None);
        let Some(t) = self.q.queue.pop_front() else {
            return;
        };
        self.resume_at = Some((t.id.clone(), data.position));
        self.q.current = Some(t);
        // Показать метаданные и позицию. Ни аудиовыхода, ни автозапуска до Play.
        self.prepare_current(false);
        // Сразу после восстановления sync() делает первую отметку, ещё до
        // отрисовки страницы. Сохраняем флаг до следующего действия UI.
        if data.page {
            DEVICE_PAGE.store(true, Ordering::Relaxed);
        }
        let mut s = self.sh();
        s.resumed = true;
        s.restore_device_page = data.page;
    }

    pub(super) fn clear_device(&mut self) {
        self.local.last = None;
        let _ = self.bg.send(Box::new(|| {
            let _ = std::fs::remove_file(crate::config::dir().join(FILE));
        }));
    }

    pub(super) fn checkpoint(&mut self, position: f32, force: bool) {
        let Some(owner) = self.local.owner.as_ref() else {
            return;
        };
        if !self.q.current.as_ref().is_some_and(Track::from_device) {
            if self.local.last.is_some() {
                self.clear_device();
            }
            return;
        }
        if !self.loaded && self.resume_at.is_none() {
            return;
        }
        let page = DEVICE_PAGE.load(Ordering::Relaxed);
        let mark = Mark {
            generation: self.gen,
            paused: self.paused,
            queued: self.q.queue.len(),
            repeat: self.q.repeat,
            shuffle: self.q.shuffle,
            page,
            seek: self.handled_seek,
        };
        if !force
            && self.local.last.as_ref().is_some_and(|(prev, time)| {
                mark == *prev && (self.paused || time.elapsed() < Duration::from_secs(15))
            })
        {
            return;
        }
        let Some(saved) =
            Saved::capture(&self.q, owner.clone(), position, self.sh().duration, page)
        else {
            return;
        };
        self.local.last = Some((mark, Instant::now()));
        let _ = self.bg.send(Box::new(move || {
            if saved.save(&crate::config::dir().join(FILE)).is_err() {
                crate::diagnostics::warn("Скачанные", "Не удалось запомнить очередь", &[]);
            }
        }));
    }
}

impl Local {
    pub(super) fn due(&self) -> bool {
        self.last
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(15))
    }
}

impl Engine {
    pub(super) fn flush_device(&mut self, leaving: bool) {
        if self.local.owner.is_none() || !self.q.current.as_ref().is_some_and(Track::from_device) {
            return;
        }
        let position = if self.loaded {
            self.pos()
        } else {
            self.sh().position
        };
        self.checkpoint(position, true);
        if leaving {
            // Закрытие ПК. Пока плеер работает, запись всегда асинхронна.
            let (done, wait) = std::sync::mpsc::channel();
            let _ = self.bg.send(Box::new(move || {
                let _ = done.send(());
            }));
            let _ = wait.recv_timeout(Duration::from_millis(450));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};

    fn track(id: u32) -> Track {
        let mut t = crate::api::parse_track(&serde_json::json!({"id": id, "title":"Не сохранять"}))
            .unwrap();
        t.kind = "rs-local".into();
        t.duration_ms = 80_000;
        t
    }

    fn sample() -> Saved {
        let mut q = QueueState {
            current: Some(track(2)),
            history: vec![track(1)],
            list_history: 1,
            repeat: Repeat::All,
            shuffle: true,
            ..Default::default()
        };
        q.queue.extend([track(3), track(4)]);
        Saved::capture(&q, "account".into(), 14.25, 80., true).unwrap()
    }

    #[test]
    fn offline_relaunch_is_silent_and_restores_position_with_missing_neighbors() {
        let loaded = sample().resolve(&[track(4), track(2)], true).unwrap();
        let mut engine = Engine::new(
            mpsc::channel().0,
            Default::default(),
            Default::default(),
            Arc::new(|| {}),
            Default::default(),
        );
        engine.paused = true;
        engine.restore_device(loaded);
        engine.sync();
        assert!(engine.audio.is_none());
        let s = engine.sh();
        assert!(s.resumed && s.paused && s.restore_device_page && s.shuffle);
        assert!(!s.playing && !s.loading && !s.buffering);
        assert_eq!(s.repeat, Repeat::All);
        assert_eq!(s.position, 14.25);
        assert_eq!(s.track.as_ref().unwrap().id, "2");
        assert_eq!(s.upcoming[0].id, "4");
    }

    #[test]
    fn cannot_resume_a_removed_or_filtered_file_or_overwrite_a_new_selection() {
        let mut song = track(2);
        song.explicit = true;
        assert!(sample().resolve(&[track(3)], true).is_none());
        assert!(sample()
            .resolve(std::slice::from_ref(&song), false)
            .is_none());
        let mut engine = Engine::new(
            mpsc::channel().0,
            Default::default(),
            Default::default(),
            Arc::new(|| {}),
            Default::default(),
        );
        engine.paused = true;
        engine.q.current = Some(track(7));
        engine.restore_device(sample().resolve(&[song], true).unwrap());
        assert_eq!(engine.q.current.unwrap().id, "7");
    }

    #[test]
    fn bookmark_is_account_bound_and_corrupt_data_is_ignored() {
        let path =
            std::env::temp_dir().join(format!("rs-test-bookmark-{}.json", std::process::id()));
        sample().save(&path).unwrap();
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("Не сохранять"));
        assert!(Saved::load(&path, "other-account").is_none());
        let data = Saved::load(&path, "account").unwrap();
        assert_eq!(data.ids, ["1", "2", "3", "4"]);
        std::fs::write(&path, b"bad").unwrap();
        assert!(Saved::load(&path, "account").is_none());
        std::fs::remove_file(path).unwrap();
    }
}
