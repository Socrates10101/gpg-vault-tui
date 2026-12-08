# gpg-vault-tui

**GPG encryption & decryption, visualized.** Type a message and watch it crumble into
glyphs and type itself out as a PGP block. Paste a PGP block and watch the noise flip back
into plaintext, one character at a time, with the signature verdict at the end.

> 読めない文字の塊が、鍵を入れた瞬間に意味を持つ。
> GPG の暗号化・復号を「それだけでかっこよく見せる」ターミナルビジュアライザ。
> 仕様書: [SPEC.md](SPEC.md)

![gpg-vault-tui demo: encrypt with a signature, then decrypt and verify](docs/demo.gif)

It is a demo / learning / screencast tool. It does **not** send, store or log anything.

## Features

- Encrypt to one or more recipients (fzf-style key picker), optionally signed.
- Decrypt PGP messages and verify clearsigned text. Signature verdicts: ✔ good,
  ✖ bad, ? unverifiable, expired/revoked signer.
- Pasting a `-----BEGIN PGP MESSAGE-----` block switches to DECRYPT on its own.
- Photos and other files: open one with `:e photo.jpg` (or paste an image with `Space p`
  on a local desktop), encrypt it, and see it again after decryption as a truecolor
  half-block preview (works in any truecolor terminal, Alacritty included, and over SSH).
  The file name travels inside the message; `:w` saves the decrypted file.
- The animation is driven by a seeded RNG, so a recording looks the same every
  time you replay it (`--seed`).
- Glyph widths match the original text (CJK stays CJK-wide), so the layout never jitters.
- `--mono` for no color, `--glyphs ascii` for plain-ASCII glyphs, `--animation none` to skip the effects.
- Copy OUTPUT with `Space y` / `:w`: `wl-copy` / `xclip` / `xsel` / `pbcopy`, or OSC 52 (works over SSH, if your terminal supports it).
- Clear failure reasons: wrong key, bad passphrase, corrupt, untrusted or unknown recipient, …

## Install

Requires GnuPG ≥ 2.2 (`gpg` on `PATH`).

### Prebuilt binaries

