#!/usr/bin/env bash
set -euo pipefail

APP_NAME="hello"
VERSION=1.2.0
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT_DIR="$SCRIPT_DIR/out"
TARGETS=(linux macos windows)

log() {
  echo "==> $*"
}

log "Building $APP_NAME $VERSION"
rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"
cd "$OUT_DIR"

export BUILD_MODE="${1:-release}"
if [[ "$BUILD_MODE" == "release" ]]; then
  log "Release build"
else
  log "Debug build"
fi

cat > app.txt <<CONFIG
name=$APP_NAME
version=$VERSION
mode=$BUILD_MODE
CONFIG

for target in "${TARGETS[@]}"; do
  mkdir -p "$target"
  cp app.txt "$target/$APP_NAME-$VERSION.txt"
done

log "Packaging"
tar -czf "$APP_NAME-$VERSION.tar.gz" "${TARGETS[@]}"
cp "$APP_NAME-$VERSION.tgz" latest.tar.gz

log "Done"
