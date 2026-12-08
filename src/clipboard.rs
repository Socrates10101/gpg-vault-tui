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
        // Without --type, wl-copy guesses the MIME type from the content and
        // offers an armored message only as application/pgp-encrypted, which
        // text paste targets (terminals, browsers) don't accept.
        return cmd(
            p,
            &["--type", "text/plain;charset=utf-8"],
            Some(&["--clear"]),
        );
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

/// OSC 52 cannot be confirmed: a terminal that doesn't support it drops the
/// sequence silently. This says how much to trust it, from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Osc52Trust {
    /// VTE terminals (GNOME Terminal, Ptyxis, Tilix, …) ignore OSC 52.
    Ignored,
    /// Unknown terminal: it may or may not have worked.
    Unconfirmed,
}

pub fn osc52_trust(env: impl Fn(&str) -> Option<String>) -> Osc52Trust {
    // Over SSH the local terminal decides, and VTE_VERSION is not forwarded.
    let remote = env("SSH_CONNECTION").is_some_and(|v| !v.is_empty());
    if !remote && env("VTE_VERSION").is_some_and(|v| !v.is_empty()) {
        Osc52Trust::Ignored
    } else {
        Osc52Trust::Unconfirmed
    }
}

/// The package to install so a real clipboard tool is found.
pub fn tool_hint(env: impl Fn(&str) -> Option<String>) -> &'static str {
    let set = |k: &str| env(k).is_some_and(|v| !v.is_empty());
    if cfg!(target_os = "macos") {
        "pbcopy"
    } else if set("WAYLAND_DISPLAY") {
        "wl-clipboard"
    } else if set("DISPLAY") {
        "xclip"
    } else {
        "wl-clipboard or xclip"
    }
}

/// Status-bar message after a copy went out over OSC 52.
pub fn osc52_message(env: impl Fn(&str) -> Option<String> + Copy) -> (String, bool) {
    let tool = tool_hint(env);
    match osc52_trust(env) {
        Osc52Trust::Ignored => (
            format!("✖ not copied: this terminal ignores OSC 52 — install {tool}"),
            true,
        ),
        Osc52Trust::Unconfirmed => (
            format!("sent via OSC 52 (unconfirmed) — if paste fails, install {tool}"),
            false,
        ),
    }
}

pub fn real_env(k: &str) -> Option<String> {
    std::env::var(k).ok()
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

/// Image MIME type to take from a clipboard offering `types` (one per line):
/// PNG first (lossless), then JPEG, then any other `image/*`.
pub fn pick_image_type(types: &str) -> Option<&str> {
    let list: Vec<&str> = types.lines().map(str::trim).collect();
    ["image/png", "image/jpeg"]
        .iter()
        .find_map(|t| list.iter().find(|l| l == &t).copied())
        .or_else(|| list.iter().find(|l| l.starts_with("image/")).copied())
}

fn image_ext(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "img",
    }
}

fn read_cmd(program: &PathBuf, args: &[&str]) -> Result<Zeroizing<Vec<u8>>, String> {
    let name = program.display();
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    let out = crate::photo::read_limited(child.stdout.take().expect("piped stdout"));
    if out.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| format!("{name}: {e}"))?;
    let out = out.map_err(|e| format!("clipboard image {e}"))?;
    if !status.success() {
        return Err(format!("{name} failed"));
    }
    Ok(out)
}

/// Read the image on the system clipboard. Returns its bytes and a file
/// extension. Only local sessions have an image clipboard: over SSH the
/// terminal can paste text only, so `:e <file>` is the way there.
pub fn paste_image() -> Result<(Zeroizing<Vec<u8>>, &'static str), String> {
    let no_image = || "no image on the clipboard".to_string();
    if env_set("WAYLAND_DISPLAY")
        && let Some(p) = which("wl-paste")
    {
        let types = read_cmd(&p, &["--list-types"])?;
        let types = String::from_utf8_lossy(&types);
        let t = pick_image_type(&types).ok_or_else(no_image)?;
        let bytes = read_cmd(&p, &["--no-newline", "--type", t])?;
        return Ok((bytes, image_ext(t)));
    }
    if env_set("DISPLAY")
        && let Some(p) = which("xclip")
    {
        let types = read_cmd(&p, &["-selection", "clipboard", "-t", "TARGETS", "-o"])?;
        let types = String::from_utf8_lossy(&types);
        let t = pick_image_type(&types).ok_or_else(no_image)?;
        let bytes = read_cmd(&p, &["-selection", "clipboard", "-t", t, "-o"])?;
        return Ok((bytes, image_ext(t)));
    }
    if cfg!(target_os = "macos") {
        return Err("image paste is not supported on macOS yet — use :e <file>".into());
    }
    if env_set("WAYLAND_DISPLAY") || env_set("DISPLAY") {
        return Err(format!(
            "image paste needs {} — or use :e <file>",
            tool_hint(real_env)
        ));
    }
    Err("no image clipboard here (over SSH?) — use :e <file>".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + Copy + 'a {
        move |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn vte_ignores_osc52() {
        assert_eq!(
            osc52_trust(env(&[("VTE_VERSION", "8002")])),
            Osc52Trust::Ignored
        );
        assert_eq!(osc52_trust(env(&[])), Osc52Trust::Unconfirmed);
        assert_eq!(
            osc52_trust(env(&[("VTE_VERSION", "")])),
            Osc52Trust::Unconfirmed
        );
        // over SSH the local terminal handles it, whatever the remote env says
        assert_eq!(
            osc52_trust(env(&[
                ("VTE_VERSION", "8002"),
                ("SSH_CONNECTION", "a b c d")
            ])),
            Osc52Trust::Unconfirmed
        );
    }

    #[test]
    fn message_names_the_package() {
        let (msg, err) = osc52_message(env(&[
            ("VTE_VERSION", "8002"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]));
        assert!(err);
        if cfg!(target_os = "macos") {
            assert!(msg.contains("pbcopy"));
        } else {
            assert!(
                msg.contains("not copied") && msg.contains("wl-clipboard"),
                "{msg}"
            );
            let (msg, err) = osc52_message(env(&[("DISPLAY", ":0")]));
            assert!(
                !err && msg.contains("unconfirmed") && msg.contains("xclip"),
                "{msg}"
            );
        }
    }

    #[test]
    fn picks_an_image_type() {
        let t = "text/plain\nimage/jpeg\nimage/png\n";
        assert_eq!(pick_image_type(t), Some("image/png"));
        assert_eq!(pick_image_type("TARGETS\nimage/jpeg"), Some("image/jpeg"));
        assert_eq!(pick_image_type("image/bmp"), Some("image/bmp"));
        assert_eq!(pick_image_type("text/plain\nUTF8_STRING"), None);
    }
}
