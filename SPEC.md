# 仕様書：gpg-vault-tui

**GPG の暗号化・復号を、それだけでかっこよく見せるターミナルビジュアライザ**

| 項目 | 内容 |
|---|---|
| バージョン | 0.1 |
| 形式 | OSS / MIT |
| 対象環境 | Linux, macOS |
| 依存 | GnuPG ≥ 2.2 の `gpg` バイナリ。**TUI はネットワーク機能なし**（明示的に実行する `update` だけが、外部コマンド経由で github.com と通信する） |
| 実装 | Rust + ratatui (crossterm) |

> v0.1 ドラフト（仮称 pgp-vault-tui）からの変更点は末尾の「改訂履歴」にまとめた。

## 1. 概要

入力したテキストか、貼り付けた PGP ブロックか、開いた写真・ファイルを暗号化または復号する。その変換の過程をアニメーションで見せる。転送・保存・履歴の機能は持たない。

### 1.1 コンセプト

- 『Citizenfour』の「読めない文字の塊が、鍵を入れた瞬間に意味を持つ」体験を再現する
- 用途は GPG の学習・デモ・スクリーンキャスト
- それ以外のことはしない

### 1.2 非目標

- メッセージの送受信・トランスポート・ポーリング
- 履歴やログの永続化
- 鍵の生成・import・署名チェーン編集などの管理。必要なら `!` でシェルに出て行う
- detached 署名（`BEGIN PGP SIGNATURE` 単体）の検証。元データがないと検証できないため

## 2. 画面

画面は 1 つで、上下に分割する。タブはない。

```
┌─ INPUT ──────────────────────────────────── [INSERT] ┐
│ 今日19時に例の場所で█                                │
├─ OUTPUT ─────────────────────────────────────────────┤
│ -----BEGIN PGP MESSAGE-----                          │
│ hF4Dvb3YcWｱﾐ#ﾂ%ﾈ░ﾓ…                                  │
└──────────────────────────────────────────────────────┘
 ENCRYPT  → alice@example.com (+1)  sign:off  ▮▮▮▯  ?:help
```

| 要素 | 仕様 |
|---|---|
| INPUT ペイン | 複数行の自由入力。bracketed paste に対応する。PGP ブロックを検知すると自動で DECRYPT モードに切り替える（§2.4） |
| OUTPUT ペイン | 実行結果を表示する。中身は平文か armored ブロック。縦スクロールできる。署名の検証結果はペイン右上のタイトルに `✔ Good signature: <UID>` の形で出す |
| ステータスバー | 左から順に、モード（`ENCRYPT`/`DECRYPT`、手動で上書き中なら `*` を付ける）、受信者、署名の ON/OFF、アニメ進捗 `▮▮▮▯`、一時メッセージ |
| アクセント色 | 設定できる（既定 `#6d4aff`）。`--mono` で色を一切使わない（太字・暗字などの修飾だけ使う） |

### 2.1 入力（vim）

INPUT は vim と同じように編集する。モードは 4 つ。

- **INSERT**：文字を入力する。起動時はこのモード。カーソルは縦棒
- **NORMAL**：`Esc` で移る。vim のキーで移動・編集する。カーソルはブロック
- **VISUAL** / **V-LINE**：`v` / `V` で範囲を選び、`d` `c` `y` などで操作する

vim の機能（NORMAL / VISUAL）：

| 種類 | キー |
|---|---|
| 移動 | `h j k l`（矢印も可）、`w b e` `W B E`、`0 ^ $`、`gg G`（`10G` で 10 行目） |
| 回数 | 数字を前に付ける（`3w`、`5j`、`2dd`、`d2w`） |
| オペレータ | `d` `c` `y` + 移動、`dd` `cc` `yy`（行単位） |
| 短縮形 | `x X s S D C Y` |
| 貼り付け | `p P` |
| その他の編集 | `r`（1 文字置換）、`J`（行の連結） |
| INSERT に入る | `i a I A o O` |
| 取り消し | `u`、`Ctrl+R`（やり直し） |
| ビジュアル | `v` `V`、選択中の `o` で両端を入れ替え |

