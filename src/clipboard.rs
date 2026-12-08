//! Clipboard access through external tools, with an OSC 52 fallback.
//! Data is always piped through stdin; nothing is written to disk.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use base64::Engine;
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    Command {
        program: PathBuf,
        args: Vec<String>,
        clear_args: Option<Vec<String>>,
    },
    Osc52,
}

impl Backend {
    pub fn name(&self) -> String {
        match self {
            Backend::Command { program, .. } => program
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            Backend::Osc52 => "OSC 52".into(),
        }
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn env_set(k: &str) -> bool {
    std::env::var_os(k).is_some_and(|v| !v.is_empty())
}

fn cmd(program: PathBuf, args: &[&str], clear: Option<&[&str]>) -> Backend {
    Backend::Command {
        program,
        args: args.iter().map(|s| s.to_string()).collect(),
        clear_args: clear.map(|c| c.iter().map(|s| s.to_string()).collect()),
    }
}

pub fn detect() -> Backend {
    if env_set("WAYLAND_DISPLAY")
        && let Some(p) = which("wl-copy")
    {
        return cmd(p, &[], Some(&["--clear"]));
    }
    if env_set("DISPLAY") {
        if let Some(p) = which("xclip") {
            return cmd(p, &["-selection", "clipboard"], None);
        }
        if let Some(p) = which("xsel") {
            return cmd(
                p,
                &["--clipboard", "--input"],
                Some(&["--clipboard", "--clear"]),
            );
        }
    }
    if cfg!(target_os = "macos")
        && let Some(p) = which("pbcopy")
    {
        return cmd(p, &[], None);
    }
    Backend::Osc52
}

fn osc52(data: &[u8]) -> std::io::Result<()> {
    let b64 = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(data));
    let mut out = std::io::stdout().lock();
    write!(out, "\x1b]52;c;{}\x07", *b64)?;
    out.flush()
}

pub fn copy(backend: &Backend, data: &[u8]) -> Result<(), String> {
    match backend {
        Backend::Osc52 => osc52(data).map_err(|e| e.to_string()),
        Backend::Command { program, args, .. } => {
            let mut child = Command::new(program)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("{}: {e}", program.display()))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(data).map_err(|e| e.to_string())?;
            }
            let status = child.wait().map_err(|e| e.to_string())?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("{} exited with {status}", program.display()))
            }
        }
    }
}

pub fn clear(backend: &Backend) -> Result<(), String> {
    match backend {
        Backend::Command {
            program,
            clear_args: Some(a),
            ..
        } => Command::new(program)
            .args(a)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|_| ())
            .map_err(|e| e.to_string()),
        other => copy(other, b""),
    }
}
