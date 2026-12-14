#!/usr/bin/env bash
# One-command Ubuntu 22.04 / 24.04+ builder for YouTube Music Desktop (.deb + signed .AppImage).
# Supports local signed builds (TAURI_SIGNING_PRIVATE_KEY) and unsigned local builds gracefully.
# Usage:
#   ./scripts/build-ubuntu.sh
#   ./scripts/build-ubuntu.sh --skip-deps --skip-checks --out-dir ./release/v1.0.0
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SKIP_DEPS=false
SKIP_CHECKS=false
OUT_DIR=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-deps)
      SKIP_DEPS=true
      shift
      ;;
    --skip-checks)
      SKIP_CHECKS=true
      shift
      ;;
    --out-dir)
      if [[ $# -lt 2 ]]; then
        echo "Error: --out-dir requires a directory argument" >&2
        exit 1
      fi
      OUT_DIR="$2"
      shift 2
      ;;
    *)
      echo "Unknown flag: $1" >&2
      exit 1
      ;;
  esac
done

REQUIRED_APT_PKGS=(
  build-essential
  curl
  wget
  file
  pkg-config
  patchelf
  libxdo-dev
  libssl-dev
  libgtk-3-dev
  libwebkit2gtk-4.1-dev
  libayatana-appindicator3-dev
  librsvg2-dev
  libsecret-1-dev
  libdbus-1-dev
  gstreamer1.0-plugins-base
  gstreamer1.0-plugins-good
  gstreamer1.0-plugins-bad
  gstreamer1.0-plugins-ugly
  gstreamer1.0-libav
)

if [[ "$SKIP_DEPS" == "false" ]] && command -v apt-get >/dev/null 2>&1; then
  MISSING=()
  for pkg in "${REQUIRED_APT_PKGS[@]}"; do
    if ! dpkg -s "$pkg" >/dev/null 2>&1; then
      MISSING+=("$pkg")
    fi
  done
  if (( ${#MISSING[@]} > 0 )); then
    echo "==> Installing missing Ubuntu build/runtime packages: ${MISSING[*]}"
    sudo apt-get update
    sudo apt-get install -y "${MISSING[@]}"
  else
    echo "==> All required Ubuntu build/runtime packages are already installed."
  fi
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "Error: Rust (cargo) is not installed. Install via: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
  exit 1
fi

cd "$REPO_ROOT"

VERSION="$(node -e 'const fs=require("fs"); console.log(JSON.parse(fs.readFileSync("src-tauri/tauri.conf.json","utf8")).version);' 2>/dev/null || python3 -c 'import json; print(json.load(open("src-tauri/tauri.conf.json"))["version"])')"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
if [[ -z "$OUT_DIR" ]]; then
  OUT_DIR="$REPO_ROOT/release"
fi

if [[ "$SKIP_CHECKS" == "false" ]]; then
  echo "==> Running strict Clippy & workspace unit tests on Linux..."
  cargo clippy --manifest-path "src-tauri/Cargo.toml" --workspace --all-targets -- -D warnings
  cargo test --manifest-path "src-tauri/Cargo.toml" --workspace
fi

# Resolve Tauri v2 CLI (prefer cargo-tauri, fallback to npx @tauri-apps/cli@2, else install cargo-tauri)
TAURI_CMD=()
if command -v cargo-tauri >/dev/null 2>&1; then
  TAURI_CMD=(cargo tauri)
elif command -v npx >/dev/null 2>&1; then
  TAURI_CMD=(npx --yes @tauri-apps/cli@2)
else
  echo "==> Installing tauri-cli v2 via cargo..."
  cargo install tauri-cli --version "^2" --locked
  TAURI_CMD=(cargo tauri)
fi

# Auto-load local private signing key if present; skip updater signing cleanly when absent
SIGN_ARGS=()
if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]] && [[ -f "$HOME/.tauri/ytm-desktop.key" ]]; then
  export TAURI_SIGNING_PRIVATE_KEY
  TAURI_SIGNING_PRIVATE_KEY="$(cat "$HOME/.tauri/ytm-desktop.key")"
fi
if [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
  echo "==> Updater signing enabled (private key loaded from environment)."
else
  echo "==> No signing key found; building unsigned local Ubuntu packages."
  SIGN_ARGS=(--config '{"bundle":{"createUpdaterArtifacts":false}}')
fi

echo "==> Building Ubuntu .deb and .AppImage packages (target: $TARGET_DIR)..."
export APPIMAGE_EXTRACT_AND_RUN=1
export NO_STRIP=true
"${TAURI_CMD[@]}" build --ci --bundles deb,appimage "${SIGN_ARGS[@]}"

mkdir -p "$OUT_DIR"
shopt -s nullglob
FOUND=0

# Copy exact-version outputs using space-free filenames (prevents GitHub Releases space -> '.' rewriting!)
DEB_FILES=("$TARGET_DIR"/release/bundle/deb/*_"${VERSION}"_amd64.deb)
if (( ${#DEB_FILES[@]} == 0 )); then
  DEB_FILES=("$TARGET_DIR"/release/bundle/deb/*.deb)
fi
for f in "${DEB_FILES[@]}"; do
  DST="$OUT_DIR/YouTube-Music_${VERSION}_amd64.deb"
  cp -f "$f" "$DST"
  echo "==> Packaged: $DST ($(du -h "$DST" | cut -f1))"
  if [[ -f "${f}.sig" ]]; then
    cp -f "${f}.sig" "${DST}.sig"
    echo "==> Packaged: ${DST}.sig ($(du -h "${DST}.sig" | cut -f1))"
  elif [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
    "${TAURI_CMD[@]}" signer sign "$DST"
    if [[ -f "${DST}.sig" ]]; then
      echo "==> Signed: ${DST}.sig ($(du -h "${DST}.sig" | cut -f1))"
    fi
  fi
  FOUND=1
done

APPIMAGE_FILES=("$TARGET_DIR"/release/bundle/appimage/*_"${VERSION}"_amd64.AppImage)
if (( ${#APPIMAGE_FILES[@]} == 0 )); then
  APPIMAGE_FILES=("$TARGET_DIR"/release/bundle/appimage/*.AppImage)
fi
for f in "${APPIMAGE_FILES[@]}"; do
  DST="$OUT_DIR/YouTube-Music_${VERSION}_amd64.AppImage"
  cp -f "$f" "$DST"
  echo "==> Packaged: $DST ($(du -h "$DST" | cut -f1))"
  if [[ -f "${f}.sig" ]]; then
    cp -f "${f}.sig" "${DST}.sig"
    echo "==> Packaged: ${DST}.sig ($(du -h "${DST}.sig" | cut -f1))"
  fi
  FOUND=1
done

if [[ "$FOUND" -eq 0 ]]; then
  echo "Warning: No .deb or .AppImage outputs found under $TARGET_DIR/release/bundle/" >&2
  exit 1
fi

echo "==> Ubuntu build complete! Output directory: $OUT_DIR"