- 単語の区切りは vim と同じく、英数字・記号・空白で分ける。日本語はひらがな・カタカナ・漢字の切り替わりでも区切る。
- `cw` は単語の上では `ce` と同じ動きをする。`dw` などのオペレータは行末を越えない。
- **ヤンクのレジスタはアプリ内だけに持ち、OS のクリップボードとはつながない。** 入力欄の平文が OS のクリップボードに漏れないようにするため。OS にコピーするのは `Space y` / `:w` だけ。
- レジスタと取り消し履歴は入力の平文を含むので、zeroize するバッファに置く。`Ctrl+K`（全消去）と終了時に消す。取り消し履歴は 200 回分まで（合計 8M 文字を超えたら古いものから捨てる）。

アプリの操作は、vim と重ならないキーに置く。

| キー | モード | 動作 |
|---|---|---|
| `Ctrl+S` | すべて | 実行（暗号化／復号） |
| `Enter` | NORMAL | 実行（INSERT では改行） |
| `Space k` | NORMAL | 受信者鍵ピッカー（`:recipients`） |
| `Space s` | NORMAL | 署名の ON/OFF（`:sign`） |
| `Space y` | NORMAL | OUTPUT をクリップボードにコピー（`:copy`、`:w`） |
| `Space o` | NORMAL | OUTPUT を INPUT に移す（`:reuse`）。`u` で元に戻せる |
| `Tab` / `Space m` | NORMAL | ENCRYPT/DECRYPT を手動で切り替える（`:mode`。自動判定より優先） |
| `PgUp` `PgDn` / `Space j` `Space K` | NORMAL | OUTPUT のスクロール |
| `Space ?` / `F1` | NORMAL | ヘルプ（`:help`） |
| `Ctrl+K` | すべて | 全消去（input、output、レジスタ、取り消し履歴） |
| `:sh` | NORMAL | TUI を一時停止して `$SHELL` を起動する。終了したら鍵一覧を読み直す |
| `:w` | NORMAL | OUTPUT をクリップボードにコピー。OUTPUT が復号したファイルなら、その名前でカレントディレクトリに保存する（§2.5） |
| `:w <file>` `:w! <file>` | NORMAL | OUTPUT をファイルに保存する（§2.5） |
| `:e <file>` | NORMAL | ファイルを開く（§2.5） |
| `Space p` | NORMAL | クリップボードの画像を INPUT に入れる（§2.5） |
| `:q` `:q!` `:qa` / `ZQ` | NORMAL | 終了 |
| `:wq` `:x` / `ZZ` | NORMAL | OUTPUT をコピー（ファイルなら保存）してから終了（OUTPUT がなければそのまま終了） |
| `:u` `:redo` `:run` | NORMAL | 取り消し / やり直し / 実行 |
| `Ctrl+C` | すべて | 終了 |
| 任意のキー | アニメ中 | アニメを最後まで飛ばす（キーそのものは消費する）。ただし `Ctrl+K`（全消去。実行中の gpg は止めずに最後まで走らせ、その結果を捨てる）と `Ctrl+C` はそのまま効く |

- `Space` を押すと、ステータスバーに次のキーの一覧を出す。オペレータの後の `Space` は vim と同じく右への移動（`d<Space>` = `dl`）。
- 入力途中のコマンド（`2d` など）はステータスバーの右に出す（vim の showcmd）。
- `:wq` の例外：OUTPUT が**平文**で `clipboard.clear_after_sec > 0` のときは実行を拒否し、「`:w` でコピーしてから `:q`」と案内する。平文は終了時にクリップボードから消す仕様なので、`:wq` ではコピーした直後に消えてしまうため。暗号文と、自動消去が無効のときは、そのままコピーして終了する。
- 知らないコマンドは `E492: Not an editor command: …` と表示する。

### 2.2 アニメーション（本ツールの核心）

アニメは状態機械 `Idle → Scrambling → Revealing → Done | Failed` で表す。

