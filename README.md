# gpg-vault-tui

**GPG encryption & decryption, visualized.** Type a message and watch it crumble into
glyphs and type itself out as a PGP block. Paste a PGP block and watch the noise flip back
into plaintext, one character at a time, with the signature verdict at the end.

> 読めない文字の塊が、鍵を入れた瞬間に意味を持つ。
> GPG の暗号化・復号を「それだけでかっこよく見せる」ターミナルビジュアライザ。
> 仕様書: [SPEC.md](SPEC.md)

```
╭ INPUT ───────────────────────────────────────────────── [INSERT] ╮
│H9AT054bzqd4teWc5EP3To4Z10YslF+mF/68kD8QnVMtUaLHEsJCcBjM3P43Pyav  │
│=o0xQ                                                             │
│-----END PGP MESSAGE-----                                         │
│                                                                  │
╰─────────────────────────────────────────────────────── ⏎ decrypt ╯
╭ OUTPUT ──────────────────────────────────────────────────────────╮
│今日19時に例の場所で。                                            │
│meet :. +*^ ｵ ｴ/ｱﾉﾒ ｮ%ｨ @ｳｼﾋﾘﾅ                                    │
╰──────────────────────────────────────────────────────────────────╯
 DECRYPT  ▮▮▮▯                             Esc:commands  Ctrl+S:run
```

…and a moment later:

```
╭ OUTPUT ─ ✔ Good signature · Alice <alice@example.com> [ultimate] ╮
│今日19時に例の場所で。                                            │
│meet at 7pm — bring the drive.                                    │
╰──────────────────────────────────────────────────────────────────╯
 DECRYPT  ▮▮▮▮                             Esc:commands  Ctrl+S:run
```

It is a demo / learning / screencast tool. It does **not** send, store or log anything.

## Features

- Encrypt to one or more recipients (fzf-style key picker), optionally signed.
- Decrypt PGP messages and verify clearsigned text. Signature verdicts: ✔ good,
  ✖ bad, ? unverifiable, expired/revoked signer.
- Pasting a `-----BEGIN PGP MESSAGE-----` block switches to DECRYPT on its own.
- The animation is driven by a seeded RNG, so a recording looks the same every
  time you replay it (`--seed`).
- Glyph widths match the original text (CJK stays CJK-wide), so the layout never jitters.
- `--mono` for no color, `--glyphs ascii` for plain-ASCII glyphs, `--animation none` to skip the effects.
- Copy with `y`: `wl-copy` / `xclip` / `xsel` / `pbcopy`, or OSC 52 (works over SSH).
- Clear failure reasons: wrong key, bad passphrase, corrupt, untrusted or unknown recipient, …

## Install

Requires GnuPG ≥ 2.2 (`gpg` on `PATH`) and Rust ≥ 1.88.

```sh
cargo install --git https://github.com/sora-grayscale/gpg-vault-tui
```

## Usage

```sh
gpg-vault-tui                       # defaults
gpg-vault-tui --mono --glyphs ascii # minimal terminals
gpg-vault-tui --animation none      # just the crypto
gpg-vault-tui --seed 42 --speed 0.5 # reproducible, slow-motion take for a recording
gpg-vault-tui --pinentry loopback   # ask for passphrases inside the TUI
```

The editor is modal, like vim. You start in **INSERT** mode, where keys type text. Press
`Esc` for **NORMAL** mode, where single keys are commands.

| Key | Mode | Action |
|---|---|---|
| `Ctrl+S` | any | run (encrypt / decrypt) |
| `Enter` | NORMAL | run (newline in INSERT) |
| `Esc` / `i` | | INSERT → NORMAL / NORMAL → INSERT |
| `Tab` | NORMAL | switch ENCRYPT ↔ DECRYPT (overrides auto-detect) |
| `k` | NORMAL | pick recipients (type to filter, `Space` multi-select, `Enter` confirm; a bare `Enter` keeps the current ones) |
| `s` | NORMAL | toggle signing |
| `y` | NORMAL | copy OUTPUT |
| `o` | NORMAL | move OUTPUT into INPUT (encrypt → decrypt round trip) |
| `↑↓ PgUp PgDn` | NORMAL | scroll OUTPUT |
| `Ctrl+K` | any | clear everything (works mid-animation; a running gpg finishes but its result is discarded) |
| `!` | NORMAL | drop to `$SHELL` for key management (`gpg --import`, `--edit-key`, …) |
| `?` | NORMAL | help |
| `q` / `Ctrl+C` | NORMAL / any | quit |
| any key | during animation | skip to the end |

