#!/usr/bin/env sh
# Hespa One-Line Installer (macOS & Linux, zero-sudo by default)
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh
#
# Options (pass via `sh -s -- [options]`):
#   --version <tag>   Install a specific release tag (e.g. v0.4.0; default: latest)
#   --dir <path>      Install directory (default: $HESPA_INSTALL_DIR or ~/.local/bin)
#   --no-onboard      Skip launching `hespa onboard` after installation
#   --musl            Linux: install the fully static musl build (auto-detected on musl systems)
#   --yes             Non-interactive mode (accept defaults, skip prompts)
#   -h, --help        Show this help message

set -eu

REPO="${HESPA_REPO:-rawprogress/hespa}"
# minisign public key that signs SHA256SUMS.txt of official releases (override for forks).
MINISIGN_PUBKEY="${HESPA_MINISIGN_PUBKEY:-RWQwCpJHimub+6+v4itpBB3IhqM0OH4oW2AAQaabpqbuLAv0O2dnM01a}"
VERSION="${HESPA_VERSION:-latest}"
INSTALL_DIR="${HESPA_INSTALL_DIR:-$HOME/.local/bin}"
# Linux C library of the pre-built binary: auto (detect), gnu or musl (static).
LINUX_LIBC="${HESPA_LIBC:-auto}"
RUN_ONBOARD=1
NON_INTERACTIVE=0

say()  { printf '\033[1;34m[hespa]\033[0m %s\n' "$*"; }
ok()   { printf '\033[1;32m[ok]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m %s\n' "$*"; }
die()  { printf '\033[1;31m[error]\033[0m %s\n' "$*" >&2; exit 1; }

usage() {
  cat <<'EOF'
Hespa Installer — single-binary Rust agent harness

Usage:
  curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/rawprogress/hespa/main/install.sh | sh -s -- [options]

Options:
  --version <tag>   Release tag to install (e.g. v0.4.0). Defaults to latest.
  --dir <path>      Target directory for the `hespa` binary (default: ~/.local/bin).
  --no-onboard      Do not offer or launch `hespa onboard` after install.
  --musl            Linux: install the fully static musl build (the default on
                    musl systems such as Alpine; glibc systems get the gnu build).
  --yes             Non-interactive mode (do not prompt on /dev/tty).
  -h, --help        Print this help.
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || die "--version requires an argument"
      VERSION="$2"
      shift 2
      ;;
    --dir)
      [ "$#" -ge 2 ] || die "--dir requires an argument"
      INSTALL_DIR="$2"
      shift 2
      ;;
    --no-onboard)
      RUN_ONBOARD=0
      shift
      ;;
    --musl)
      LINUX_LIBC=musl
      shift
      ;;
    --yes|-y)
      NON_INTERACTIVE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "Unknown option: $1 (try --help)"
      ;;
  esac
done

need_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "Required command '$1' not found on PATH."
}

# Prints `musl` on musl-based Linux (Alpine, Void musl, ...), else `gnu`.
detect_linux_libc() {
  case "$LINUX_LIBC" in
    gnu|musl) echo "$LINUX_LIBC"; return 0 ;;
    auto) ;;
    *) die "Unsupported HESPA_LIBC value: $LINUX_LIBC (use gnu or musl)" ;;
  esac
  # glibc first: Debian/Ubuntu with the `musl` package installed still get the gnu build.
  if getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
    echo gnu
  elif command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
    echo musl
  elif ls /lib/ld-musl-* >/dev/null 2>&1; then
    echo musl
  else
    echo gnu
  fi
}

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Darwin)
      case "$arch" in
        arm64|aarch64) echo "aarch64-apple-darwin" ;;
        x86_64|amd64)  echo "x86_64-apple-darwin" ;;
        *) die "Unsupported macOS architecture: $arch" ;;
      esac
      ;;
    Linux)
      libc="$(detect_linux_libc)" || exit 1
      case "$arch" in
        x86_64|amd64)  echo "x86_64-unknown-linux-${libc}" ;;
        aarch64|arm64) echo "aarch64-unknown-linux-${libc}" ;;
        *) die "Unsupported Linux architecture for pre-built binary: $arch (build from source with: cargo install --git https://github.com/${REPO}.git hespa-cli)" ;;
      esac
      ;;
    *)
      die "Unsupported operating system: $os (Hespa supports macOS and Linux)"
      ;;
  esac
}

resolve_latest_version() {
  # Resolve tag via HTTP redirect (avoids GitHub REST API rate limits).
  effective_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null || true)"
  tag="$(printf '%s' "$effective_url" | sed -n 's|.*/releases/tag/\([^/?#]*\).*|\1|p')"
  if [ -n "$tag" ]; then
    printf '%s' "$tag"
    return 0
  fi
  return 1
}