| フェーズ | 暗号化 | 復号 |
|---|---|---|
| 1. Scrambling（最低 300ms。gpg が返るまでループする） | 平文の文字が左から順に崩れてランダムグリフになる。崩れた後も脈動し続ける | armored blob の文字が乱数で脈動する |
| 2. Revealing（500ms〜1500ms） | `-----BEGIN PGP MESSAGE-----` をタイプライターで展開する。本文は文字ごとに乱数遅延を付けてフェードインする | 平文が左から 1 文字ずつ乱数グリフから反転する。終わったら署名検証の結果（`✔`/`✖`）を出す |
| 3. Failed | 赤で `✖ <理由>` を出す。理由は `wrong key` / `expired` / `corrupt` / `bad passphrase` / `cancelled` / `untrusted recipient` / `unknown recipient` など。INPUT は残す | 同左 |

- **フェードは色ではなくグリフの段階で表す。** 各文字は「乱数グリフ → 中間グリフ（`░▒▓` 相当）→ 実際の文字」と変化する。色はおまけなので、`--mono` でも見た目が成り立つ。
- **表示幅を守る。** 置換グリフには元の文字と同じ表示幅（unicode-width）のものを使う。半角文字には半角カナ（`ｦ-ﾝ`）か ASCII 記号、全角文字には全角カナを当てる。幅 0 の文字と改行はそのまま残す。曖昧幅の文字や絵文字はグリフに使わない。`ui.glyphs = "ascii"` で ASCII 記号だけにできる。
- **tick 駆動で、seed を固定した RNG を使う。** アニメは tick 単位で進む（既定 50ms、`--tick-rate`）。各セルのグリフは `hash(seed, run番号, 文字位置, tick番号)` で決まる純関数なので、同じ seed なら同じフレームになる。gif 録画を再現でき、テストもしやすい。`--seed` で seed を指定できる。
- **演出時間は長さに応じて伸ばす。** フェーズ 2 の長さは文字数に比例させ、500ms〜1500ms に収める。全体を `ui.speed` 倍率で割る。描画するのは画面に見えている範囲だけ。
- `ui.animation = "none"` にすると全部カットし、結果を即時に表示する。
- pinentry の待ちに入っている間は、フェーズ 1 をループ表示し、ステータスに `⌛ waiting for pinentry` を出す（§3.3）。

### 2.3 鍵ピッカー

- `k` を押すと中央にモーダルを開く。受信者の選択専用。
- 表示する項目は UID・鍵 ID（16 桁）・有効期限・validity。
- 暗号化能力（`E`）がない鍵、失効した鍵、無効化された鍵は出さない。期限切れの鍵はグレーで表示し、選べないようにする。
- 文字を打つと部分一致で絞り込む（fzf 風）。`↑↓`（`Ctrl+N`/`Ctrl+P`）で移動し、`Space` で選択をトグルする（複数選択可）。`Enter` で確定、`Esc` でキャンセル。
- `Enter` を押した時点で何も選択していなければ、カーソル位置の 1 本を選んだことにする。
- 開いた時点では何も選択されていない（今の受信者はフッターに表示する）。今の受信者が選択済みのままだと、絞り込んで `Enter` を押しても選択が変わらず、混乱するため。
- すでに受信者がいるときに、何も操作せず（絞り込み・移動・選択なし）`Enter` を押した場合は、今の受信者を維持する。先頭の鍵に勝手に置き換わり、意図しない相手に暗号化してしまう事故を防ぐため。
- 受信者は内部では fingerprint で持つ。表示には UID を使う。
- 受信者がいない状態で暗号化を実行すると、ピッカーを自動で開く。確定したらそのまま実行する。

### 2.4 モードの自動判定

INPUT の中に、行頭から始まる次のマーカーがあるかで判定する。

| マーカー | 判定 |
|---|---|
| `-----BEGIN PGP MESSAGE-----` | DECRYPT |
| `-----BEGIN PGP SIGNED MESSAGE-----`（clearsign） | DECRYPT（検証のみ） |
| `-----BEGIN PGP PUBLIC KEY BLOCK-----` / `-----BEGIN PGP SIGNATURE-----` | ENCRYPT のまま。ステータスに「非対応、`!` で gpg を使ってください」と出す |
| 上記以外 | ENCRYPT |