### Passphrases

By default gpg-vault-tui first runs gpg with `--pinentry-mode error`, so it finds out
whether a passphrase is needed without popping anything up. If the key is already cached
in `gpg-agent`, nothing is asked. If a passphrase is needed:

- **`pinentry = "agent"`** (default). In a GUI session (`DISPLAY` / `WAYLAND_DISPLAY`
  set, or macOS) your usual pinentry window appears and the animation keeps running.
  On a bare TTY or over SSH, the TUI suspends itself, the curses pinentry takes over
  the terminal, and the TUI comes back once you have answered.
- **`pinentry = "loopback"`**. The TUI asks in its own masked prompt and hands the
  passphrase to gpg through a pipe on fd 3 (`--pinentry-mode loopback --passphrase-fd 3`).
  You get 3 tries.

### Configuration

`~/.config/gpg-vault-tui/config.toml` (respects `$XDG_CONFIG_HOME`). See
[`config.example.toml`](config.example.toml) for every key. Unknown keys are rejected, so
typos don't fail silently. CLI flags override the file; see `gpg-vault-tui --help`.

## Security & privacy

What it does:

- **No network.** The app itself never connects anywhere. Every gpg call gets
  `--auto-key-locate local --no-auto-key-retrieve`, because otherwise gpg will query
  WKD/keyservers for an unknown recipient or signer.
- **No disk.** Data goes to gpg over stdin and comes back over stdout. No temp files, no
  history, no logs. Passphrases (loopback mode) travel over an anonymous pipe.
- **Zeroization (best effort).** The input buffer, the plaintext output, passphrases and
  the buffers that carry data to and from gpg (stdin/stdout) are wiped with [`zeroize`] when cleared, grown or dropped.
  Rust cannot reach the copies made for rendering inside the TUI library, or the
  terminal emulator's own memory.
- **Alternate screen.** Nothing stays in your terminal scrollback after quitting.
- **Process hardening.** Core dumps are disabled (`RLIMIT_CORE=0`). On Linux the
  process is marked non-dumpable (`PR_SET_DUMPABLE=0`), which also stops same-user
  `ptrace`.
- **Clipboard.** Copying *plaintext* warns you and wipes the clipboard after
  `clear_after_sec` (default 30 s) or on exit, whichever comes first. Clipboard managers
  may still keep a copy. Ciphertext is not wiped.

What it does not do:

- **Swap.** Memory is not `mlock`ed. Use encrypted swap or disable swap if that matters
  to you.
- **Not a replacement for gpg.** Key management stays in gpg itself (`!`).
- **Trust.** It won't override gpg's trust model. Encrypting to an uncertified key fails
  with *untrusted recipient*. Certify the key with `gpg --lsign-key` if you trust it.

[`zeroize`]: https://docs.rs/zeroize

## Development

```sh
cargo test          # unit tests + integration tests against a real gpg in temp keyrings
cargo clippy --all-targets
scripts/smoke.sh    # end-to-end: drives the real TUI in tmux (needs tmux), after cargo build --release
```

The integration tests generate throwaway ed25519/cv25519 keys in a temporary
`GNUPGHOME` under `/tmp`, and are skipped when `gpg` is not installed. The animation
is a tick-driven state machine (`Idle → Scrambling → Revealing → Done | Failed`) plus
pure frame functions. The tests check transitions, width preservation, seed
reproducibility and that the last frame shows the real text. They do not check how the
glyphs look.

## License

MIT
