//! Application state and input handling (no terminal I/O here).

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use zeroize::{Zeroize, Zeroizing};

use crate::anim::{Anim, Kind, Phase, Timing};
use crate::clipboard::{self, Backend};
use crate::config::{Animation, Config, PinentryMode};
use crate::detect::{self, Mode};
use crate::editor::Editor;
use crate::gpg::{self, EncryptRequest, Failure, Gpg, GpgError, Key, Pinentry, SigStatus};
use crate::photo::{self, Attachment, FileKind};
use crate::picker::{Picker, PickerResult};
use crate::secret::SecretChars;
use crate::vim::{self, Vim};

pub use crate::vim::Mode as InputMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub spec: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct Flash {
    pub text: String,
    pub level: Level,
    pub until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    Empty,
    Ciphertext,
    Plaintext,
}

pub struct Output {
    pub text: SecretChars,
    pub kind: OutputKind,
    pub sig: SigStatus,
    pub failure: Option<Failure>,
    pub messages: Vec<String>,
    /// Decrypted plaintext that is not text (a photo or other file).
    /// `text` then holds its one-line label, for the animation.
    pub file: Option<Attachment>,
}

impl Output {
    fn empty() -> Self {
        Self {
            text: SecretChars::new(),
            kind: OutputKind::Empty,
            sig: SigStatus::None,
            failure: None,
            messages: Vec::new(),
            file: None,
        }
    }
}

pub struct PassModal {
    pub input: Zeroizing<String>,
    pub error: Option<String>,
    pub attempt: u8,
    /// Submitted and waiting for gpg; further input is ignored.
    pub pending: bool,
}

pub enum Overlay {
    None,
    Help,
    Picker { picker: Picker, run_after: bool },
    Passphrase(PassModal),
}

/// Work that needs the real terminal (TUI suspended).
pub enum Suspend {
    Shell,
    GpgTty,
}

/// What a running gpg job is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Probe,
    Agent,
    Loopback,
}

enum JobResult {
    Encrypted(Result<gpg::Encrypted, GpgError>),
    Decrypted(Result<gpg::Decrypted, GpgError>),
}

struct Job {
    kind: Kind,
    input: Zeroizing<Vec<u8>>,
    recipients: Vec<String>,
    sign: bool,
    local_user: String,
    filename: Option<String>,
}

impl Job {
    fn execute(self, gpg: &Gpg, pin: &Pinentry) -> JobResult {
        match self.kind {
            Kind::Encrypt => JobResult::Encrypted(gpg.encrypt(
                EncryptRequest {
                    plaintext: self.input,
                    recipients: &self.recipients,
                    sign: self.sign,
                    local_user: Some(&self.local_user),
                    filename: self.filename.as_deref(),
                },
                pin,
            )),
            Kind::Decrypt => JobResult::Decrypted(gpg.decrypt(self.input, pin)),
        }
    }
}

struct WorkerMsg {
    run: u64,
    stage: Stage,
    result: JobResult,
}

pub const MAX_PASSPHRASE_TRIES: u8 = 3;

const MSG_FILE_IN_INPUT: &str = "a file is in INPUT — Ctrl+K removes it";

pub struct App {
    pub cfg: Config,
    pub gpg: Gpg,
    pub editor: Editor,
    /// A file (photo) in INPUT, in place of the editor text.
    pub attachment: Option<Attachment>,
    /// Vim state of the INPUT pane (mode, register, undo history).
    pub vim: Vim,
    pub mode: Mode,
    pub mode_override: bool,
    pub recipients: Vec<Recipient>,
    pub sign: bool,
    pub keys: Vec<Key>,
    pub anim: Anim,
    /// Snapshot of the input being scrambled in phase 1.
    pub source: SecretChars,
    pub output: Output,
    pub output_scroll: usize,
    pub input_scroll: usize,
    pub overlay: Overlay,
    pub flash: Option<Flash>,
    pub waiting_pinentry: bool,
    pub should_quit: bool,
    pub suspend: Option<Suspend>,
    /// vim-style `:` command line (NORMAL mode), while it is open.
    pub cmdline: Option<String>,
    /// First `Z` of `ZZ` / `ZQ` was pressed.
    pending_z: bool,
    /// `Space` was pressed in NORMAL mode: the next key is an app action.
    pub pending_leader: bool,
    clipboard: Backend,
    clipboard_clear_at: Option<Instant>,
    job_kind: Option<Kind>,
    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,
}