- `Tab` で手動上書きすると、自動判定は止まる。上書きが解除されるのは、全消去したときと INPUT が空になったとき。
- `--auto-mode off` または `ui.auto_mode = false` で、自動判定を無効にできる。

### 2.5 写真・ファイル

- 入れ方
  - `:e <file>`：UTF-8 のテキストで 1 MiB 以内なら、エディタに読み込む（PGP ブロックなら §2.4 で DECRYPT）。それ以外（写真・バイナリ・大きな PGP ブロック）は、**ファイルとして** INPUT に置く。上限は 16 MiB。`~` を展開する。
  - `Space p`：クリップボードの画像を INPUT に置く。`wl-paste`（Wayland）か `xclip`（X11）で `image/png`、`image/jpeg`、その他の `image/*` の順に探す。SSH 越しの端末は文字しか貼り付けられないので、その時は `:e` を案内する。
  - `Space o`：OUTPUT が 1 MiB を超える PGP ブロック（写真の暗号文）のときは、エディタに入らないので `message.asc` というファイルとして INPUT に置く。
- ファイルが INPUT にある間
  - INPUT ペインには名前・種類・大きさ（`cat.jpg · JPEG 4032×3024 · 2.3 MiB`）とプレビューを出す。編集はできない。打鍵と貼り付けは無視して「`Ctrl+K` で外す」と表示する。`:` `Space` `Enter` `Tab` などアプリの操作は効く。
  - モードは ENCRYPT。バイナリの OpenPGP メッセージ（`.gpg`）と大きな PGP ブロックなら DECRYPT。
  - 暗号化では `--set-filename <名前>` を付け、ファイル名をメッセージに入れる。
- 復号の結果
  - 平文が UTF-8 で NUL を含まなければ、これまでどおりテキストとして表示する。それ以外はファイルとして扱う。名前はステータス行 `PLAINTEXT` のファイル名（percent-escape を戻し、最後の要素だけ残して制御文字を除く）。なければ `decrypted.<拡張子>`。
  - OUTPUT にはファイルの名前・種類・大きさとプレビューを出し、下の枠に `:w saves as <名前>` と出す。アニメはファイルの説明の 1 行で行う。
  - `Space y` / `:copy` はファイルをコピーしない（「`:w` で保存」と案内する）。`Space o` はファイルを INPUT に戻す（暗号化し直せる）。
- プレビュー
  - JPEG・PNG・GIF・WebP を `image` crate でデコードし、EXIF の向きを直す。長辺 480 px に縮めた画素だけを保持し、元の大きさの画素は zeroize する。
  - 1 セルに `▀` を置き、前景色を上の画素、背景色を下の画素にする（truecolor）。端末の画像プロトコル（kitty・sixel）に頼らないので、Alacritty でも SSH 越しでも映る。縦横比を保って枠に収め、左右中央に置く。
  - `--mono` では画素を描かず、名前・種類・大きさだけを出す。HEIC やデコードできない画像も同じで、その理由を 1 行添える。
- 保存（`:w`）
  - ディスクに書くのは `:w` を打った時だけ。`:w <file>` は OUTPUT（暗号文・平文・ファイル）をそのまま書く。OUTPUT がファイルなら、引数なしの `:w`（と `:wq` `ZZ`）はその名前でカレントディレクトリに書く。
  - モード 0600 で新しく作る。既にあれば `E13: … exists (add ! to overwrite)` で止め、`:w!` のときだけ上書きする。
  - 平文を書いたときは `⚠ plaintext written to <path>` と警告色で出す。

## 3. GPG の呼び出し

### 3.1 共通

