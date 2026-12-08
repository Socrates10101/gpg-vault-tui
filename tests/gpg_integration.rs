//! Integration tests against a real `gpg` with throwaway keyrings.
//!
//! Keys: alice (no passphrase), bob (passphrase "secret"). Carol lives in a
//! separate keyring; only her public key is imported (never certified).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gpg_vault_tui::gpg::{EncryptRequest, Failure, Gpg, Pinentry, SigStatus};
use zeroize::Zeroizing;

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        // Short path: gpg-agent socket paths have a length limit.
        let dir = tempfile::Builder::new()
            .prefix("gvt")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn gpg_cmd(&self, args: &[&str]) -> std::process::Output {
        Command::new("gpg")
            .env("GNUPGHOME", self.path())
            .args(["--batch", "--no-tty"])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn gen_key(&self, uid: &str, pass: &str) {
        let out = self.gpg_cmd(&[
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            pass,
            "--quick-gen-key",
            uid,
            "ed25519",
            "cert,sign",
            "1y",
        ]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let fpr = self.fpr(uid);
        let out = self.gpg_cmd(&[
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            pass,
            "--quick-add-key",
            &fpr,
            "cv25519",
            "encr",
            "1y",
        ]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn fpr(&self, who: &str) -> String {
        let out = self.gpg_cmd(&["--with-colons", "--list-keys", who]);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|l| l.starts_with("fpr:"))
            .and_then(|l| l.split(':').nth(9))
            .unwrap()
            .to_string()
    }

    fn gpg(&self) -> Gpg {
        Gpg {
            binary: PathBuf::from("gpg"),
            home: Some(self.path().to_path_buf()),
        }
    }

    /// Forget cached passphrases.
    fn reload_agent(&self) {
        let _ = Command::new("gpgconf")
            .env("GNUPGHOME", self.path())
            .args(["--reload", "gpg-agent"])
            .status();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .env("GNUPGHOME", self.path())
            .args(["--kill", "all"])
            .status();
    }
}

struct Fixture {
    main: Home,
    carol: Home,
    alice: String,
    bob: String,
    carol_fpr: String,
}

fn gpg_available() -> bool {
    Command::new("gpg")
        .arg("--version")
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Fresh keyrings per test (ed25519/cv25519 generation is fast), so every
/// gpg-agent and temp dir is cleaned up when the test ends.
fn fixture() -> Option<Fixture> {
    {
        if !gpg_available() {
            eprintln!("gpg not found; skipping integration tests");
            return None;
        }
        let main = Home::new();
        main.gen_key("Alice <alice@example.com>", "");
        main.gen_key("Bob <bob@example.com>", "secret");
        let carol = Home::new();
        carol.gen_key("Carol <carol@example.com>", "");
        let exported = carol
            .gpg_cmd(&["--armor", "--export", "carol@example.com"])
            .stdout;
        let mut imp = Command::new("gpg")
            .env("GNUPGHOME", main.path())
            .args(["--batch", "--import"])
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut imp.stdin.take().unwrap(), &exported).unwrap();
        imp.wait().unwrap();
        let alice = main.fpr("alice@example.com");
        let bob = main.fpr("bob@example.com");
        let carol_fpr = carol.fpr("carol@example.com");
        Some(Fixture {
            main,
            carol,
            alice,
            bob,
            carol_fpr,
        })
    }
}

fn bytes(s: &str) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(s.as_bytes().to_vec())
}

fn encrypt(
    g: &Gpg,
    text: &str,
    to: &[String],
    sign_as: Option<&str>,
    pin: &Pinentry,
) -> Result<String, Failure> {
    g.encrypt(
        EncryptRequest {
            plaintext: bytes(text),
            recipients: to,
            sign: sign_as.is_some(),
            local_user: sign_as,
            filename: None,
        },
        pin,
    )
    .map(|e| e.armored)
    .map_err(|e| e.failure)
}

#[test]
fn roundtrip_unicode() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    let msg = "今日19時に例の場所で\nmeet at 7pm 🙂";
    let armored = encrypt(
        &g,
        msg,
        std::slice::from_ref(&f.alice),
        None,
        &Pinentry::Error,
    )
    .unwrap();
    assert!(armored.starts_with("-----BEGIN PGP MESSAGE-----"));
    let d = g.decrypt(bytes(&armored), &Pinentry::Error).unwrap();
    assert_eq!(&*d.plaintext, msg);
    assert!(d.binary.is_none());
    assert_eq!(d.sig, SigStatus::None);
}

