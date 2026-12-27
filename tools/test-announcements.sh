#!/bin/bash
# Проверяем JSON и правила показа без сети, Android SDK и учётной записи.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
export NEWS_JSON="$(realpath "${1:-announcement-v2.json}")"
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
cp android/Cargo.lock "$d/"
cat >"$d/Cargo.toml" <<TOML
[package]
name = "music-announcement-test"
version = "1.0.0"
edition = "2021"
[dependencies]
base64 = "0.23"
image = { version = "0.25", default-features = false, features = ["webp"] }
serde = { version = "1", features = ["derive", "rc"] }
serde_json = "1"
roxmltree = "0.21"
chrono = { version = "0.4", default-features = false, features = ["clock"] }
TOML
mkdir "$d/src"
cat >"$d/src/lib.rs" <<RS
#![allow(dead_code)]
#[path = "$root/crates/core/src/announcements/html.rs"]
mod html;
#[path = "$root/crates/core/src/announcements/poster.rs"]
mod poster;
#[path = "$root/crates/core/src/announcements/data.rs"]
mod data;

#[test]
fn published_json_is_accepted() {
    let file = std::env::var("NEWS_JSON").unwrap();
    let source = std::fs::read(&file).expect("Не удалось открыть JSON");
    let cache = data::Cache::from_response(200, None, &source[..], None, 100)
        .expect("Неверный формат объявления");
    let packed = serde_json::to_vec(&cache).unwrap();
    let cached: data::Cache = data::read(&packed[..], data::LIMIT * 2).unwrap();
    let verify = |n: &data::Notice| {
        if let Some(poster) = &n.poster {
            assert_eq!(poster.decode().expect("Повреждённый WebP").dimensions(), (720, 792));
        }
    };
    let android = data::Audience { platform:"android", version:"2.1", build:Some(27) };
    let hidden: Vec<_> = match &cached.notice {
        data::Feed::One(n) => vec![n.id.clone()],
        data::Feed::Many { items, .. } => items.iter().map(|n| n.id.clone()).collect(),
    };
    assert_eq!(cached.posters(android, 100, &hidden).count(), 0);
    match cached.notice {
        data::Feed::One(n) => verify(&n),
        data::Feed::Many { items, .. } => items.iter().for_each(verify),
    }
}

#[test]
fn windows_action_is_local_and_respects_the_audience() {
    let source = serde_json::json!({
        "enabled": true, "id": "test", "kind": "news", "title": "RS",
        "platform": "android", "min_version": "2.0.2", "action": "windows"
    });
    let parse = |s: &serde_json::Value| {
        data::Cache::from_response(200, None, &serde_json::to_vec(s).unwrap()[..], None, 100)
    };
    let mut state = data::State { cache: Some(parse(&source).unwrap()), ..Default::default() };
    let phone = data::Audience { platform:"android", version:"2.0.2", build:Some(26) };
    let pc = data::Audience { platform:"windows", build:None, ..phone };
    assert!(state.snapshot(100, pc).items.is_empty());
    assert!(state.snapshot(100, data::Audience { version:"2.0.1", ..phone }).items.is_empty());
    assert_eq!(state.snapshot(100, phone).first_new, Some(0));
    state.present("test");
    assert_eq!(state.snapshot(100, phone).first_new, None);
    assert_eq!(state.snapshot(100, phone).items[0].action, "windows");
    let mut invalid = source;
    invalid["action"] = "https://example.org".into();
    assert!(parse(&invalid).is_none());
}
RS
export CARGO_TARGET_DIR="$root/target/queue-tests"
cd "$d"
cargo test --quiet --offline --lib