verify_checksum() {
  archive_path="$1"
  archive_name="$2"
  sums_path="$3"

  expected="$(awk -v name="$archive_name" '$2 == name || $2 == "*"name { print $1; exit }' "$sums_path")"
  if [ -z "$expected" ]; then
    die "Checksum entry for ${archive_name} not found in SHA256SUMS.txt"
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$archive_path" | awk '{ print $1 }')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$archive_path" | awk '{ print $1 }')"
  else
    die "Neither 'sha256sum' nor 'shasum' is available to verify download integrity."
  fi

  if [ "$actual" != "$expected" ]; then
    die "SHA-256 verification failed for ${archive_name} (expected ${expected}, got ${actual})"
  fi
  ok "SHA-256 checksum verified (${actual})."
}

# Verifies SHA256SUMS.txt.minisig when a `minisign` binary is available (optional).
verify_signature() {
  sums_path="$1"
  base_url="$2"
  if ! command -v minisign >/dev/null 2>&1; then
    say "minisign not found; skipping signature check (SHA-256 still verified)."
    return 0
  fi
  if ! curl -fsSL "${base_url}/SHA256SUMS.txt.minisig" -o "${sums_path}.minisig" 2>/dev/null; then
    warn "This release has no SHA256SUMS.txt.minisig signature; relying on SHA-256 only."
    return 0
  fi
  if minisign -Vq -P "$MINISIGN_PUBKEY" -m "$sums_path" -x "${sums_path}.minisig" >/dev/null 2>&1; then
    ok "minisign signature of SHA256SUMS.txt verified."
  else
    die "minisign signature verification FAILED for SHA256SUMS.txt — refusing to install."
  fi
}

# After an upgrade, restart a running daemon/service so the new binary takes effect.
restart_running_daemon() {
  bin="${INSTALL_DIR}/hespa"
  case "$(uname -s)" in
    Darwin)
      plist="$HOME/Library/LaunchAgents/dev.hespa.daemon.plist"
      if [ -f "$plist" ] && grep -qF "$bin" "$plist" 2>/dev/null; then
        if launchctl kickstart -k "gui/$(id -u)/dev.hespa.daemon" >/dev/null 2>&1; then
          ok "Restarted the Hespa launchd service on the new version."
          return 0
        fi
      fi
      ;;
    Linux)
      unit="$HOME/.config/systemd/user/hespa.service"
      if [ -f "$unit" ] && grep -qF "$bin" "$unit" 2>/dev/null \
        && command -v systemctl >/dev/null 2>&1 \
        && systemctl --user is-active --quiet hespa.service 2>/dev/null; then
        if systemctl --user restart hespa.service >/dev/null 2>&1; then
          ok "Restarted the Hespa systemd service on the new version."
          return 0
        fi
      fi
      ;;
  esac

  # Only query the daemon when a config exists (never create one before onboarding).
  config_file="${HESPA_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/hespa/config.toml}"
  [ -f "$config_file" ] || return 0
  if "$bin" daemon status 2>/dev/null | grep -q "RUNNING"; then
    say "Restarting the running Hespa daemon so the new version takes effect..."
    "$bin" daemon stop >/dev/null 2>&1 || true
    sleep 1
    if "$bin" daemon start >/dev/null 2>&1; then
      ok "Hespa daemon restarted."
    else
      warn "Could not restart the daemon automatically; run: hespa daemon start"
    fi
  fi
}