#[test]
fn roundtrip_binary_file_keeps_its_name() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    // PNG signature + bytes that are not UTF-8
    let data: Vec<u8> = b"\x89PNG\r\n\x1a\n\0\xff\xfe"
        .iter()
        .copied()
        .chain(0..=255)
        .collect();
    let armored = g
        .encrypt(
            EncryptRequest {
                plaintext: Zeroizing::new(data.clone()),
                recipients: std::slice::from_ref(&f.alice),
                sign: false,
                local_user: None,
                filename: Some("my photo.png"),
            },
            &Pinentry::Error,
        )
        .unwrap()
        .armored;
    let d = g.decrypt(bytes(&armored), &Pinentry::Error).unwrap();
    assert!(d.plaintext.is_empty());
    assert_eq!(
        d.binary.as_deref().map(|b| b.as_slice()),
        Some(data.as_slice())
    );
    assert_eq!(d.filename.as_deref(), Some("my photo.png"));

    // A binary (non-armored) message decrypts too.
    let out = Command::new("gpg")
        .env("GNUPGHOME", f.main.path())
        .args(["--batch", "--no-tty", "--dearmor"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(armored.as_bytes())?;
            c.wait_with_output()
        })
        .unwrap();
    assert_eq!(
        gpg_vault_tui::photo::sniff(&out.stdout),
        gpg_vault_tui::photo::FileKind::PgpBinary
    );
    let d = g
        .decrypt(Zeroizing::new(out.stdout), &Pinentry::Error)
        .unwrap();
    assert_eq!(
        d.binary.as_deref().map(|b| b.as_slice()),
        Some(data.as_slice())
    );
}

#[test]
fn signed_message_verifies() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    let armored = encrypt(
        &g,
        "signed",
        std::slice::from_ref(&f.alice),
        Some(&f.alice),
        &Pinentry::Error,
    )
    .unwrap();
    let d = g.decrypt(bytes(&armored), &Pinentry::Error).unwrap();
    match d.sig {
        SigStatus::Good { uid, fpr, trust } => {
            assert_eq!(uid, "Alice <alice@example.com>");
            assert_eq!(fpr, f.alice);
            assert_eq!(trust, "ultimate");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn passphrase_probe_then_loopback() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    let armored = encrypt(
        &g,
        "for bob",
        std::slice::from_ref(&f.bob),
        None,
        &Pinentry::Error,
    )
    .unwrap();
    f.main.reload_agent();

    let probe = g.decrypt(bytes(&armored), &Pinentry::Error).unwrap_err();
    assert_eq!(probe.failure, Failure::NeedPassphrase);

    let bad = g
        .decrypt(
            bytes(&armored),
            &Pinentry::Loopback(Zeroizing::new("nope".into())),
        )
        .unwrap_err();
    assert_eq!(bad.failure, Failure::BadPassphrase);

    let ok = g
        .decrypt(
            bytes(&armored),
            &Pinentry::Loopback(Zeroizing::new("secret".into())),
        )
        .unwrap();
    assert_eq!(&*ok.plaintext, "for bob");
    f.main.reload_agent();
}

#[test]
fn signing_with_locked_key_needs_passphrase() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    f.main.reload_agent();
    let to = std::slice::from_ref(&f.alice);
    assert_eq!(
        encrypt(&g, "x", to, Some(&f.bob), &Pinentry::Error),
        Err(Failure::NeedPassphrase)
    );
    let armored = encrypt(
        &g,
        "x",
        to,
        Some(&f.bob),
        &Pinentry::Loopback(Zeroizing::new("secret".into())),
    )
    .unwrap();
    let d = g.decrypt(bytes(&armored), &Pinentry::Error).unwrap();
    assert!(matches!(d.sig, SigStatus::Good { ref uid, .. } if uid.contains("Bob")));
    f.main.reload_agent();
}

