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
