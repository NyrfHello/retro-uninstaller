#!/usr/bin/env bash
set -euo pipefail

REPO_SLUG="${RETRO_REPO_SLUG:-NyrfHello/retro-uninstaller}"
REPO_URL="${RETRO_REPO_URL:-https://github.com/${REPO_SLUG}.git}"
RELEASE_BASE_URL="${RETRO_RELEASE_URL:-https://github.com/${REPO_SLUG}/releases}"
RETRO_VERSION="${RETRO_VERSION:-}"
RETRO_INSTALL_MODE="${RETRO_INSTALL_MODE:-auto}"
BINARY="retro-uninstaller"

if [ -w /usr/local/bin ] || [ "$(id -u)" -eq 0 ]; then
  DEFAULT_PREFIX="/usr/local"
else
  DEFAULT_PREFIX="${HOME}/.local"
fi
PREFIX="${PREFIX:-${DEFAULT_PREFIX}}"
BINDIR="${PREFIX}/bin"

TMPDIR=""
cleanup() {
  if [ -n "$TMPDIR" ] && [ -d "$TMPDIR" ]; then
    rm -rf "$TMPDIR"
  fi
}
trap cleanup EXIT

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "error: required command '$1' not found in PATH" >&2
    exit 1
  fi
}

detect_arch() {
  if [ "$(uname -s)" != "Linux" ]; then
    return 1
  fi
  case "$(uname -m)" in
    x86_64 | amd64) echo "x86_64" ;;
    aarch64 | arm64) echo "aarch64" ;;
    *) return 1 ;;
  esac
}

download_file() {
  local url="$1"
  local dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dest" "$url"
  else
    return 1
  fi
}

compute_sha256() {
  local file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print $1}'
  else
    return 1
  fi
}

verify_checksum() {
  local sums_file="$1"
  local archive_name="$2"
  local archive_path="$3"

  local expected
  expected="$(awk -v target="$archive_name" '{ gsub(/^\*/, "", $2); if ($2 == target) { print $1; exit } }' "$sums_file")"
  if [ -z "$expected" ]; then
    echo "error: '${archive_name}' not found in SHA256SUMS.txt" >&2
    return 1
  fi

  local actual
  if ! actual="$(compute_sha256 "$archive_path")"; then
    echo "error: neither 'sha256sum' nor 'shasum' found to verify binary checksum" >&2
    return 1
  fi

  if [ "$expected" != "$actual" ]; then
    echo "error: SHA-256 checksum mismatch for '${archive_name}'" >&2
    echo "  expected: ${expected}" >&2
    echo "  actual:   ${actual}" >&2
    return 1
  fi
}

try_install_prebuilt() {
  local arch
  if ! arch="$(detect_arch)"; then
    return 2
  fi
  if ! command -v tar >/dev/null 2>&1; then
    return 2
  fi
  if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
    return 2
  fi

  local base
  if [ -n "$RETRO_VERSION" ]; then
    base="${RELEASE_BASE_URL}/download/${RETRO_VERSION}"
  else
    base="${RELEASE_BASE_URL}/latest/download"
  fi

  local archive_name="${BINARY}-linux-${arch}.tar.gz"
  TMPDIR="$(mktemp -d)"
  local archive_path="${TMPDIR}/${archive_name}"
  local sums_path="${TMPDIR}/SHA256SUMS.txt"

  echo "[*] Checking prebuilt release (${arch})..."
  if ! download_file "${base}/${archive_name}" "$archive_path" \
    || ! download_file "${base}/SHA256SUMS.txt" "$sums_path"; then
    return 2
  fi

  if ! verify_checksum "$sums_path" "$archive_name" "$archive_path"; then
    exit 1
  fi

  mkdir -p "${TMPDIR}/extract"
  tar -xzf "$archive_path" -C "${TMPDIR}/extract" "$BINARY"
  local extracted="${TMPDIR}/extract/${BINARY}"
  if [ -L "$extracted" ] || [ ! -f "$extracted" ]; then
    echo "error: extracted '${BINARY}' is invalid" >&2
    exit 1
  fi

  echo "[*] Installing verified binary to ${BINDIR}/${BINARY}..."
  mkdir -p "$BINDIR"
  install -m755 "$extracted" "${BINDIR}/${BINARY}"
  return 0
}

install_from_source() {
  need_cmd cargo

  local src_dir
  if [ -f "./Cargo.toml" ] && grep -q 'name = "retro-uninstaller"' ./Cargo.toml; then
    src_dir="$(pwd)"
  else
    need_cmd git
    if [ -z "$TMPDIR" ]; then
      TMPDIR="$(mktemp -d)"
    fi
    echo "[*] Cloning ${REPO_URL}..."
    if [ -n "$RETRO_VERSION" ]; then
      git clone --depth 1 --branch "$RETRO_VERSION" "$REPO_URL" "${TMPDIR}/repo"
    else
      git clone --depth 1 "$REPO_URL" "${TMPDIR}/repo"
    fi
    src_dir="${TMPDIR}/repo"
  fi

  echo "[*] Building ${BINARY} (release)..."
  (cd "$src_dir" && cargo build --release)

  echo "[*] Installing to ${BINDIR}/${BINARY}..."
  mkdir -p "$BINDIR"
  install -m755 "${src_dir}/target/release/${BINARY}" "${BINDIR}/${BINARY}"
}

need_cmd install

case "$RETRO_INSTALL_MODE" in
  source)
    install_from_source
    ;;
  binary)
    if ! try_install_prebuilt; then
      echo "error: failed downloading prebuilt binary release" >&2
      exit 1
    fi
    ;;
  auto)
    if [ -f "./Cargo.toml" ] && grep -q 'name = "retro-uninstaller"' ./Cargo.toml; then
      install_from_source
    else
      set +e
      try_install_prebuilt
      prebuilt_status=$?
      set -e
      if [ "$prebuilt_status" -eq 0 ]; then
        :
      elif [ -n "$RETRO_VERSION" ]; then
        echo "error: failed downloading prebuilt release '${RETRO_VERSION}'" >&2
        exit 1
      else
        echo "[!] Prebuilt release unavailable; falling back to building from source..."
        install_from_source
      fi
    fi
    ;;
  *)
    echo "error: invalid RETRO_INSTALL_MODE='${RETRO_INSTALL_MODE}' (use auto, binary, or source)" >&2
    exit 1
    ;;
esac

echo "[+] Installed ${BINARY} to ${BINDIR}/${BINARY}"
case ":${PATH}:" in
  *":${BINDIR}:"*) ;;
  *) echo "[!] Add '${BINDIR}' to your PATH to run '${BINARY}' directly." ;;
esac