#[test]
fn wrong_key() {
    let Some(f) = fixture() else { return };
    // Carol's keyring cannot decrypt a message for alice.
    let armored = encrypt(
        &f.main.gpg(),
        "not for carol",
        std::slice::from_ref(&f.alice),
        None,
        &Pinentry::Error,
    )
    .unwrap();
    let err = f
        .carol
        .gpg()
        .decrypt(bytes(&armored), &Pinentry::Error)
        .unwrap_err();
    assert_eq!(err.failure, Failure::WrongKey);
}

#[test]
fn corrupt_input() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    let garbage = "-----BEGIN PGP MESSAGE-----\n\nzzzz\n-----END PGP MESSAGE-----\n";
    assert_eq!(
        g.decrypt(bytes(garbage), &Pinentry::Error)
            .unwrap_err()
            .failure,
        Failure::Corrupt
    );

    let armored = encrypt(
        &g,
        "tamper me",
        std::slice::from_ref(&f.alice),
        None,
        &Pinentry::Error,
    )
    .unwrap();
    let mut lines: Vec<String> = armored.lines().map(str::to_string).collect();
    let body = lines.iter().position(|l| l.len() > 40).unwrap();
    lines[body] = lines[body].chars().rev().collect();
    let err = g
        .decrypt(bytes(&lines.join("\n")), &Pinentry::Error)
        .unwrap_err();
    assert_eq!(err.failure, Failure::Corrupt, "{:?}", err.messages);
}

#[test]
fn clearsigned_good_and_bad() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    let mut cs = Command::new("gpg")
        .env("GNUPGHOME", f.main.path())
        .args(["--batch", "--clearsign", "-u", "alice@example.com"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut cs.stdin.take().unwrap(), b"clear text\n").unwrap();
    let signed = String::from_utf8(cs.wait_with_output().unwrap().stdout).unwrap();

    let d = g.decrypt(bytes(&signed), &Pinentry::Error).unwrap();
    assert_eq!(d.plaintext.trim_end(), "clear text");
    assert!(matches!(d.sig, SigStatus::Good { .. }));

    let tampered = signed.replace("clear text", "clear TEXT");
    let d = g.decrypt(bytes(&tampered), &Pinentry::Error).unwrap();
    assert_eq!(d.plaintext.trim_end(), "clear TEXT");
    assert!(matches!(d.sig, SigStatus::Bad { .. }));
}

#[test]
fn recipient_errors_and_no_network() {
    let Some(f) = fixture() else { return };
    let g = f.main.gpg();
    let err = encrypt(
        &g,
        "x",
        &["nobody@example.invalid".to_string()],
        None,
        &Pinentry::Error,
    )
    .unwrap_err();
    assert!(matches!(err, Failure::UnknownRecipient(_)), "{err:?}");

    let err = encrypt(
        &g,
        "x",
        std::slice::from_ref(&f.carol_fpr),
        None,
        &Pinentry::Error,
    )
    .unwrap_err();
    assert!(matches!(err, Failure::UntrustedRecipient(_)), "{err:?}");
}

#[test]
fn key_listing() {
    let Some(f) = fixture() else { return };
    let keys = f.main.gpg().list_keys().unwrap();
    let alice = keys.iter().find(|k| k.fpr == f.alice).unwrap();
    assert_eq!(alice.uid, "Alice <alice@example.com>");
    assert!(alice.usable() && alice.has_secret);
    let carol = keys.iter().find(|k| k.fpr == f.carol_fpr).unwrap();
    assert!(carol.usable() && !carol.has_secret);
    assert_eq!(carol.validity, '-');
}
