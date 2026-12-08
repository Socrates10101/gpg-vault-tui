//! Thin wrapper around the external `gpg` binary.
//!
//! Data goes in through stdin and comes out of stdout; nothing touches disk.
//! Results are judged from `--status-fd` lines, not from human-readable text.

pub mod keys;
pub mod status;

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;

use zeroize::Zeroizing;

pub use keys::Key;
pub use status::{Failure, SigStatus, Status};

/// Options added to every invocation. `--auto-key-locate local` and
/// `--no-auto-key-retrieve` keep gpg from reaching out to WKD/keyservers.
const BASE_ARGS: &[&str] = &[
    "--batch",
    "--no-tty",
    "--status-fd",
    "2",
    "--auto-key-locate",
    "local",
    "--no-auto-key-retrieve",
    "--no-greeting",
];

/// How gpg may ask for a passphrase.
pub enum Pinentry {
    /// Fail fast if a passphrase is needed (probe run).
    Error,
    /// Use gpg-agent's pinentry. `tty` sets `GPG_TTY` for curses/tty pinentry.
    Agent { tty: Option<String> },
    /// Pass the passphrase over a pipe on fd 3 (`--pinentry-mode loopback`).
    Loopback(Zeroizing<String>),
}

#[derive(Debug, Clone)]
pub struct Gpg {
    pub binary: PathBuf,
    /// Overrides `GNUPGHOME` (used by tests).
    pub home: Option<PathBuf>,
}

struct RawOutput {
    stdout: Zeroizing<Vec<u8>>,
    status: Vec<Status>,
    messages: Vec<String>,
    exit_ok: bool,
}

#[derive(Debug)]
pub struct Decrypted {
    /// The plaintext when it is UTF-8 text; empty when `binary` is set.
    pub plaintext: Zeroizing<String>,
    /// The plaintext when it is not text (a photo or other file).
    pub binary: Option<Zeroizing<Vec<u8>>>,
    /// File name stored in the message (`--set-filename`), if any.
    pub filename: Option<String>,
    pub sig: SigStatus,
    pub messages: Vec<String>,
}

#[derive(Debug)]
pub struct Encrypted {
    pub armored: String,
    pub messages: Vec<String>,
}

#[derive(Debug)]
pub struct GpgError {
    pub failure: Failure,
    pub messages: Vec<String>,
}

impl From<io::Error> for GpgError {
    fn from(e: io::Error) -> Self {
        GpgError {
            failure: Failure::Other(format!("cannot run gpg: {e}")),
            messages: Vec::new(),
        }
    }
}

pub struct EncryptRequest<'a> {
    pub plaintext: Zeroizing<Vec<u8>>,
    pub recipients: &'a [String],
    pub sign: bool,
    pub local_user: Option<&'a str>,
    /// Stored in the message, so the receiver gets the file name back.
    pub filename: Option<&'a str>,
}