- **外部プロセス**の `gpg`（`gpg.binary`）を `std::process` で起動する。GPGME はリンクしない。
- データは stdin で渡し、stdout から読む。**一時ファイルは作らない**（平文をディスクに書かない）。
- 必ず付けるオプションは `--batch --no-tty --status-fd 2 --auto-key-locate local --no-auto-key-retrieve`。
  - `--auto-key-locate local` と `--no-auto-key-retrieve` は、WKD や keyserver への自動通信を止めるため。これを付けないと、未知の受信者を指定しただけで gpg がネットワークに出る（実測で確認済み）。
  - stderr は 1 行ずつ読み、`[GNUPG:] ` で始まる行はステータス行として、それ以外はエラー表示用の人向けメッセージとして扱う。
- 成否は **ステータス行で判定**し、人向けメッセージの文字列は解析しない。

### 3.2 暗号化と復号

- 暗号化：`gpg --armor --encrypt --recipient <fpr>… [--sign [--local-user <id>]]`
  - 出力は常に armored。
  - `gpg.encrypt_to_self = true` のときは、自分の鍵も受信者に加える。自分の鍵は `gpg.local_user` があればそれ、なければ秘密鍵を持っていて暗号化能力のある最初の鍵。
  - 信頼度の低い受信者に対して `--trust-model always` を勝手に付けることはしない。失敗として `untrusted recipient` を表示する。
- 復号：`gpg --decrypt`。暗号化メッセージと clearsign の両方に使う。
- ステータス行からの判定：

| ステータス | 判定 |
|---|---|
| `ERROR … <code>` の下位 16bit が 85（No pinentry） | パスフレーズが必要（§3.3） |
| 同 11 | bad passphrase |
| 同 99 | cancelled |
| `NO_SECKEY` / `DECRYPTION_FAILED` | wrong key |
| `KEYEXPIRED` / `EXPKEYSIG` | expired |
| `NODATA` / `BADARMOR` | corrupt |
| `INV_RECP 10` | untrusted recipient |
| `INV_RECP 1`/`0` | unknown recipient |
| `INV_RECP 4`/`5` | revoked / expired |
| `GOODSIG` + `VALIDSIG` + `TRUST_*` | ✔ |
| `BADSIG` | ✖ BAD SIGNATURE。平文は表示する |
| `ERRSIG` | ? 署名者の公開鍵がない |

### 3.3 パスフレーズ（pinentry）

設定は `gpg.pinentry = "agent"`（既定）か `"loopback"`。

1. まず `--pinentry-mode error` で実行する。パスフレーズが agent にキャッシュされていれば、ここで成功する。
2. 「パスフレーズが必要」（No pinentry）で失敗したら、次のどちらかに進む。
   - **agent**：GUI 環境（`DISPLAY` か `WAYLAND_DISPLAY` が設定されている、または macOS）なら、通常の pinentry で再実行する。その間はフェーズ 1 をループし続ける。GUI 環境でなければ、**TUI を一時停止**（alternate screen を抜けて raw mode を解除）し、`GPG_TTY` を設定してから同期的に再実行する。終わったら TUI に戻り、フェーズ 2 に進む。
   - **loopback**：アプリ内のモーダルでパスフレーズを受け取る（入力は `●` でマスクする）。`--pinentry-mode loopback --passphrase-fd 3` で再実行する。fd 3 はパイプで、ファイルは作らない。パスフレーズを間違えた場合は最大 3 回まで聞き直す。パスフレーズを入れたバッファは使い終わったら zeroize する。

## 3.4 更新（`gpg-vault-tui update`）

- **通信は、利用者が明示的に実行したこのサブコマンドの中だけで行う。** TUI 自体は通信しない。起動時の自動チェックもしない。
- 本体には HTTP/TLS の実装を持たず、外部コマンドに任せる（gpg と同じ考え方）。
- インストール方法は、実行ファイルのパスから判別する。

| 判別結果 | 更新方法 |
|---|---|
| `$CARGO_HOME/bin` にある | `cargo install --git … --tag <tag> --locked --force` を実行する |
| Homebrew の配下にある | 何もせず、`brew upgrade` を案内する |
| それ以外（リリースのバイナリ） | 下の手順で差し替える |

