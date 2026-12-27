#!/bin/bash
# Проверяем JSON и правила показа без сети, Android SDK и учётной записи.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
export NEWS_JSON="$(realpath "${1:-announcement.json}")"
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
cp android/Cargo.lock "$d/"
cat >"$d/Cargo.toml" <<TOML
[package]
name = "music-announcement-test"
version = "1.0.0"
edition = "2021"
[dependencies]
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
#[path = "$root/crates/core/src/announcements/data.rs"]
mod data;

#[test]
fn published_json_is_accepted() {
    let file = std::env::var("NEWS_JSON").unwrap();
    let source = std::fs::read(&file).expect("Не удалось открыть JSON");
    assert!(data::Cache::from_response(200, None, &source[..], None, 100).is_some());
}
RS
export CARGO_TARGET_DIR="$root/target/queue-tests"
cd "$d"
cargo test --quiet --offline --lib
