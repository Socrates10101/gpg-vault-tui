#!/usr/bin/env bash
# End-to-end smoke test: drive the real TUI inside tmux against a throwaway
# keyring and assert on what is actually drawn on screen.
#
#   scripts/smoke.sh [path/to/gpg-vault-tui] [capture-dir]
#
# Needs: gpg, tmux. Works with macOS's bash 3.2.
set -euo pipefail

BIN="${1:-target/release/gpg-vault-tui}"
OUT="${2:-${TMPDIR:-/tmp}/gvt-smoke-out}"
SESSION="gvt-smoke-$$"
TIMEOUT="${SMOKE_TIMEOUT:-15}"

case "$BIN" in /*) ;; *) BIN="$PWD/$BIN" ;; esac
[ -x "$BIN" ] || { echo "binary not found: $BIN" >&2; exit 2; }
mkdir -p "$OUT"

GNUPGHOME="$(mktemp -d /tmp/gvs.XXXXXX)"
export GNUPGHOME
chmod 700 "$GNUPGHOME"

cleanup() {
  tmux kill-session -t "$SESSION" 2>/dev/null || true
  gpgconf --kill all 2>/dev/null || true
  rm -rf "$GNUPGHOME"
}
trap cleanup EXIT

gen_key() { # uid passphrase
  gpg --batch --pinentry-mode loopback --passphrase "$2" --quick-gen-key "$1" ed25519 cert,sign 1y 2>/dev/null
  local fpr
  fpr=$(gpg --with-colons --list-keys "$1" | awk -F: '/^fpr/{print $10; exit}')
  gpg --batch --pinentry-mode loopback --passphrase "$2" --quick-add-key "$fpr" cv25519 encr 1y 2>/dev/null
}
gen_key "Alice <alice@example.com>" ""
gen_key "Bob <bob@example.com>" "secret"

STEP=0
snap() { tmux capture-pane -p -t "$SESSION"; }

# wait_for <label> <fixed string>: poll the screen until the string appears.
wait_for() {
  STEP=$((STEP + 1))
  local label="$1" needle="$2" waited=0
  while ! snap | grep -qF -- "$needle"; do
    sleep 0.2
    waited=$((waited + 1))
    if [ "$waited" -gt $((TIMEOUT * 5)) ]; then
      echo "FAIL [$STEP $label]: did not see: $needle" >&2
      snap | tee "$OUT/$STEP-$label.FAIL.txt" >&2
      exit 1
    fi
  done
  snap >"$OUT/$STEP-$label.txt"
  echo "ok   [$STEP $label]"
}

# The status-bar meter is full (▮▮▮▮) once an animation has finished.
wait_idle() { wait_for "$1-idle" "▮▮▮▮"; }

keys() { tmux send-keys -t "$SESSION" "$@"; sleep 0.25; }
# A lone ESC followed too quickly by a key can be read as Alt+key: wait longer.
esc() { tmux send-keys -t "$SESSION" Escape; sleep 0.6; }
type_text() { tmux send-keys -t "$SESSION" -l "$1"; sleep 0.25; }
paste() { printf '%s' "$1" | tmux load-buffer -; tmux paste-buffer -p -t "$SESSION"; sleep 0.25; }

# Loopback pinentry keeps the run deterministic (no GUI pinentry on CI).
tmux -u new-session -d -s "$SESSION" -x 100 -y 30 \
  "env DISPLAY= WAYLAND_DISPLAY= VTE_VERSION= SSH_CONNECTION= '$BIN' --seed 1 --speed 4 --pinentry loopback"
wait_for start "[INSERT]"

# 1. encrypt to Alice (picker opens automatically), then decrypt the result
type_text "smoke テスト 123"
keys C-s
wait_for picker "recipients"
type_text "alice"
keys Enter
wait_for encrypted "-----END PGP MESSAGE-----"
wait_idle encrypted
esc
# macOS has pbcopy. Elsewhere no clipboard tool is visible here, so OSC 52
# must not be reported as a confirmed copy.
type_text ":w"
keys Enter
case "$(uname)" in
  Darwin) wait_for colon-w "copied via pbcopy" ;;
  *) wait_for colon-w "sent via OSC 52 (unconfirmed)" ;;
esac
keys Space o
wait_for output-to-input "decrypt"
keys Enter
wait_for decrypted "smoke テスト 123"
wait_idle decrypted

# 2. signed message to Bob: passphrase prompt, one wrong try, then success
keys C-k
# vim editing: fix "BOB" with cw, undo it, redo it
type_text "for BOB only"
esc
wait_for normal-mode "[NORMAL]"
type_text "0wcwbob"
esc
type_text "u"
keys C-r
wait_for vim-edit "for bob only"
keys Space k
wait_for picker2 "recipients"
type_text "bob"
keys Enter
# Signed by gpg's default key (Alice, no passphrase); Bob's key is locked, so
# the passphrase prompt only appears when decrypting.
keys Space s
keys Enter
wait_for encrypted2 "-----END PGP MESSAGE-----"
wait_idle encrypted2
keys Space o
keys Enter
wait_for need-passphrase2 "unlock your secret key"
type_text "wrong"
keys Enter
wait_for bad-passphrase "bad passphrase (1/3)"
type_text "secret"
keys Enter
wait_for decrypted2 "for bob only"
wait_for signature "Good signature"
wait_idle signature

# 3. corrupt input is reported, not crashed on
keys C-k
paste "$(printf -- '-----BEGIN PGP MESSAGE-----\n\nzzzz\n-----END PGP MESSAGE-----\n')"
keys C-s
wait_for corrupt "corrupt"
wait_idle corrupt

# 4. quit cleanly with the vim command line
esc
type_text ":q"
keys Enter
waited=0
while tmux has-session -t "$SESSION" 2>/dev/null; do
  sleep 0.2
  waited=$((waited + 1))
  [ "$waited" -lt 25 ] || { echo "FAIL [quit]: still running" >&2; exit 1; }
done
echo "ok   [quit]"
echo "smoke test passed (captures in $OUT)"