- リリースのバイナリを差し替える手順：
  1. `curl`（https のみ、TLS 1.2 以上）で tarball と `SHA256SUMS` を取得する。
  2. 本体内で SHA-256 を照合する。
  3. `gh attestation verify --repo … --signer-workflow …/release.yml --source-ref refs/tags/<tag> --deny-self-hosted-runners` で、ビルド元を検証する。
  4. 展開した新しいバイナリの `--version` を確認する。
  5. 同じディレクトリに置いてから rename で一気に差し替える。
- `gh` がない場合は更新しない。同じサーバーから取った checksum だけでは、本物であることを証明できないため。
- タグは `vX.Y.Z` の形だけを受け付ける。URL やコマンドの引数に入るので、入力を厳しく制限する。
- 作業用の一時ディレクトリ（0700）には公開物しか置かず、終わったら消す。平文を一時ファイルにしない原則は保たれる。
- オプション：`--check`（確認だけ）、`--version vX.Y.Z`（バージョンを指定）、`--force`（入れ直す）、`-y`（確認なしで実行）。

## 4. 設定

`$XDG_CONFIG_HOME/gpg-vault-tui/config.toml`。`XDG_CONFIG_HOME` が未設定なら `~/.config` を使う（macOS でも同じ）。ファイルがなくても既定値で動く。

```toml
[ui]
animation = "full"     # full | none
speed     = 1.0        # アニメ速度倍率（0.1〜10）
accent    = "#6d4aff"
mono      = false
glyphs    = "kana"     # kana | ascii
auto_mode = true       # PGPブロックの自動判定
tick_rate_ms = 50

[gpg]
binary            = "gpg"
sign              = false   # 暗号化時に既定で署名するか
local_user        = ""      # 署名鍵。空なら gpg の既定
default_recipient = ""      # 空なら初回に鍵ピッカー
encrypt_to_self   = false
pinentry          = "agent" # agent | loopback

[clipboard]
clear_after_sec = 30        # 平文をコピーしたとき N 秒後に消す。0 で無効
```

CLI 引数のほうが優先される。指定できる引数は `--config <path> --animation <full|none> --speed <f> --accent <hex> --mono --glyphs <kana|ascii> --auto-mode <on|off> --tick-rate <ms> --seed <u64> --gpg <path> --pinentry <agent|loopback>`。

## 5. クリップボード

- 次の順に探し、最初に見つかったもので `stdin` からコピーする。
  1. `wl-copy --type text/plain;charset=utf-8`（`WAYLAND_DISPLAY` があるとき。型を指定しないと wl-copy が中身から `application/pgp-encrypted` などと推測し、テキストとして貼り付けられなくなる）
  2. `xclip -selection clipboard` / `xsel -ib`（`DISPLAY` があるとき）
  3. `pbcopy`（macOS）
- 上のどれも使えなければ **OSC 52** のエスケープシーケンスで端末に送る。SSH 越しでも動く。
- OSC 52 は、端末が受け取ったかどうかを確かめられない（対応していない端末は黙って捨てる）。そのため「コピーした」とは表示しない。
  - `VTE_VERSION` がある（GNOME Terminal・Ptyxis など VTE 系で、SSH 越しでない）とき：VTE は OSC 52 を無視するので、`✖ not copied: this terminal ignores OSC 52 — install wl-clipboard` とエラー表示する。
  - それ以外：`sent via OSC 52 (unconfirmed) — if paste fails, install …` と警告表示する。
  - 入れるべきパッケージ名（`wl-clipboard` / `xclip`）は `WAYLAND_DISPLAY` / `DISPLAY` から決める。
- 平文をコピーしたときは `⚠ plaintext copied — clears in 30s` と表示し、`clipboard.clear_after_sec` 秒後にクリップボードを空にする。時間内に終了した場合も、終了時に空にする。ciphertext（armored）をコピーしたときは消さない。

## 6. 保持データとセキュリティ