fn gui_session() -> bool {
    cfg!(target_os = "macos")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// Name of the controlling terminal (for `GPG_TTY`).
pub fn tty_name() -> Option<String> {
    // SAFETY: ttyname returns a pointer to static storage or NULL.
    unsafe {
        let p = libc::ttyname(0);
        if p.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

impl App {
    pub fn new(cfg: Config, gpg: Gpg) -> Self {
        let (tx, rx) = mpsc::channel();
        let timing = Timing {
            tick_ms: cfg.ui.tick_rate_ms,
            speed: cfg.ui.speed,
            enabled: cfg.ui.animation == Animation::Full,
        };
        let mut app = Self {
            anim: Anim::new(cfg.seed, timing),
            sign: cfg.gpg.sign,
            gpg,
            editor: Editor::new(),
            attachment: None,
            vim: Vim::new(),
            mode: Mode::Encrypt,
            mode_override: false,
            recipients: Vec::new(),
            keys: Vec::new(),
            source: SecretChars::new(),
            output: Output::empty(),
            output_scroll: 0,
            input_scroll: 0,
            overlay: Overlay::None,
            flash: None,
            waiting_pinentry: false,
            should_quit: false,
            suspend: None,
            cmdline: None,
            pending_z: false,
            pending_leader: false,
            clipboard: clipboard::detect(),
            clipboard_clear_at: None,
            job_kind: None,
            tx,
            rx,
            cfg,
        };
        app.reload_keys();
        app.apply_default_recipient();
        app
    }

    pub fn reload_keys(&mut self) {
        match self.gpg.list_keys() {
            Ok(k) => self.keys = k,
            Err(e) => self.flash(format!("cannot list keys: {e}"), Level::Error),
        }
    }

    fn apply_default_recipient(&mut self) {
        let spec = self.cfg.gpg.default_recipient.trim().to_string();
        if spec.is_empty() {
            return;
        }
        self.recipients = vec![match gpg::keys::resolve(&self.keys, &spec) {
            Some(k) => Recipient {
                spec: k.fpr.clone(),
                label: k.uid.clone(),
            },
            None => Recipient {
                label: spec.clone(),
                spec,
            },
        }];
    }

    pub fn flash(&mut self, text: impl Into<String>, level: Level) {
        self.flash_for(text, level, 4);
    }

    fn flash_for(&mut self, text: impl Into<String>, level: Level, secs: u64) {
        self.flash = Some(Flash {
            text: text.into(),
            level,
            until: Instant::now() + Duration::from_secs(secs),
        });
    }

    pub fn clipboard_name(&self) -> String {
        self.clipboard.name()
    }

    // ---------------------------------------------------------------- events

    pub fn on_tick(&mut self) {
        self.anim.on_tick();
        self.after_anim_change();
        if self
            .flash
            .as_ref()
            .is_some_and(|f| Instant::now() >= f.until)
        {
            self.flash = None;
        }
        if self.clipboard_clear_at.is_some_and(|t| Instant::now() >= t) {
            self.clear_clipboard();
            self.flash("clipboard cleared", Level::Info);
        }
    }

    fn after_anim_change(&mut self) {
        // Phase 1 is over: the scrambled input snapshot is no longer needed.
        if !matches!(self.anim.phase, Phase::Scrambling { .. }) && !self.source.is_empty() {
            self.source.clear();
        }
    }

    pub fn drain_worker(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            if msg.run == self.anim.run {
                self.on_result(msg.stage, msg.result);
            }
        }
    }

    pub fn handle_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            Event::Paste(mut s) => {
                self.on_paste(&s);
                s.zeroize();
            }
            _ => {}
        }
    }

    fn on_paste(&mut self, s: &str) {
        match &mut self.overlay {
            Overlay::Passphrase(m) => {
                m.input.push_str(s.trim_end_matches(['\r', '\n']));
                return;
            }
            Overlay::Picker { picker, .. } => {
                s.chars()
                    .filter(|c| !c.is_control())
                    .for_each(|c| picker.type_char(c));
                return;
            }
            Overlay::Help => self.overlay = Overlay::None,
            Overlay::None => {}
        }
        if self.anim.is_busy() {
            return;
        }
        if self.attachment.is_some() {
            self.flash(MSG_FILE_IN_INPUT, Level::Warn);
            return;
        }
        self.vim.enter_insert(&self.editor);
        if !self.editor.insert_str(s) {
            self.flash("input truncated at 1 MiB", Level::Warn);
        }
        self.on_input_changed();
    }

    fn on_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        match self.overlay {
            Overlay::Help => {
                self.overlay = Overlay::None;
                return;
            }
            Overlay::Picker { .. } => return self.on_picker_key(k),
            Overlay::Passphrase(_) => return self.on_pass_key(k),
            Overlay::None => {}
        }
        // Ctrl+K always clears, even mid-animation. A running gpg job is not
        // killed; its result is discarded (run number bumped) and zeroized.
        if ctrl && k.code == KeyCode::Char('k') {
            self.clear_all();
            return;
        }
        // Any other key during the animation skips to the end.
        if self.anim.is_busy() {
            self.anim.skip();
            self.after_anim_change();
            return;
        }
        if self.cmdline.is_some() {
            return self.on_cmdline_key(k);
        }
        if ctrl && k.code == KeyCode::Char('s') {
            self.run();
            return;
        }
        self.on_editor_key(k);
    }

    pub fn input_mode(&self) -> InputMode {
        self.vim.mode
    }

    /// Keys for the INPUT pane: Vim first; in NORMAL mode, keys Vim leaves
    /// alone are app actions.
    fn on_editor_key(&mut self, k: KeyEvent) {
        if std::mem::take(&mut self.pending_leader) {
            return self.on_leader_key(k);
        }
        if std::mem::take(&mut self.pending_z) {
            match k.code {
                KeyCode::Char('Z') => return self.write_quit(),
                KeyCode::Char('Q') => {
                    self.should_quit = true;
                    return;
                }
                _ => {} // not ZZ/ZQ: handle the key normally
            }
        }
        if self.attachment.is_some() {
            // No text to edit: only the app keys of NORMAL mode apply.
            match k.code {
                KeyCode::Esc => {}
                KeyCode::Char(':' | ' ' | 'Z')
                | KeyCode::Enter
                | KeyCode::Tab
                | KeyCode::BackTab
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::F(1) => self.on_app_key(k),
                _ => self.flash(MSG_FILE_IN_INPUT, Level::Warn),
            }
            return;
        }
        let out = self.vim.handle(&mut self.editor, k);
        if let Some(m) = out.message {
            let level = if m == vim::MSG_LIMIT {
                Level::Warn
            } else {
                Level::Info
            };
            self.flash(m, level);
        }
        if out.changed {
            self.on_input_changed();
        }
        if !out.handled && self.vim.mode == InputMode::Normal {
            self.on_app_key(k);
        }
    }

    /// NORMAL-mode keys that Vim doesn't use.
    fn on_app_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char(':') => self.cmdline = Some(String::new()),
            KeyCode::Char('Z') => self.pending_z = true,
            KeyCode::Char(' ') => self.pending_leader = true,
            KeyCode::Enter => self.run(),
            KeyCode::Tab | KeyCode::BackTab => self.toggle_mode(),
            KeyCode::PageUp => self.output_scroll = self.output_scroll.saturating_sub(10),
            KeyCode::PageDown => self.output_scroll += 10,
            KeyCode::F(1) => self.overlay = Overlay::Help,
            _ => {}
        }
    }

    /// `Space` + key.
    fn on_leader_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('k') => self.open_picker(false),
            KeyCode::Char('s') => self.toggle_sign(),
            KeyCode::Char('y') => {
                self.copy_output();
            }
            KeyCode::Char('o') => self.output_to_input(),
            KeyCode::Char('p') => self.paste_image(),
            KeyCode::Char('m') => self.toggle_mode(),
            KeyCode::Char('j') => self.output_scroll += 1,
            KeyCode::Char('J') => self.output_scroll += 10,
            KeyCode::Char('K') => self.output_scroll = self.output_scroll.saturating_sub(10),
            KeyCode::Char('g') => self.output_scroll = 0,
            KeyCode::Char('?') => self.overlay = Overlay::Help,
            KeyCode::Char('!') => self.suspend = Some(Suspend::Shell),
            KeyCode::Esc => {}
            KeyCode::Char(c) => self.flash(
                format!("<Space>{c} is not mapped (<Space>? for help)"),
                Level::Warn,
            ),
            _ => {}
        }
    }

    fn toggle_mode(&mut self) {
        self.mode = self.mode.toggled();
        self.mode_override = true;
    }

    fn toggle_sign(&mut self) {
        self.sign = !self.sign;
        self.flash(
            if self.sign {
                "signing: on"
            } else {
                "signing: off"
            },
            Level::Info,
        );
    }

    fn on_input_changed(&mut self) {
        if self.editor.is_empty() {
            self.mode_override = false;
        }
        if self.cfg.ui.auto_mode && !self.mode_override {
            let text = self.editor.text();
            self.mode = detect::auto_mode(&text);
        }
    }

    fn clear_all(&mut self) {
        self.cmdline = None;
        self.pending_z = false;
        self.editor.clear();
        self.attachment = None;
        self.output = Output::empty();
        self.anim.cancel();
        self.job_kind = None;
        self.waiting_pinentry = false;
        self.source.clear();
        self.mode_override = false;
        self.mode = Mode::Encrypt;
        self.output_scroll = 0;
        self.input_scroll = 0;
        self.pending_leader = false;
        // Also wipes the yank register and undo history (they hold input text).
        self.vim.reset();
        self.flash("cleared", Level::Info);
    }

    fn output_to_input(&mut self) {
        if self.output.kind == OutputKind::Empty || self.output.text.is_empty() {
            self.flash("nothing in OUTPUT", Level::Warn);
            return;
        }
        if let Some(file) = self.output.file.take() {
            self.attach(file);
            return;
        }
        let text = self.output.text.to_string();
        if text.len() > crate::editor::MAX_INPUT_BYTES {
            // Too big for the editor (a photo's ciphertext): keep it as a file.
            let bytes = Zeroizing::new(text.as_bytes().to_vec());
            self.attach(Attachment::new("message.asc", bytes));
            return;
        }
        // The ciphertext of a photo replaces the photo.
        self.attachment = None;
        self.vim.checkpoint(&self.editor);
        self.editor.set_text(&text);
        self.editor.move_to_start();
        self.input_scroll = 0;
        self.output = Output::empty();
        self.anim.reset();
        self.mode_override = false;
        self.output_scroll = 0;
        self.on_input_changed();
        self.flash(
            format!("output → input ({})", self.mode.label()),
            Level::Info,
        );
    }

    // ------------------------------------------------------------ clipboard

    fn has_result(&self) -> bool {
        self.output.kind != OutputKind::Empty && matches!(self.anim.phase, Phase::Done)
    }

    /// Copy OUTPUT to the clipboard. Returns true if something was copied.
    fn copy_output(&mut self) -> bool {
        if !self.has_result() {
            self.flash("nothing to copy", Level::Warn);
            return false;
        }
        if let Some(f) = &self.output.file {
            let msg = format!("OUTPUT is a file — :w saves it as {}", f.name);
            self.flash(msg, Level::Warn);
            return false;
        }
        let text = self.output.text.to_string();
        match clipboard::copy(&self.clipboard, text.as_bytes()) {
            Ok(()) if self.clipboard == Backend::Osc52 => {
                // The terminal may have dropped it; never claim success.
                let (msg, failed) = clipboard::osc52_message(clipboard::real_env);
                let secs = self.cfg.clipboard.clear_after_sec;
                if !failed && self.output.kind == OutputKind::Plaintext && secs > 0 {
                    self.clipboard_clear_at = Some(Instant::now() + Duration::from_secs(secs));
                }
                let level = if failed { Level::Error } else { Level::Warn };
                self.flash_for(msg, level, 8);
                // :wq must not quit when the copy surely went nowhere.
                !failed
            }
            Ok(()) => {
                let secs = self.cfg.clipboard.clear_after_sec;
                if self.output.kind == OutputKind::Plaintext && secs > 0 {
                    self.clipboard_clear_at = Some(Instant::now() + Duration::from_secs(secs));
                    self.flash(
                        format!("⚠ plaintext copied — clears in {secs}s"),
                        Level::Warn,
                    );
                } else if self.output.kind == OutputKind::Plaintext {
                    self.flash("⚠ plaintext copied to clipboard", Level::Warn);
                } else {
                    self.flash(format!("copied via {}", self.clipboard.name()), Level::Info);
                }
                true
            }
            Err(e) => {
                self.flash(format!("copy failed: {e}"), Level::Error);
                false
            }
        }
    }

    // ----------------------------------------------------- vim command line

    fn on_cmdline_key(&mut self, k: KeyEvent) {
        let Some(line) = self.cmdline.as_mut() else {
            return;
        };
        match k.code {
            KeyCode::Esc => self.cmdline = None,
            KeyCode::Enter => {
                let cmd = self.cmdline.take().unwrap_or_default();
                self.run_command(&cmd);
            }
            KeyCode::Backspace => {
                if line.pop().is_none() {
                    self.cmdline = None;
                }
            }
            KeyCode::Char(c) => line.push(c),
            _ => {}
        }
    }

    /// Execute a `:` command. `:w` copies OUTPUT to the clipboard; only
    /// `:w <file>` (or `:w` on a decrypted file) writes to disk.
    pub fn run_command(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        if let Some((name, arg)) = cmd.split_once(char::is_whitespace) {
            let arg = arg.trim();
            match name {
                "w" | "w!" | "write" | "write!" => {
                    self.save_output(Some(arg), name.ends_with('!'));
                }
                "e" | "e!" | "edit" | "edit!" => self.open_file(arg),
                _ => self.flash(format!("E492: Not an editor command: {cmd}"), Level::Error),
            }
            return;
        }
        match cmd {
            "" => {}
            "w" | "w!" | "write" | "write!" if self.output.file.is_some() => {
                self.save_output(None, cmd.ends_with('!'));
            }
            "e" | "e!" | "edit" | "edit!" => {
                self.flash("E32: No file name — :e <file>", Level::Error)
            }
            "q" | "q!" | "quit" | "quit!" | "qa" | "qa!" | "qall" | "qall!" => {
                self.should_quit = true
            }
            "w" | "w!" | "write" => {
                self.copy_output();
            }
            "wq" | "wq!" | "x" | "x!" | "xit" | "exit" | "wqa" | "xa" => self.write_quit(),
            "run" => self.run(),
            "recipients" | "rec" => self.open_picker(false),
            "sign" => self.toggle_sign(),
            "copy" => {
                self.copy_output();
            }
            "reuse" => self.output_to_input(),
            "mode" => self.toggle_mode(),
            "h" | "help" => self.overlay = Overlay::Help,
            "sh" | "shell" => self.suspend = Some(Suspend::Shell),
            "u" | "undo" => self.on_editor_key(KeyEvent::from(KeyCode::Char('u'))),
            "red" | "redo" => {
                self.on_editor_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
            }
            other => self.flash(
                format!("E492: Not an editor command: {other}"),
                Level::Error,
            ),
        }
    }

    /// `:wq` / `:x` / `ZZ`: copy OUTPUT (if any), then quit.
    fn write_quit(&mut self) {
        if !self.has_result() {
            self.should_quit = true;
            return;
        }
        if self.output.file.is_some() {
            if self.save_output(None, false) {
                self.should_quit = true;
            }
            return;
        }
        if self.output.kind == OutputKind::Plaintext && self.cfg.clipboard.clear_after_sec > 0 {
            // Copied plaintext is wiped from the clipboard on exit, so :wq
            // would copy and immediately erase it.
            self.flash(
                "plaintext is wiped from the clipboard on exit — :w to copy, then :q",
                Level::Error,
            );
            return;
        }
        if self.copy_output() {
            self.should_quit = true;
        }
    }

    // ----------------------------------------------------------------- files

    /// Put a file into INPUT, replacing any text there.
    fn attach(&mut self, file: Attachment) {
        if self.anim.is_busy() {
            return;
        }
        self.editor.clear();
        self.vim.reset();
        // `reset` starts in INSERT; there is nothing to type into.
        self.vim
            .handle(&mut self.editor, KeyEvent::from(KeyCode::Esc));
        self.input_scroll = 0;
        self.output = Output::empty();
        self.output_scroll = 0;
        self.anim.reset();
        self.mode_override = false;
        self.mode = if matches!(file.kind, FileKind::PgpBinary | FileKind::PgpArmored) {
            Mode::Decrypt
        } else {
            Mode::Encrypt
        };
        self.flash(file.label(), Level::Info);
        self.attachment = Some(file);
    }

    /// `:e <file>`: text files go into the editor, anything else (photos,
    /// binary `.gpg` messages) is attached as a file.
    pub fn open_file(&mut self, arg: &str) {
        if self.anim.is_busy() {
            return;
        }
        let path = photo::expand_path(arg);
        let bytes = match photo::read_file(&path) {
            Ok(b) => b,
            Err(e) => {
                self.flash(format!("cannot open {arg}: {e}"), Level::Error);
                return;
            }
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fits_editor = matches!(photo::sniff(&bytes), FileKind::Other | FileKind::PgpArmored)
            && bytes.len() <= crate::editor::MAX_INPUT_BYTES
            && !bytes.contains(&0);
        let text = fits_editor
            .then(|| std::str::from_utf8(&bytes).ok())
            .flatten();
        let Some(text) = text else {
            self.attach(Attachment::new(&name, bytes));
            return;
        };
        self.attachment = None;
        self.vim.checkpoint(&self.editor);
        self.editor.set_text(text);
        self.editor.move_to_start();
        self.input_scroll = 0;
        self.output = Output::empty();
        self.output_scroll = 0;
        self.anim.reset();
        self.mode_override = false;
        self.on_input_changed();
        self.flash(
            format!(
                "{name}: {} ({})",
                photo::human_size(bytes.len()),
                self.mode.label()
            ),
            Level::Info,
        );
    }

    /// `Space p`: attach the image on the system clipboard.
    fn paste_image(&mut self) {
        if self.anim.is_busy() {
            return;
        }
        match clipboard::paste_image() {
            Ok((bytes, ext)) => self.attach(Attachment::new(&format!("pasted.{ext}"), bytes)),
            Err(e) => self.flash_for(e, Level::Error, 6),
        }
    }

    /// Write OUTPUT to `path` (or, for a decrypted file, to its own name in
    /// the current directory). Returns true if it was written.
    fn save_output(&mut self, path: Option<&str>, overwrite: bool) -> bool {
        if !self.has_result() {
            self.flash("nothing to write", Level::Warn);
            return false;
        }
        let path = match (path, &self.output.file) {
            (Some(p), _) => photo::expand_path(p),
            (None, Some(f)) => std::path::PathBuf::from(&f.name),
            (None, None) => return false,
        };
        let text;
        let bytes: &[u8] = match &self.output.file {
            Some(f) => &f.bytes,
            None => {
                text = self.output.text.to_string();
                text.as_bytes()
            }
        };
        let size = photo::human_size(bytes.len());
        let shown = path.display().to_string();
        match photo::write_file(&path, bytes, overwrite) {
            Ok(()) if self.output.kind == OutputKind::Plaintext => {
                self.flash(
                    format!("⚠ plaintext written to {shown} ({size})"),
                    Level::Warn,
                );
                true
            }
            Ok(()) => {
                self.flash(format!("wrote {shown} ({size})"), Level::Info);
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                self.flash(
                    format!("E13: {shown} exists (add ! to overwrite: :w! {shown})"),
                    Level::Error,
                );
                false
            }
            Err(e) => {
                self.flash(format!("cannot write {shown}: {e}"), Level::Error);
                false
            }
        }
    }

    pub fn clear_clipboard(&mut self) {
        if self.clipboard_clear_at.take().is_some() {
            let _ = clipboard::clear(&self.clipboard);
        }
    }

    // --------------------------------------------------------------- picker

    fn open_picker(&mut self, run_after: bool) {
        self.reload_keys();
        let picker = Picker::new(&self.keys, !self.recipients.is_empty());
        if picker.keys.is_empty() {
            self.flash(
                "no encryption keys in keyring — import one from :sh",
                Level::Error,
            );
            return;
        }
        self.overlay = Overlay::Picker { picker, run_after };
    }

    fn on_picker_key(&mut self, k: KeyEvent) {
        let Overlay::Picker { picker, run_after } = &mut self.overlay else {
            return;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let result = match k.code {
            KeyCode::Esc => PickerResult::Cancel,
            KeyCode::Enter => picker.confirm(),
            KeyCode::Up => {
                picker.up();
                PickerResult::Pending
            }
            KeyCode::Down => {
                picker.down();
                PickerResult::Pending
            }
            KeyCode::Char('p') if ctrl => {
                picker.up();
                PickerResult::Pending
            }
            KeyCode::Char('n') if ctrl => {
                picker.down();
                PickerResult::Pending
            }
            KeyCode::Char(' ') => {
                picker.toggle();
                PickerResult::Pending
            }
            KeyCode::Backspace => {
                picker.backspace();
                PickerResult::Pending
            }
            KeyCode::Char(c) if !ctrl => {
                picker.type_char(c);
                PickerResult::Pending
            }
            _ => PickerResult::Pending,
        };
        let run_after = *run_after;
        match result {
            PickerResult::Pending => {}
            PickerResult::Cancel => self.overlay = Overlay::None,
            PickerResult::Confirm(keys) => {
                self.recipients = keys
                    .into_iter()
                    .map(|k| Recipient {
                        spec: k.fpr,
                        label: k.uid,
                    })
                    .collect();
                self.overlay = Overlay::None;
                if run_after {
                    self.run();
                }
            }
        }
    }

    // ------------------------------------------------------------ passphrase

    fn on_pass_key(&mut self, k: KeyEvent) {
        let Overlay::Passphrase(m) = &mut self.overlay else {
            return;
        };
        if m.pending {
            return;
        }
        match k.code {
            KeyCode::Esc => {
                self.overlay = Overlay::None;
                self.finish_failure(GpgError {
                    failure: Failure::Cancelled,
                    messages: Vec::new(),
                });
            }
            KeyCode::Enter => {
                let pass = std::mem::take(&mut m.input);
                m.pending = true;
                self.spawn_job(Stage::Loopback, Pinentry::Loopback(pass));
            }
            KeyCode::Backspace => {
                m.input.pop();
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => m.input.push(c),
            _ => {}
        }
    }

    // ------------------------------------------------------------------ run

    pub fn run(&mut self) {
        if self.anim.is_busy() {
            return;
        }
        if self.editor.is_empty() && self.attachment.is_none() {
            self.flash("INPUT is empty", Level::Warn);
            return;
        }
        let kind = match self.mode {
            Mode::Encrypt => {
                if self.attachment.is_none()
                    && let Some(a) =
                        detect::detect(&self.editor.text()).filter(|a| a.mode().is_none())
                    && !self.mode_override
                {
                    self.flash(
                        format!("{}: not supported — use ! for gpg", a.describe()),
                        Level::Warn,
                    );
                    return;
                }
                if self.recipients.is_empty() {
                    self.open_picker(true);
                    return;
                }
                Kind::Encrypt
            }
            Mode::Decrypt => Kind::Decrypt,
        };
        self.source = match &self.attachment {
            Some(a) => SecretChars::from_text(&a.label()),
            None => SecretChars::from_text(&self.editor.text()),
        };
        self.output = Output::empty();
        self.output_scroll = 0;
        self.waiting_pinentry = false;
        self.job_kind = Some(kind);
        self.anim.start(kind);
        self.spawn_job(Stage::Probe, Pinentry::Error);
    }

    fn self_key(&self) -> Option<String> {
        let lu = self.cfg.gpg.local_user.trim();
        if !lu.is_empty() {
            return Some(
                gpg::keys::resolve(&self.keys, lu).map_or(lu.to_string(), |k| k.fpr.clone()),
            );
        }
        self.keys
            .iter()
            .find(|k| k.has_secret && k.usable())
            .map(|k| k.fpr.clone())
    }

    fn job(&self) -> Option<Job> {
        let kind = self.job_kind?;
        let mut recipients: Vec<String> = self.recipients.iter().map(|r| r.spec.clone()).collect();
        if self.cfg.gpg.encrypt_to_self
            && let Some(me) = self.self_key()
            && !recipients.contains(&me)
        {
            recipients.push(me);
        }
        let (input, filename) = match &self.attachment {
            Some(a) => (Zeroizing::new(a.bytes.to_vec()), Some(a.name.clone())),
            None => (Zeroizing::new(self.editor.text().as_bytes().to_vec()), None),
        };
        Some(Job {
            kind,
            input,
            recipients,
            sign: self.sign,
            local_user: self.cfg.gpg.local_user.clone(),
            filename,
        })
    }

    fn spawn_job(&mut self, stage: Stage, pin: Pinentry) {
        let Some(job) = self.job() else { return };
        let gpg = self.gpg.clone();
        let tx = self.tx.clone();
        let run = self.anim.run;
        thread::spawn(move || {
            let result = job.execute(&gpg, &pin);
            let _ = tx.send(WorkerMsg { run, stage, result });
        });
    }

    /// Run the pending tty-pinentry job synchronously (terminal is suspended).
    pub fn run_tty_job(&mut self) {
        let Some(job) = self.job() else { return };
        let result = job.execute(&self.gpg, &Pinentry::Agent { tty: tty_name() });
        self.on_result(Stage::Agent, result);
    }

    fn on_result(&mut self, stage: Stage, result: JobResult) {
        let err = match result {
            JobResult::Encrypted(Ok(e)) => {
                self.output.text = SecretChars::from_text(&e.armored);
                self.output.kind = OutputKind::Ciphertext;
                self.output.messages = e.messages;
                return self.finish_success();
            }
            JobResult::Decrypted(Ok(d)) => {
                match d.binary {
                    Some(bytes) => {
                        let file = Attachment::new(d.filename.as_deref().unwrap_or(""), bytes);
                        self.output.text = SecretChars::from_text(&file.label());
                        self.output.file = Some(file);
                    }
                    None => self.output.text = SecretChars::from_text(&d.plaintext),
                }
                self.output.kind = OutputKind::Plaintext;
                self.output.sig = d.sig;
                self.output.messages = d.messages;
                return self.finish_success();
            }
            JobResult::Encrypted(Err(e)) | JobResult::Decrypted(Err(e)) => e,
        };
        match (&err.failure, stage) {
            (Failure::NeedPassphrase, Stage::Probe) => match self.cfg.gpg.pinentry {
                PinentryMode::Loopback => {
                    self.overlay = Overlay::Passphrase(PassModal {
                        input: Zeroizing::new(String::new()),
                        error: None,
                        attempt: 1,
                        pending: false,
                    });
                }
                PinentryMode::Agent if gui_session() => {
                    self.waiting_pinentry = true;
                    self.spawn_job(Stage::Agent, Pinentry::Agent { tty: None });
                }
                PinentryMode::Agent => self.suspend = Some(Suspend::GpgTty),
            },
            (Failure::BadPassphrase, Stage::Loopback) => {
                let attempt = match &self.overlay {
                    Overlay::Passphrase(m) => m.attempt,
                    _ => 1,
                };
                if attempt < MAX_PASSPHRASE_TRIES {
                    self.overlay = Overlay::Passphrase(PassModal {
                        input: Zeroizing::new(String::new()),
                        error: Some(format!("bad passphrase ({attempt}/{MAX_PASSPHRASE_TRIES})")),
                        attempt: attempt + 1,
                        pending: false,
                    });
                } else {
                    self.overlay = Overlay::None;
                    self.finish_failure(err);
                }
            }
            _ => {
                if matches!(self.overlay, Overlay::Passphrase(_)) {
                    self.overlay = Overlay::None;
                }
                self.finish_failure(err);
            }
        }
    }

    fn finish_success(&mut self) {
        if matches!(self.overlay, Overlay::Passphrase(_)) {
            self.overlay = Overlay::None;
        }
        self.waiting_pinentry = false;
        self.anim.succeed(self.output.text.len());
        self.after_anim_change();
    }

    fn finish_failure(&mut self, err: GpgError) {
        self.waiting_pinentry = false;
        self.output = Output::empty();
        self.output.failure = Some(err.failure);
        self.output.messages = err.messages;
        self.anim.fail();
        self.after_anim_change();
    }

    pub fn shutdown(&mut self) {
        self.clear_clipboard();
        self.editor.clear();
        self.attachment = None;
        self.source.clear();
        self.output = Output::empty();
        if let Overlay::Passphrase(m) = &mut self.overlay {
            m.input.zeroize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEventState;

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        })
    }

    fn ctrl(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn app() -> App {
        let mut cfg = Config::default();
        cfg.gpg.binary = "/nonexistent/gpg".into();
        let gpg = Gpg::new(&cfg.gpg.binary);
        let mut a = App::new(cfg, gpg);
        a.flash = None;
        // Never touch the real clipboard (or the test's stdout) from tests.
        // `cat` drains stdin; `true` would exit first and the write could EPIPE.
        a.clipboard = Backend::Command {
            program: "cat".into(),
            args: vec![],
            clear_args: None,
        };
        a
    }

    fn type_str(a: &mut App, s: &str) {
        for c in s.chars() {
            a.handle_event(key(KeyCode::Char(c)));
        }
    }

    fn with_result(a: &mut App, kind: OutputKind, text: &str) {
        a.output.text = SecretChars::from_text(text);
        a.output.kind = kind;
        a.anim.start(Kind::Encrypt);
        a.anim.skip();
        a.anim.succeed(text.len());
        assert_eq!(a.anim.phase, Phase::Done);
    }

    fn command(a: &mut App, cmd: &str) {
        a.handle_event(key(KeyCode::Esc));
        a.handle_event(key(KeyCode::Char(':')));
        type_str(a, cmd);
        a.handle_event(key(KeyCode::Enter));
    }

    #[test]
    fn colon_wq_typed_in_insert_mode_is_just_text() {
        let mut a = app();
        type_str(&mut a, ":wq");
        assert!(!a.should_quit);
        assert_eq!(&*a.editor.text(), ":wq");
    }

    #[test]
    fn colon_q_quits() {
        for cmd in ["q", "q!", "qa", "quit"] {
            let mut a = app();
            command(&mut a, cmd);
            assert!(a.should_quit, ":{cmd}");
        }
    }

    #[test]
    fn colon_wq_without_output_just_quits() {
        let mut a = app();
        command(&mut a, "wq");
        assert!(a.should_quit);
    }

    #[test]
    fn colon_wq_copies_ciphertext_then_quits() {
        let mut a = app();
        with_result(
            &mut a,
            OutputKind::Ciphertext,
            "-----BEGIN PGP MESSAGE-----",
        );
        command(&mut a, "x");
        assert!(a.should_quit);
        assert!(a.flash.as_ref().unwrap().text.starts_with("copied"));
    }

    #[test]
    fn colon_wq_refuses_plaintext_that_would_be_wiped() {
        let mut a = app();
        with_result(&mut a, OutputKind::Plaintext, "secret");
        command(&mut a, "wq");
        assert!(!a.should_quit);
        assert_eq!(a.flash.as_ref().unwrap().level, Level::Error);
        // :w copies it (with the usual auto-clear), :q leaves
        command(&mut a, "w");
        let f = &a.flash.as_ref().unwrap().text;
        assert!(f.contains("clears in"), "{f}");
        command(&mut a, "q");
        assert!(a.should_quit);
    }

    #[test]
    fn colon_wq_copies_plaintext_when_auto_clear_is_off() {
        let mut a = app();
        a.cfg.clipboard.clear_after_sec = 0;
        with_result(&mut a, OutputKind::Plaintext, "secret");
        command(&mut a, "wq");
        assert!(a.should_quit);
    }

    #[test]
    fn zz_and_zq() {
        let mut a = app();
        a.handle_event(key(KeyCode::Esc));
        a.handle_event(key(KeyCode::Char('Z')));
        a.handle_event(key(KeyCode::Char('Q')));
        assert!(a.should_quit);

        let mut a = app();
        a.handle_event(key(KeyCode::Esc));
        a.handle_event(key(KeyCode::Char('Z')));
        a.handle_event(key(KeyCode::Char('Z')));
        assert!(a.should_quit);

        // Z followed by another key is not a quit
        let mut a = app();
        a.handle_event(key(KeyCode::Esc));
        a.handle_event(key(KeyCode::Char('Z')));
        a.handle_event(key(KeyCode::Char('i')));
        assert!(!a.should_quit);
        assert_eq!(a.input_mode(), InputMode::Insert);
    }

    #[test]
    fn unknown_command_and_escape() {
        let mut a = app();
        command(&mut a, "foo");
        assert!(!a.should_quit);
        assert!(a.flash.as_ref().unwrap().text.starts_with("E492"));
        a.handle_event(key(KeyCode::Char(':')));
        type_str(&mut a, "q");
        a.handle_event(key(KeyCode::Esc));
        assert!(a.cmdline.is_none());
        assert!(!a.should_quit);
    }

    #[test]
    fn typing_q_in_insert_mode_does_not_quit() {
        let mut a = app();
        type_str(&mut a, "quit?");
        assert!(!a.should_quit);
        assert_eq!(&*a.editor.text(), "quit?");
        a.handle_event(key(KeyCode::Esc));
        assert_eq!(a.input_mode(), InputMode::Normal);
        // `q` is not quit in NORMAL either (Vim: macro recording, unused)
        a.handle_event(key(KeyCode::Char('q')));
        assert!(!a.should_quit);
        command(&mut a, "q");
        assert!(a.should_quit);
    }

    #[test]
    fn vim_editing_goes_through_the_app() {
        let mut a = app();
        type_str(&mut a, "hello world");
        a.handle_event(key(KeyCode::Esc));
        type_str(&mut a, "0dw");
        assert_eq!(&*a.editor.text(), "world");
        type_str(&mut a, "u");
        assert_eq!(&*a.editor.text(), "hello world");
        command(&mut a, "redo");
        assert_eq!(&*a.editor.text(), "world");
        command(&mut a, "undo");
        assert_eq!(&*a.editor.text(), "hello world");
        // yank stays in the app; Ctrl+K wipes it with the rest
        type_str(&mut a, "yy");
        a.handle_event(ctrl('k'));
        assert_eq!(a.input_mode(), InputMode::Insert);
        a.handle_event(key(KeyCode::Esc));
        type_str(&mut a, "p");
        assert!(a.editor.is_empty());
    }

    #[test]
    fn space_leader_runs_app_actions() {
        let mut a = app();
        a.handle_event(key(KeyCode::Esc));
        let sign = a.sign;
        type_str(&mut a, " s");
        assert_ne!(a.sign, sign);
        assert!(!a.pending_leader);
        // `s` alone is Vim's substitute, not signing
        type_str(&mut a, "s");
        assert_eq!(a.input_mode(), InputMode::Insert);
        a.handle_event(key(KeyCode::Esc));
        type_str(&mut a, " k");
        // no gpg in tests, so the picker reports an empty keyring
        assert!(
            a.flash
                .as_ref()
                .unwrap()
                .text
                .contains("no encryption keys")
        );
        type_str(&mut a, " z");
        assert_eq!(a.flash.as_ref().unwrap().level, Level::Warn);
        // after an operator, Space is a motion, not the leader
        type_str(&mut a, "ix");
        a.handle_event(key(KeyCode::Esc));
        type_str(&mut a, "d ");
        assert!(!a.pending_leader);
        assert!(a.editor.is_empty());
    }

    #[test]
    fn colon_commands_for_app_actions() {
        let mut a = app();
        let sign = a.sign;
        command(&mut a, "sign");
        assert_ne!(a.sign, sign);
        let mode = a.mode;
        command(&mut a, "mode");
        assert_ne!(a.mode, mode);
        command(&mut a, "help");
        assert!(matches!(a.overlay, Overlay::Help));
    }

    #[test]
    fn paste_of_pgp_block_switches_to_decrypt() {
        let mut a = app();
        assert_eq!(a.mode, Mode::Encrypt);
        a.handle_event(Event::Paste(
            "-----BEGIN PGP MESSAGE-----\n\nabc\n-----END PGP MESSAGE-----\n".into(),
        ));
        assert_eq!(a.mode, Mode::Decrypt);
    }

    #[test]
    fn manual_override_sticks_until_cleared() {
        let mut a = app();
        type_str(&mut a, "hi");
        a.handle_event(key(KeyCode::Esc));
        a.handle_event(key(KeyCode::Tab));
        assert_eq!(a.mode, Mode::Decrypt);
        a.handle_event(key(KeyCode::Char('i')));
        type_str(&mut a, " there");
        assert_eq!(a.mode, Mode::Decrypt);
        a.handle_event(ctrl('k'));
        assert!(a.editor.is_empty());
        assert_eq!(a.mode, Mode::Encrypt);
        assert!(!a.mode_override);
    }

    #[test]
    fn ctrl_k_clears_even_mid_animation() {
        let mut a = app();
        type_str(&mut a, "secret");
        a.anim.start(Kind::Encrypt);
        let run = a.anim.run;
        a.handle_event(ctrl('k'));
        assert!(a.editor.is_empty());
        assert_eq!(a.anim.phase, Phase::Idle);
        assert_ne!(a.anim.run, run, "late gpg results must be ignored");
    }

    #[test]
    fn other_keys_mid_animation_only_skip() {
        let mut a = app();
        type_str(&mut a, "x");
        a.anim.start(Kind::Encrypt);
        a.anim.succeed(1);
        a.handle_event(key(KeyCode::Char('y')));
        assert_eq!(&*a.editor.text(), "x");
        assert_eq!(a.anim.phase, Phase::Done);
    }

    #[test]
    fn auto_mode_off_keeps_encrypt() {
        let mut a = app();
        a.cfg.ui.auto_mode = false;
        a.handle_event(Event::Paste("-----BEGIN PGP MESSAGE-----\n".into()));
        assert_eq!(a.mode, Mode::Encrypt);
    }

    #[test]
    fn encrypt_without_recipients_wants_picker() {
        let mut a = app();
        type_str(&mut a, "secret");
        a.handle_event(ctrl('s'));
        // keyring is unavailable (no gpg) → flash error instead of running
        assert!(!a.anim.is_busy());
        assert!(a.flash.is_some());
    }

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbImage::from_fn(4, 2, |x, _| image::Rgb([x as u8 * 60, 0, 0]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn colon_e_attaches_a_photo_and_keys_leave_it_alone() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cat.png");
        std::fs::write(&p, tiny_png()).unwrap();
        let mut a = app();
        type_str(&mut a, "draft");
        command(&mut a, &format!("e {}", p.display()));
        let att = a.attachment.as_ref().expect("attached");
        assert_eq!(att.name, "cat.png");
        assert!(att.preview.is_some());
        assert!(a.editor.is_empty(), "the photo replaces the text");
        assert_eq!(a.mode, Mode::Encrypt);
        assert_eq!(a.input_mode(), InputMode::Normal);
        // typing or pasting does not edit (or drop) the photo
        type_str(&mut a, "ihello");
        a.handle_event(Event::Paste("text".into()));
        assert!(a.editor.is_empty());
        assert!(a.attachment.is_some());
        assert_eq!(a.flash.as_ref().unwrap().text, MSG_FILE_IN_INPUT);
        // its ciphertext moved to INPUT (Space o) replaces it
        with_result(
            &mut a,
            OutputKind::Ciphertext,
            "-----BEGIN PGP MESSAGE-----",
        );
        a.handle_event(key(KeyCode::Char(' ')));
        a.handle_event(key(KeyCode::Char('o')));
        assert!(a.attachment.is_none());
        assert_eq!(&*a.editor.text(), "-----BEGIN PGP MESSAGE-----");
        assert_eq!(a.mode, Mode::Decrypt);
        // Ctrl+K removes a photo
        command(&mut a, &format!("e {}", p.display()));
        assert!(a.attachment.is_some());
        a.handle_event(ctrl('k'));
        assert!(a.attachment.is_none());
    }

    #[test]
    fn colon_e_loads_text_files_into_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("msg.asc");
        std::fs::write(
            &p,
            "-----BEGIN PGP MESSAGE-----\n\nabc\n-----END PGP MESSAGE-----\n",
        )
        .unwrap();
        let mut a = app();
        command(&mut a, &format!("e {}", p.display()));
        assert!(a.attachment.is_none());
        assert!(a.editor.text().starts_with("-----BEGIN PGP MESSAGE-----"));
        assert_eq!(a.mode, Mode::Decrypt);

        command(&mut a, "e /nonexistent/x.png");
        assert_eq!(a.flash.as_ref().unwrap().level, Level::Error);
        command(&mut a, "e");
        assert!(a.flash.as_ref().unwrap().text.starts_with("E32"));
    }

    #[test]
    fn colon_e_of_a_binary_message_switches_to_decrypt() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("msg.gpg");
        std::fs::write(&p, b"\x85\x01\x0c\x03\xff\x00").unwrap();
        let mut a = app();
        command(&mut a, &format!("e {}", p.display()));
        assert_eq!(a.attachment.as_ref().unwrap().kind, FileKind::PgpBinary);
        assert_eq!(a.mode, Mode::Decrypt);
    }

    #[test]
    fn decrypted_photo_is_saved_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app();
        let file = Attachment::new("cat.png", Zeroizing::new(tiny_png()));
        let label = file.label();
        with_result(&mut a, OutputKind::Plaintext, &label);
        a.output.file = Some(file);
        // (a bare `:w` saves under its own name in the cwd: not tested here)
        let out = dir.path().join("out.png");
        command(&mut a, &format!("w {}", out.display()));
        assert_eq!(std::fs::read(&out).unwrap(), tiny_png());
        assert!(a.flash.as_ref().unwrap().text.contains("plaintext written"));
        // no overwrite without !
        command(&mut a, &format!("w {}", out.display()));
        assert!(a.flash.as_ref().unwrap().text.starts_with("E13"));
        command(&mut a, &format!("w! {}", out.display()));
        assert_eq!(a.flash.as_ref().unwrap().level, Level::Warn);
        // Space y refuses
        a.handle_event(key(KeyCode::Char(' ')));
        a.handle_event(key(KeyCode::Char('y')));
        assert!(a.flash.as_ref().unwrap().text.contains(":w saves it"));
        // Space o puts it back in INPUT for re-encryption
        a.handle_event(key(KeyCode::Char(' ')));
        a.handle_event(key(KeyCode::Char('o')));
        assert_eq!(a.attachment.as_ref().unwrap().name, "cat.png");
        assert!(a.output.file.is_none());
    }

    #[test]
    fn colon_w_file_writes_ciphertext() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("msg.asc");
        let mut a = app();
        with_result(
            &mut a,
            OutputKind::Ciphertext,
            "-----BEGIN PGP MESSAGE-----",
        );
        command(&mut a, &format!("w {}", out.display()));
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "-----BEGIN PGP MESSAGE-----"
        );
        assert_eq!(a.flash.as_ref().unwrap().level, Level::Info);
    }
}