/// Read everything from `r` into a buffer that is zeroized when it grows.
fn read_secret(mut r: impl Read) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::with_capacity(16 * 1024));
    let mut chunk = Zeroizing::new([0u8; 8192]);
    loop {
        let n = match r.read(&mut chunk[..]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if out.len() + n > out.capacity() {
            let mut bigger = Zeroizing::new(Vec::with_capacity((out.len() + n) * 2));
            bigger.extend_from_slice(&out);
            out = bigger; // old buffer is zeroized on drop
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

/// UTF-8 without NUL bytes (an empty message counts as text).
fn is_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

/// gpg percent-escapes spaces and control characters in status lines.
fn percent_unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Gpg {
    pub fn new(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            home: None,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        if let Some(h) = &self.home {
            cmd.env("GNUPGHOME", h);
        }
        cmd.args(BASE_ARGS);
        cmd
    }

    /// `gpg --version` first line, or an error if the binary is unusable.
    pub fn version(&self) -> io::Result<String> {
        let out = Command::new(&self.binary)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other("gpg --version failed"));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("gpg")
            .to_string())
    }

    fn run(
        &self,
        args: &[&str],
        input: Zeroizing<Vec<u8>>,
        pin: &Pinentry,
    ) -> io::Result<RawOutput> {
        let mut cmd = self.command();
        let mut pass_pipe = None;
        match pin {
            Pinentry::Error => {
                cmd.args(["--pinentry-mode", "error"]);
            }
            Pinentry::Agent { tty } => {
                if let Some(t) = tty {
                    cmd.env("GPG_TTY", t);
                }
            }
            Pinentry::Loopback(_) => {
                cmd.args(["--pinentry-mode", "loopback", "--passphrase-fd", "3"]);
                let (reader, writer) = io::pipe()?;
                let fd = reader.as_raw_fd();
                // SAFETY: only async-signal-safe libc calls between fork and exec.
                unsafe {
                    cmd.pre_exec(move || {
                        if fd == 3 {
                            // dup2(3, 3) is a no-op and keeps CLOEXEC; clear it instead.
                            let flags = libc::fcntl(3, libc::F_GETFD);
                            if flags < 0
                                || libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0
                            {
                                return Err(io::Error::last_os_error());
                            }
                        } else if libc::dup2(fd, 3) < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                pass_pipe = Some((reader, writer));
            }
        }
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;

        if let (Some((reader, mut writer)), Pinentry::Loopback(pass)) = (pass_pipe, pin) {
            drop(reader);
            let mut line = Zeroizing::new(Vec::with_capacity(pass.len() + 1));
            line.extend_from_slice(pass.as_bytes());
            line.push(b'\n');
            // A passphrase is far smaller than the pipe buffer: this never blocks.
            writer.write_all(&line)?;
        }

        let mut stdin = child.stdin.take().expect("piped stdin");
        let writer = thread::spawn(move || {
            // EPIPE is fine: gpg may stop reading early on error.
            let _ = stdin.write_all(&input);
            drop(stdin);
            drop(input);
        });
        let stderr = child.stderr.take().expect("piped stderr");
        let err_reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = io::BufReader::new(stderr).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });
        let stdout = read_secret(child.stdout.take().expect("piped stdout"))?;
        let status_code = child.wait()?;
        let _ = writer.join();
        let err_text = err_reader.join().unwrap_or_default();

        let mut status = Vec::new();
        let mut messages = Vec::new();
        for line in err_text.lines() {
            match Status::parse(line) {
                Some(s) => status.push(s),
                None if !line.trim().is_empty() => messages.push(line.to_string()),
                None => {}
            }
        }
        Ok(RawOutput {
            stdout,
            status,
            messages,
            exit_ok: status_code.success(),
        })
    }

    pub fn encrypt(&self, req: EncryptRequest<'_>, pin: &Pinentry) -> Result<Encrypted, GpgError> {
        let mut args: Vec<&str> = vec!["--armor", "--encrypt"];
        if let Some(name) = req.filename.filter(|n| !n.is_empty()) {
            args.push("--set-filename");
            args.push(name);
        }
        for r in req.recipients {
            args.push("--recipient");
            args.push(r);
        }
        if req.sign {
            args.push("--sign");
            if let Some(u) = req.local_user.filter(|u| !u.is_empty()) {
                args.push("--local-user");
                args.push(u);
            }
        }
        let out = self.run(&args, req.plaintext, pin)?;
        match status::classify_encrypt(&out.status, &out.messages, out.exit_ok) {
            Ok(()) => Ok(Encrypted {
                armored: String::from_utf8_lossy(&out.stdout).into_owned(),
                messages: out.messages,
            }),
            Err(failure) => Err(GpgError {
                failure,
                messages: out.messages,
            }),
        }
    }

    pub fn decrypt(
        &self,
        armored: Zeroizing<Vec<u8>>,
        pin: &Pinentry,
    ) -> Result<Decrypted, GpgError> {
        let out = self.run(&["--decrypt"], armored, pin)?;
        match status::classify_decrypt(&out.status, &out.messages, out.exit_ok) {
            Ok(sig) => {
                let filename = out
                    .status
                    .iter()
                    .find(|st| st.keyword == "PLAINTEXT")
                    .map(|st| percent_unescape(&st.rest_from(2)))
                    .filter(|n| !n.is_empty() && n != "_CONSOLE");
                let RawOutput {
                    mut stdout,
                    messages,
                    ..
                } = out;
                let (plaintext, binary) = if is_text(&stdout) {
                    let bytes = std::mem::take(&mut *stdout);
                    // is_text checked the encoding, so this never fails.
                    let s = String::from_utf8(bytes).unwrap_or_default();
                    (Zeroizing::new(s), None)
                } else {
                    (Zeroizing::new(String::new()), Some(stdout))
                };
                Ok(Decrypted {
                    plaintext,
                    binary,
                    filename,
                    sig,
                    messages,
                })
            }
            Err(failure) => Err(GpgError {
                failure,
                messages: out.messages,
            }),
        }
    }

    pub fn list_keys(&self) -> io::Result<Vec<Key>> {
        let public = self.colons(&["--with-colons", "--list-keys"])?;
        let secret = self.colons(&["--with-colons", "--list-secret-keys"])?;
        let mut keys = keys::parse_colons(&public);
        let secret_fprs: Vec<String> = keys::parse_colons(&secret)
            .into_iter()
            .map(|k| k.fpr)
            .collect();
        for k in &mut keys {
            k.has_secret = secret_fprs.contains(&k.fpr);
        }
        Ok(keys)
    }

    fn colons(&self, args: &[&str]) -> io::Result<String> {
        let out = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()?;
        // gpg exits 2 on an empty keyring in some versions; treat output as truth.
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_status_filenames() {
        assert_eq!(percent_unescape("my%20photo.jpg"), "my photo.jpg");
        assert_eq!(percent_unescape("100%"), "100%");
        assert_eq!(percent_unescape("%zz"), "%zz");
        assert_eq!(percent_unescape("写真%2"), "写真%2");
    }

    #[test]
    fn text_or_binary() {
        assert!(is_text("hello\n日本語".as_bytes()));
        assert!(is_text(b""));
        assert!(!is_text(b"a\0b"));
        assert!(!is_text(b"\x89PNG\r\n"));
    }
}
