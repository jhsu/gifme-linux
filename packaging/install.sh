#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
bin_dir="$HOME/.local/bin"
applications_dir="$HOME/.local/share/applications"

cargo build --release --manifest-path "$repo_dir/Cargo.toml"

install -Dm755 "$repo_dir/target/release/gifme-linux" \
  "$bin_dir/gifme-linux"
install -Dm644 "$repo_dir/packaging/dev.yacht.gifme-linux.desktop" \
  "$applications_dir/dev.yacht.gifme-linux.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$applications_dir"
fi

echo "Installed Gifme Linux to $bin_dir/gifme-linux"
