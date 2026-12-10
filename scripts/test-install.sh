#!/usr/bin/env sh
# Offline smoke tests for install.sh: option parsing and the post-install onboarding
# offer without a controlling terminal (CI, cron, `setsid`), where `[ -r /dev/tty ]`
# is true but opening /dev/tty fails. Never downloads anything.
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INSTALLER="$ROOT/install.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT INT TERM
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
pass() { printf 'ok   %s\n' "$*"; }

# --help / unknown options
out="$(sh "$INSTALLER" --help)" || fail "--help exited non-zero"
printf '%s' "$out" | grep -q -- "--no-onboard" || fail "--help lacks the options"
pass "--help prints usage"
if sh "$INSTALLER" --bogus >/dev/null 2>&1; then fail "unknown option accepted"; fi
pass "unknown option is rejected"

# The onboarding offer, extracted from install.sh with stubbed helpers and a fake
# `hespa` that records its arguments.
mkdir -p "$TMP/bin"
cat > "$TMP/bin/hespa" <<'FAKE'
#!/usr/bin/env sh
printf '%s\n' "$*" >> "$(dirname "$0")/calls"
FAKE
chmod +x "$TMP/bin/hespa"
{
  printf 'say() { printf "[hespa] %%s\\n" "$*"; }\n'
  sed -n '/^have_tty()/,/^}/p; /^offer_onboarding()/,/^}/p' "$INSTALLER"
  printf 'INSTALL_DIR="%s"\nNON_INTERACTIVE="$1"\noffer_onboarding\n' "$TMP/bin"
} > "$TMP/offer.sh"
grep -q '^offer_onboarding()' "$TMP/offer.sh" || fail "offer_onboarding not found in install.sh"

# Runs a command in a new session without a controlling terminal.
without_tty() {
  if command -v setsid >/dev/null 2>&1; then
    setsid "$@" </dev/null
  elif command -v perl >/dev/null 2>&1; then
    perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV or die "exec: $!"' "$@" </dev/null
  else
    "$@" </dev/null
  fi
}

if without_tty sh -c '( : </dev/tty ) 2>/dev/null'; then
  printf 'skip no-tty checks: could not detach from the controlling terminal\n'
else
  rm -f "$TMP/bin/calls"
  without_tty sh "$TMP/offer.sh" 0 >"$TMP/out" 2>"$TMP/err" || fail "offer exited non-zero without a tty"
  [ ! -s "$TMP/err" ] || fail "stderr not empty without a tty: $(cat "$TMP/err")"
  grep -q "Next step: run '$TMP/bin/hespa onboard'" "$TMP/out" || fail "no next-step hint: $(cat "$TMP/out")"
  [ ! -e "$TMP/bin/calls" ] || fail "onboarding ran without a tty"
  pass "no controlling terminal: silent fallback to the next-step hint"
fi

rm -f "$TMP/bin/calls"
without_tty sh "$TMP/offer.sh" 1 >"$TMP/out" 2>"$TMP/err" || fail "--yes offer exited non-zero"
[ ! -s "$TMP/err" ] || fail "stderr not empty with --yes: $(cat "$TMP/err")"
[ "$(cat "$TMP/bin/calls")" = "onboard --yes" ] || fail "--yes did not run 'hespa onboard --yes'"
pass "--yes runs 'hespa onboard --yes' without prompting"

# Shell completions and man pages land only in directories that already exist.
extract="$TMP/extract"
mkdir -p "$extract/completions" "$extract/man"
for f in hespa.bash _hespa hespa.fish hespa.ps1 hespa.elv; do printf '# %s\n' "$f" > "$extract/completions/$f"; done
printf '.TH hespa 1\n' > "$extract/man/hespa.1"
printf '.TH hespa-send 1\n' > "$extract/man/hespa-send.1"
{
  printf 'say() { printf "[hespa] %%s\\n" "$*"; }\nok() { printf "[ok] %%s\\n" "$*"; }\n'
  sed -n '/^install_extras()/,/^}/p' "$INSTALLER"
  printf 'install_extras "$1"\n'
} > "$TMP/extras.sh"
grep -q '^install_extras()' "$TMP/extras.sh" || fail "install_extras not found in install.sh"

home="$TMP/home-empty"
mkdir -p "$home"
out="$(env -u XDG_DATA_HOME -u XDG_CONFIG_HOME -u ZDOTDIR -u BASH_COMPLETION_USER_DIR HOME="$home" sh "$TMP/extras.sh" "$extract")" \
  || fail "install_extras failed without target dirs"
[ -z "$(find "$home" -mindepth 1 -print)" ] || fail "install_extras created files without target dirs: $(find "$home" -mindepth 1)"
printf '%s' "$out" | grep -q "hespa completions" || fail "no completions hint: $out"
pass "no completion/man directories: nothing written, hint printed"

home="$TMP/home-full"
mkdir -p "$home/.local/share/bash-completion/completions" "$home/.zfunc" "$home/.zsh/completions" \
  "$home/.config/fish/completions" "$home/.local/share/man"
out="$(env -u XDG_DATA_HOME -u XDG_CONFIG_HOME -u ZDOTDIR -u BASH_COMPLETION_USER_DIR HOME="$home" sh "$TMP/extras.sh" "$extract")" \
  || fail "install_extras failed with target dirs"
[ -f "$home/.local/share/bash-completion/completions/hespa" ] || fail "bash completion not installed"
[ -f "$home/.zfunc/_hespa" ] || fail "zsh completion not installed into ~/.zfunc"
[ ! -e "$home/.zsh/completions/_hespa" ] || fail "zsh completion installed twice"
[ -f "$home/.config/fish/completions/hespa.fish" ] || fail "fish completion not installed"
[ -f "$home/.local/share/man/man1/hespa.1" ] && [ -f "$home/.local/share/man/man1/hespa-send.1" ] \
  || fail "man pages not installed"
printf '%s' "$out" | grep -q "bash zsh fish man" || fail "unexpected summary: $out"
pass "existing completion/man directories receive the files"

rm -rf "$extract/completions" "$extract/man"
out="$(HOME="$TMP/home-full" sh "$TMP/extras.sh" "$extract")" || fail "install_extras failed for an old archive"
[ -z "$out" ] || fail "old archive without completions printed: $out"
pass "archives without completions are skipped silently"