[GitHub Releases](https://github.com/sora-grayscale/gpg-vault-tui/releases) has builds for
Linux (x86_64 / aarch64, static musl) and macOS (Apple Silicon / Intel):

```sh
# pick your target: x86_64-unknown-linux-musl, aarch64-unknown-linux-musl,
#                   aarch64-apple-darwin, x86_64-apple-darwin
V=v0.1.0 T=x86_64-unknown-linux-musl
curl -LO "https://github.com/sora-grayscale/gpg-vault-tui/releases/download/$V/gpg-vault-tui-$V-$T.tar.gz"
curl -LO "https://github.com/sora-grayscale/gpg-vault-tui/releases/download/$V/SHA256SUMS"
sha256sum --ignore-missing -c SHA256SUMS        # macOS: shasum -a 256 --ignore-missing -c SHA256SUMS
gh attestation verify "gpg-vault-tui-$V-$T.tar.gz" --repo sora-grayscale/gpg-vault-tui   # optional: build provenance
tar xzf "gpg-vault-tui-$V-$T.tar.gz" && install "gpg-vault-tui-$V-$T/gpg-vault-tui" ~/.local/bin/
```

The macOS binaries are not notarized. If you downloaded with a browser, clear the
quarantine flag: `xattr -d com.apple.quarantine gpg-vault-tui`.

### Updating

```sh
gpg-vault-tui update --check   # is there a newer release?
gpg-vault-tui update           # update (asks for confirmation; -y to skip)
```

`update` works out how this copy was installed, and keeps network code out of the binary
by handing the work to external tools:

- **`cargo install`** (lives in `~/.cargo/bin`): runs
  `cargo install --git … --tag <latest> --locked --force`.
- **Release tarball**: `curl` downloads the tarball and `SHA256SUMS`, and the checksum is
  verified. Then `gh attestation verify` checks that the tarball was built by this repo's
  `release.yml` from that exact tag on a GitHub-hosted runner. Only then is the binary
  swapped atomically. Without the [GitHub CLI](https://cli.github.com) the update
  refuses to run, because a checksum from the same server proves integrity, not
  authenticity.
- **Homebrew**: use `brew upgrade`.

`--version vX.Y.Z` installs a specific release; `--force` reinstalls the current one.

### From source

Requires Rust ≥ 1.88.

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

INPUT is edited like vim. You start in **INSERT** mode (bar cursor), where keys type text.
`Esc` switches to **NORMAL** mode (block cursor) with the usual vim keys:

| Keys | Does |
|---|---|
| `h j k l` `w b e` `W B E` `0 ^ $` `gg G` | move (with counts: `3w`, `5j`, `10G`) |
| `d` `c` `y` + motion, `dd` `cc` `yy` | delete / change / yank |
| `x X s S D C Y`, `p P`, `r`, `J` | the usual short forms, put, replace, join |
| `i a I A o O` | back to INSERT |
| `u` / `Ctrl+R` | undo / redo |
| `v` / `V` | visual / visual line, then `d c y` |

Word motions split Japanese at hiragana / katakana / kanji boundaries. The yank register is
**app-internal**: yanking never touches the OS clipboard. The register and undo history are
zeroized and wiped by `Ctrl+K` and on exit.

App actions sit where vim has nothing: `Space` + a key (the status bar lists them after
`Space`), or a `:` command.

| Key | Command | Action |
|---|---|---|
| `Ctrl+S` (any mode) / `Enter` | `:run` | run (encrypt / decrypt) |
| `Space k` | `:recipients` | pick recipients (type to filter, `Space` multi-select, `Enter` confirm; a bare `Enter` keeps the current ones) |
| `Space s` | `:sign` | toggle signing |
| `Space y` | `:w`, `:copy` | copy OUTPUT to the clipboard |
| `Space o` | `:reuse` | move OUTPUT into INPUT (encrypt → decrypt round trip; `u` undoes it) |
| | `:e <file>` | open a file: text goes into the editor, a photo or other binary file (≤ 16 MiB) becomes INPUT as a file |
| `Space p` | | put the image on the clipboard into INPUT (`wl-paste` / `xclip`; not over SSH) |
| | `:w <file>` | save OUTPUT to a file (mode 0600; `:w!` overwrites). On a decrypted file, a bare `:w` saves it under its own name in the current directory |
| `Tab` / `Space m` | `:mode` | switch ENCRYPT ↔ DECRYPT (overrides auto-detect) |
| `PgUp PgDn` / `Space j` `Space K` | | scroll OUTPUT |
| `Space ?` / `F1` | `:help` | help |
| | `:sh` | drop to `$SHELL` for key management (`gpg --import`, `--edit-key`, …) |
| `ZQ` | `:q` `:q!` | quit |
| `ZZ` | `:wq` `:x` | copy OUTPUT (save it, if it is a file), then quit |
| `Ctrl+K` (any mode) | | clear everything (works mid-animation; a running gpg finishes but its result is discarded) |
| `Ctrl+C` (any mode) | | quit |
| any key, during the animation | | skip to the end |

`:wq` refuses to run on **plaintext** while `clipboard.clear_after_sec` is on. Copied
plaintext is wiped from the clipboard when the app exits, so `:wq` would erase it right
away. Use `:w`, paste it where it needs to go, then `:q`.

### Photos and files

```
:e ~/Pictures/cat.jpg     INPUT shows the photo · Ctrl+S encrypts it
Space o, Ctrl+S           decrypt it again: OUTPUT shows the photo
:w                        save it as cat.jpg (the name stored in the message)
:w ~/out/cat2.jpg         or anywhere else
```

- While a file is in INPUT there is no text to edit; `Ctrl+K` removes it.
- The preview uses `▀` with a truecolor foreground and background, so it needs no
  terminal image protocol. `--mono` shows only the file's name, type and size.
  JPEG, PNG, GIF and WebP are previewed; EXIF rotation is applied. HEIC (iPhone) and
  other files are encrypted and decrypted as they are, without a preview.
- A binary `.gpg` message or a large `.asc` opened with `:e` switches to DECRYPT.
- Over SSH the terminal can paste text only, so use `:e` with a file on the remote side.

### Clipboard

`Space y` / `:w` use `wl-copy` (Wayland; always as `text/plain`), `xclip` / `xsel` (X11)
or `pbcopy` (macOS). Without any of them it falls back to OSC 52, which the terminal may
silently ignore: VTE-based terminals (GNOME Terminal, Ptyxis, Tilix) do. If the copy says
`not copied` or `unconfirmed`, install a
clipboard tool **where gpg-vault-tui runs**. Inside a toolbox/distrobox container, that
means inside the container:

```sh
sudo dnf install wl-clipboard   # Fedora / toolbx (Wayland)
sudo apt install wl-clipboard   # Debian / Ubuntu (Wayland); xclip for X11
```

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

- **No network.** The TUI never connects anywhere. The only exception is the explicit
  `gpg-vault-tui update` command, which hands network access to `curl` / `gh` / `cargo`
  and talks to github.com only. Nothing checks for updates in the background. Every gpg call gets
  `--auto-key-locate local --no-auto-key-retrieve`, because otherwise gpg will query
  WKD/keyservers for an unknown recipient or signer.
- **No disk.** Data goes to gpg over stdin and comes back over stdout. No temp files, no
  history, no logs. Passphrases (loopback mode) travel over an anonymous pipe. The only
  writes are the ones you ask for with `:w` (a file name, or `:w` on a decrypted file);
  they are created with mode 0600 and never overwrite without `!`.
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
- **Not a replacement for gpg.** Key management stays in gpg itself (`:sh`).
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

### Re-recording the demo GIF

`docs/demo.gif` is generated by [VHS](https://github.com/charmbracelet/vhs) from
[`docs/demo.tape`](docs/demo.tape). It uses a throwaway keyring
([`scripts/demo-env.sh`](scripts/demo-env.sh)), never your own. The tape passes `--seed`,
so a re-recording gives the same animation:

```sh
cargo build --release
PATH="$PWD/target/release:$PATH" vhs docs/demo.tape
```

The tape uses the [HackGen Console](https://github.com/yuru7/HackGen) font. VHS does not
fall back to other fonts, so the font has to cover CJK, half-width kana, box drawing and
`✔ ▮`.

### Releasing

Bump `version` in `Cargo.toml` (via a PR), then push a matching tag:

```sh
git tag -a v0.1.0 -m v0.1.0 && git push origin v0.1.0
```

`.github/workflows/release.yml` checks that the tag matches `Cargo.toml` and that its
commit is on `main`. It then builds the four targets, attaches the tarballs and
`SHA256SUMS` to a GitHub release, and records build provenance attestations. Actions in
this workflow are pinned to commit SHAs. `v*` tags are protected by a repository ruleset:
they cannot be moved, and only admins can create or delete them.

## License

MIT