| 項目 | 方針 |
|---|---|
| 入力・結果・パスフレーズ | メモリ上だけに置く。主要なバッファは `zeroize` で、消去時・上書き時・終了時にゼロ埋めする。描画用に作る中間文字列や端末側のバッファまでは消せない（best effort。README に明記する） |
| スクロールバック | alternate screen を使うので、終了後に端末の履歴に残らない |
| コアダンプ / ptrace | 起動時に `RLIMIT_CORE=0` にする。Linux では `PR_SET_DUMPABLE=0` も設定する |
| swap | 抑止しない（README で言及する） |
| 履歴・ログ | 持たない。gpg のエラーメッセージを画面に出すだけ |
| ネットワーク | アプリ自体は通信しない。gpg の自動鍵取得も止める（§3.1） |
| 入力サイズ | テキストは 1 MiB、ファイル（§2.5）は 16 MiB を上限とする |
| ディスクへの書き込み | `:w`（§2.5）で明示したときだけ。モード 0600、上書きは `!` のときだけ |
| ヤンクのレジスタ・取り消し履歴 | アプリ内のメモリだけに置き、zeroize する。OS のクリップボードには出さない。`Ctrl+K` と終了時に消す（§2.1） |

## 7. テスト方針

- GPG まわり（暗号化・復号・ステータス解析・鍵一覧）は UI から分離する。テストは、一時的な `GNUPGHOME` に鍵を生成して行う統合テストで書く。
  - 一時パスは `/tmp` 直下の短い名前にする。gpg-agent のソケットパスに長さの上限があるため。
  - `gpg` がない環境ではスキップする。
- 統合テストで確認するケース：往復（暗号化 → 復号）、wrong key、corrupt、署名 good/bad、clearsign、パスフレーズ必須（error → loopback）、bad passphrase、未知の受信者、信頼度の低い受信者。
- E2E：`scripts/smoke.sh` で実バイナリを tmux 上に起動し、画面の文字列を確認する。暗号化 → 復号の往復、パスフレーズの誤入力と再入力、署名 ✔、corrupt、終了の流れを、CI で Linux と macOS の両方で回す。
- アニメは状態機械とフレーム関数の単体テストで担保する。確認するのは遷移・表示幅の保存・seed による再現性・最終フレームが結果と一致すること。**ランダムグリフの見た目そのものはテストしない。**
- モードの自動判定、エディタ操作、設定の読み込みも単体テストで確認する。

## 8. マイルストーン

| フェーズ | 内容 |
|---|---|
| M0 | input → `gpg` 往復 → 表示。アニメなし |
| M1 | 暗号化アニメ（崩し＋タイプライター）、鍵ピッカー、クリップボード |
| M2 | 復号アニメ（反転＋検証 ✔）、PGP ブロックの自動判別、`--mono` |

v0.1.0 では M0〜M2 をまとめて実装する。

## 改訂履歴

- v0.1：ドラフト（仮称 pgp-vault-tui）からの変更点
  - 名称を gpg-vault-tui にした
  - INPUT とキー操作の衝突を避けるため、INSERT / NORMAL の 2 モードにした
  - pinentry と TUI が画面を取り合う問題への対応を決めた（§3.3）
  - クリップボードの記述の矛盾（外部コマンド ⇔ arboard）を外部コマンド＋OSC 52 に統一した
  - 未定義だった `redo` を削り、`▮▮▮▯` をアニメ進捗にした
  - OUTPUT → INPUT（`o`）、署名切替（`s`）、`encrypt_to_self`、`local_user` を追加した
  - 失敗の判定をステータス行に寄せ、WKD 等の自動通信を止めた
  - グリフの表示幅のルールを決め、フェードを色に依存しない形にした
  - 長文でのアニメ時間に上限を設け、キーで飛ばせるようにした
  - 設定の `animation` の値を `full|none` に変えた。`auto_mode` を設定にも追加した
  - clipboard の自動クリア、コアダンプ抑止、入力サイズの上限を追加した
- v0.2：INPUT を vim の標準的な操作で編集できるようにした（§2.1）。それと重なるアプリ操作（`k s y o ! ? q`）は `Space` + キーと `:` コマンドに移した
- v0.3：写真・ファイルを暗号化・復号できるようにした（§2.5）。`:e <file>`、`Space p`、`:w <file>`、ブロック文字のプレビュー。ディスクへの書き込みは `:w` で明示した時だけ行う
