#!/usr/bin/env bash
set -euo pipefail

if [ $# -ne 2 ]; then
  echo "usage: npm/build.sh <archives> <output>" >&2
  exit 1
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ARCHIVES_DIR="$(cd "$1" && pwd)"
mkdir -p "$2"
OUTPUT_DIR="$(cd "$2" && pwd)"

crate_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
if ! grep -q "\"version\": \"$crate_version\"" "$ROOT_DIR/npm/package.json"; then
  echo "npm/package.json and Cargo.toml have different versions" >&2
  exit 1
fi

cp "$ROOT_DIR/npm/package.json" "$ROOT_DIR/README.md" "$ROOT_DIR/LICENSE" "$OUTPUT_DIR"
mkdir -p "$OUTPUT_DIR/bin"
cp "$ROOT_DIR/npm/bin/steprewind.js" "$OUTPUT_DIR/bin"

add_program() {
  local target="$1" program_dir="$OUTPUT_DIR/bin/$2"
  mkdir -p "$program_dir"
  case "$target" in
    *-windows-*)
      unzip -qo "$ARCHIVES_DIR/steprewind-$target.zip" steprewind.exe -d "$program_dir"
      ;;
    *)
      tar -xJf "$ARCHIVES_DIR/steprewind-$target.tar.xz" -C "$program_dir" \
        --strip-components=1 "steprewind-$target/steprewind"
      chmod 755 "$program_dir/steprewind"
      ;;
  esac
}

add_program aarch64-apple-darwin darwin-arm64
add_program x86_64-apple-darwin darwin-x64
add_program aarch64-unknown-linux-gnu linux-arm64
add_program x86_64-unknown-linux-musl linux-x64
add_program aarch64-pc-windows-msvc win32-arm64
add_program x86_64-pc-windows-msvc win32-x64
