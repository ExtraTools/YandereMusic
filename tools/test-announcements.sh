#!/bin/bash
# Проверяем JSON и правила показа без сети, Android SDK и учётной записи.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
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
chrono = { version = "0.4", default-features = false, features = ["clock"] }
TOML
mkdir "$d/src"
cat >"$d/src/lib.rs" <<RS
#[path = "$root/android/src/updates/announcement/data.rs"]
mod data;

#[test]
fn published_json_is_accepted() {
    let source = include_bytes!("$root/announcement.json");
    assert!(data::Cache::from_response(200, None, &source[..], None, 100).is_some());
}
RS
export CARGO_TARGET_DIR="$root/target/queue-tests"
cd "$d"
cargo test --quiet --offline --lib
