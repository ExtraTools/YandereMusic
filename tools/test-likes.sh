#!/bin/bash
set -eu
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
python3 tools/test-likes.py "$d/mockym.rs"
CARGO_PKG_VERSION=1.2.2 rustc --edition 2021 -Awarnings "$d/mockym.rs" -o "$d/queue"
(cd "$d" && ./queue)
