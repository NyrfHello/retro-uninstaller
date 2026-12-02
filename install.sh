#!/usr/bin/env bash
set -euo pipefail

REPO_URL="${RETRO_REPO_URL:-https://github.com/NyrfHello/retro-uninstaller.git}"
BINARY="retro-uninstaller"

if [ -w /usr/local/bin ] || [ "$(id -u)" -eq 0 ]; then
  DEFAULT_PREFIX="/usr/local"
else
  DEFAULT_PREFIX="${HOME}/.local"
fi
PREFIX="${PREFIX:-${DEFAULT_PREFIX}}"
BINDIR="${PREFIX}/bin"

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "error: required command '$1' not found in PATH" >&2
    exit 1
  fi
}

need_cmd cargo
need_cmd install

TMPDIR=""
cleanup() {
  if [ -n "$TMPDIR" ] && [ -d "$TMPDIR" ]; then
    rm -rf "$TMPDIR"
  fi
}
trap cleanup EXIT

if [ -f "./Cargo.toml" ] && grep -q 'name = "retro-uninstaller"' ./Cargo.toml; then
  SRC_DIR="$(pwd)"
else
  need_cmd git
  TMPDIR="$(mktemp -d)"
  echo "[*] Cloning ${REPO_URL}..."
  git clone --depth 1 "$REPO_URL" "$TMPDIR/repo"
  SRC_DIR="$TMPDIR/repo"
fi

echo "[*] Building ${BINARY} (release)..."
(cd "$SRC_DIR" && cargo build --release)

echo "[*] Installing to ${BINDIR}/${BINARY}..."
mkdir -p "$BINDIR"
install -m755 "${SRC_DIR}/target/release/${BINARY}" "${BINDIR}/${BINARY}"

echo "[+] Installed ${BINARY} to ${BINDIR}/${BINARY}"
case ":${PATH}:" in
  *":${BINDIR}:"*) ;;
  *) echo "[!] Add '${BINDIR}' to your PATH to run '${BINARY}' directly." ;;
esac