# Copies the archive's shell completions and man pages into the usual per-user locations,
# but only into directories that already exist (it never creates shell config directories
# and never uses sudo). Older release archives without them are skipped silently.
install_extras() {
  src="$1"
  data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
  config_home="${XDG_CONFIG_HOME:-$HOME/.config}"
  installed=""

  if [ -d "${src}/completions" ]; then
    # bash-completion 2.x loads per-command files from here on demand.
    bash_dir="${BASH_COMPLETION_USER_DIR:-${data_home}/bash-completion}/completions"
    if [ -d "$bash_dir" ] && cp "${src}/completions/hespa.bash" "${bash_dir}/hespa" 2>/dev/null; then
      installed="${installed} bash"
    fi
    # zsh: the first existing directory that is commonly on $fpath.
    for zsh_dir in "${ZDOTDIR:-$HOME}/.zfunc" "$HOME/.zsh/completions" "${data_home}/zsh/site-functions"; do
      if [ -d "$zsh_dir" ]; then
        if cp "${src}/completions/_hespa" "${zsh_dir}/_hespa" 2>/dev/null; then
          installed="${installed} zsh"
        fi
        break
      fi
    done
    fish_dir="${config_home}/fish/completions"
    if [ -d "$fish_dir" ] && cp "${src}/completions/hespa.fish" "${fish_dir}/hespa.fish" 2>/dev/null; then
      installed="${installed} fish"
    fi
  fi

  # man finds ~/.local/share/man through the ~/.local/bin entry on PATH.
  man_dir="${data_home}/man"
  if [ -d "${src}/man" ] && [ -d "$man_dir" ]; then
    if mkdir -p "${man_dir}/man1" 2>/dev/null && cp "${src}"/man/*.1 "${man_dir}/man1/" 2>/dev/null; then
      installed="${installed} man"
    fi
  fi

  if [ -n "$installed" ]; then
    ok "Installed shell completions / man pages:${installed}"
  elif [ -d "${src}/completions" ]; then
    say "Shell completions: 'hespa completions <bash|zsh|fish|powershell|elvish>'; man pages: 'hespa man --out-dir <dir>'."
  fi
}

main() {
  need_cmd curl
  need_cmd tar

  target="$(detect_target)"
  say "Detected platform target: ${target}"

  if [ "$VERSION" = "latest" ]; then
    say "Resolving latest release from github.com/${REPO}..."
    if ! VERSION="$(resolve_latest_version)"; then
      die "No published GitHub Release found yet for ${REPO}. You can build from source with: cargo install --git https://github.com/${REPO}.git hespa-cli --locked"
    fi
  fi

  case "$VERSION" in
    v*) ;;
    *)  VERSION="v${VERSION}" ;;
  esac

  archive_name="hespa-${VERSION}-${target}.tar.gz"
  base_url="https://github.com/${REPO}/releases/download/${VERSION}"

  tmp_dir="$(mktemp -d "${TMPDIR:-/tmp}/hespa-install.XXXXXX")"
  trap 'rm -rf "$tmp_dir"' EXIT INT TERM

  say "Downloading ${archive_name}..."
  curl -fsSL "${base_url}/${archive_name}" -o "${tmp_dir}/${archive_name}" \
    || die "Failed to download ${base_url}/${archive_name}"

  say "Downloading SHA256SUMS.txt..."
  curl -fsSL "${base_url}/SHA256SUMS.txt" -o "${tmp_dir}/SHA256SUMS.txt" \
    || die "Failed to download ${base_url}/SHA256SUMS.txt"

  verify_signature "${tmp_dir}/SHA256SUMS.txt" "$base_url"
  verify_checksum "${tmp_dir}/${archive_name}" "${archive_name}" "${tmp_dir}/SHA256SUMS.txt"

  mkdir -p "${tmp_dir}/extract" "$INSTALL_DIR"
  tar -xzf "${tmp_dir}/${archive_name}" -C "${tmp_dir}/extract"
  [ -f "${tmp_dir}/extract/hespa" ] || die "Release archive did not contain the 'hespa' binary."

  upgrading=0
  [ -x "${INSTALL_DIR}/hespa" ] && upgrading=1

  # Atomic replace so an existing running binary is never corrupted.
  cp "${tmp_dir}/extract/hespa" "${INSTALL_DIR}/.hespa.tmp.$$"
  chmod 0755 "${INSTALL_DIR}/.hespa.tmp.$$"
  mv -f "${INSTALL_DIR}/.hespa.tmp.$$" "${INSTALL_DIR}/hespa"

  ok "Installed Hespa ${VERSION} to ${INSTALL_DIR}/hespa"
  install_extras "${tmp_dir}/extract"
  if [ "$upgrading" -eq 1 ]; then
    restart_running_daemon
  fi

  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
      shell_rc="$HOME/.profile"
      case "${SHELL:-}" in
        */zsh)  shell_rc="$HOME/.zshrc" ;;
        */bash) shell_rc="$HOME/.bashrc" ;;
      esac
      warn "${INSTALL_DIR} is not currently on your PATH."
      printf '  Add it permanently:\n    echo '\''export PATH="%s:$PATH"'\'' >> %s\n' "$INSTALL_DIR" "$shell_rc"
      printf '  Or for this session:\n    export PATH="%s:$PATH"\n\n' "$INSTALL_DIR"
      ;;
  esac

  if [ "$RUN_ONBOARD" -eq 1 ]; then
    offer_onboarding
  fi
}

# True when a controlling terminal can actually be opened. `[ -r /dev/tty ]` is also
# true without one (CI, cron, `setsid`, some IDE terminals), and redirecting from it
# then fails with "Device not configured" / "No such device or address".
have_tty() {
  ( : </dev/tty ) 2>/dev/null
}

# Offers the onboarding wizard after an install: `--yes` runs it non-interactively,
# a usable terminal gets a prompt, anything else just prints the next step.
offer_onboarding() {
  if [ "$NON_INTERACTIVE" -eq 1 ]; then
    say "Running non-interactive onboarding..."
    "${INSTALL_DIR}/hespa" onboard --yes || true
  elif have_tty; then
    printf '\nLaunch the interactive Hespa onboarding wizard now? [Y/n]: ' > /dev/tty
    read -r answer < /dev/tty || answer="n"
    case "$(printf '%s' "$answer" | tr '[:upper:]' '[:lower:]')" in
      ""|y|yes)
        exec "${INSTALL_DIR}/hespa" onboard < /dev/tty
        ;;
      *)
        say "Skipped onboarding. Run '${INSTALL_DIR}/hespa onboard' anytime to configure Hespa."
        ;;
    esac
  else
    say "Next step: run '${INSTALL_DIR}/hespa onboard' to configure your CLIs and launch Hespa."
  fi
}

main "$@"
