//! Parsing of `--status-fd` lines and classification of gpg results.

/// One `[GNUPG:] KEYWORD args…` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub keyword: String,
    pub args: Vec<String>,
}

impl Status {
    pub fn parse(line: &str) -> Option<Self> {
        let rest = line.strip_prefix("[GNUPG:] ")?;
        let mut it = rest.split(' ');
        let keyword = it.next()?.to_string();
        Some(Self {
            keyword,
            args: it.map(str::to_string).collect(),
        })
    }

    pub fn arg(&self, i: usize) -> &str {
        self.args.get(i).map_or("", String::as_str)
    }

    /// Text from argument `i` to the end (for UIDs containing spaces).
    pub fn rest_from(&self, i: usize) -> String {
        self.args.get(i..).map(|a| a.join(" ")).unwrap_or_default()
    }

    /// Error code low 16 bits of an `ERROR`/`FAILURE` line.
    fn err_code(&self) -> Option<u32> {
        if self.keyword == "ERROR" || self.keyword == "FAILURE" {
            self.args.last()?.parse::<u32>().ok().map(|c| c & 0xFFFF)
        } else {
            None
        }
    }
}

const GPG_ERR_BAD_PASSPHRASE: u32 = 11;
const GPG_ERR_NO_PIN_ENTRY: u32 = 85;
const GPG_ERR_CANCELED: u32 = 99;
const GPG_ERR_NO_PASSPHRASE: u32 = 177;
const GPG_ERR_FULLY_CANCELED: u32 = 198;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The secret key is locked and no pinentry was allowed (probe run).
    NeedPassphrase,
    BadPassphrase,
    Cancelled,
    WrongKey,
    Expired,
    Corrupt,
    UntrustedRecipient(String),
    UnknownRecipient(String),
    RevokedRecipient(String),
    ExpiredRecipient(String),
    BadSigner(String),
    Other(String),
}

impl Failure {
    pub fn label(&self) -> String {
        match self {
            Failure::NeedPassphrase => "passphrase required".into(),
            Failure::BadPassphrase => "bad passphrase".into(),
            Failure::Cancelled => "cancelled".into(),
            Failure::WrongKey => "wrong key — no matching secret key".into(),
            Failure::Expired => "expired key".into(),
            Failure::Corrupt => "corrupt — not a valid OpenPGP message".into(),
            Failure::UntrustedRecipient(r) => {
                format!("untrusted recipient {r} — certify or set trust: :sh, then gpg --edit-key")
            }
            Failure::UnknownRecipient(r) => format!("unknown recipient {r} — not in keyring"),
            Failure::RevokedRecipient(r) => format!("revoked recipient key {r}"),
            Failure::ExpiredRecipient(r) => format!("expired recipient key {r}"),
            Failure::BadSigner(r) => format!("unusable signing key {r}"),
            Failure::Other(m) => m.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigStatus {
    None,
    Good {
        uid: String,
        fpr: String,
        trust: String,
    },
    Bad {
        uid: String,
    },
    ExpiredKey {
        uid: String,
    },
    Revoked {
        uid: String,
    },
    /// Signature present but cannot be checked (e.g. missing public key).
    Unverifiable {
        keyid: String,
    },
}

fn passphrase_failure(status: &[Status]) -> Option<Failure> {
    status.iter().find_map(|s| match s.err_code()? {
        GPG_ERR_NO_PIN_ENTRY => Some(Failure::NeedPassphrase),
        GPG_ERR_BAD_PASSPHRASE => Some(Failure::BadPassphrase),
        GPG_ERR_CANCELED | GPG_ERR_NO_PASSPHRASE | GPG_ERR_FULLY_CANCELED => {
            Some(Failure::Cancelled)
        }
        _ => None,
    })
}

fn has(status: &[Status], kw: &str) -> bool {
    status.iter().any(|s| s.keyword == kw)
}

fn last_message(messages: &[String]) -> String {
    messages
        .iter()
        .rev()
        .find(|m| !m.trim().is_empty())
        .map(|m| m.trim_start_matches("gpg: ").to_string())
        .unwrap_or_else(|| "gpg failed".into())
}

/// Combine all signature lines; the worst verdict wins.
pub fn signature(status: &[Status]) -> SigStatus {
    let mut verdict = SigStatus::None;
    let mut rank = 0;
    let mut set = |v: SigStatus, r: u8, verdict: &mut SigStatus| {
        if r > rank {
            rank = r;
            *verdict = v;
        }
    };
    let trust = status
        .iter()
        .find(|s| s.keyword.starts_with("TRUST_"))
        .map(|s| s.keyword.trim_start_matches("TRUST_").to_lowercase())
        .unwrap_or_else(|| "unknown".into());
    let fpr = status
        .iter()
        .find(|s| s.keyword == "VALIDSIG")
        .map(|s| s.arg(0).to_string())
        .unwrap_or_default();
    for s in status {
        match s.keyword.as_str() {
            "GOODSIG" => set(
                SigStatus::Good {
                    uid: s.rest_from(1),
                    fpr: fpr.clone(),
                    trust: trust.clone(),
                },
                1,
                &mut verdict,
            ),
            "EXPKEYSIG" | "EXPSIG" => set(
                SigStatus::ExpiredKey {
                    uid: s.rest_from(1),
                },
                2,
                &mut verdict,
            ),
            "ERRSIG" => set(
                SigStatus::Unverifiable {
                    keyid: s.arg(0).to_string(),
                },
                3,
                &mut verdict,
            ),
            "REVKEYSIG" => set(
                SigStatus::Revoked {
                    uid: s.rest_from(1),
                },
                4,
                &mut verdict,
            ),
            "BADSIG" => set(
                SigStatus::Bad {
                    uid: s.rest_from(1),
                },
                5,
                &mut verdict,
            ),
            _ => {}
        }
    }
    verdict
}

/// Classify the outcome of `gpg --decrypt` (also used for clearsigned input).
/// `Ok(sig)` means plaintext on stdout is valid output.
pub fn classify_decrypt(
    status: &[Status],
    messages: &[String],
    exit_ok: bool,
) -> Result<SigStatus, Failure> {
    let decrypted = has(status, "DECRYPTION_OKAY");
    // Clearsigned input: no decryption, just PLAINTEXT + signature lines.
    let clearsigned = !has(status, "BEGIN_DECRYPTION") && has(status, "PLAINTEXT");
    let sig = signature(status);
    if decrypted || (clearsigned && (exit_ok || sig != SigStatus::None)) {
        return Ok(sig);
    }
    if let Some(f) = passphrase_failure(status) {
        return Err(f);
    }
    if has(status, "KEYEXPIRED") && !has(status, "DECRYPTION_KEY") {
        return Err(Failure::Expired);
    }
    if has(status, "DECRYPTION_KEY") && has(status, "DECRYPTION_FAILED") {
        // The key worked but the payload did not: tampered or truncated.
        return Err(Failure::Corrupt);
    }
    if has(status, "NO_SECKEY") || has(status, "DECRYPTION_FAILED") {
        return Err(Failure::WrongKey);
    }
    if has(status, "NODATA") || has(status, "BADARMOR") || has(status, "UNEXPECTED") {
        return Err(Failure::Corrupt);
    }
    // gpg gave up before reading a single packet (e.g. armor CRC error): the
    // only status is the final FAILURE line.
    if status
        .iter()
        .all(|s| s.keyword == "FAILURE" || s.keyword == "KEY_CONSIDERED")
    {
        return Err(Failure::Corrupt);
    }
    Err(Failure::Other(last_message(messages)))
}

/// Classify the outcome of `gpg --encrypt [--sign]`.
pub fn classify_encrypt(
    status: &[Status],
    messages: &[String],
    exit_ok: bool,
) -> Result<(), Failure> {
    if exit_ok && has(status, "END_ENCRYPTION") {
        return Ok(());
    }
    if let Some(f) = passphrase_failure(status) {
        return Err(f);
    }
    if let Some(s) = status.iter().find(|s| s.keyword == "INV_RECP") {
        let who = s.rest_from(1);
        return Err(match s.arg(0) {
            "10" => Failure::UntrustedRecipient(who),
            "4" => Failure::RevokedRecipient(who),
            "5" => Failure::ExpiredRecipient(who),
            _ => Failure::UnknownRecipient(who),
        });
    }
    if let Some(s) = status.iter().find(|s| s.keyword == "INV_SGNR") {
        return Err(Failure::BadSigner(s.rest_from(1)));
    }
    Err(Failure::Other(last_message(messages)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(lines: &str) -> Vec<Status> {
        lines
            .lines()
            .filter_map(|l| Status::parse(l.trim()))
            .collect()
    }

    #[test]
    fn parses_lines() {
        let s =
            Status::parse("[GNUPG:] GOODSIG 17157EC5EAC7F2B3 Alice <alice@example.com>").unwrap();
        assert_eq!(s.keyword, "GOODSIG");
        assert_eq!(s.arg(0), "17157EC5EAC7F2B3");
        assert_eq!(s.rest_from(1), "Alice <alice@example.com>");
        assert!(Status::parse("gpg: decryption failed").is_none());
    }

    #[test]
    fn need_passphrase_wins_over_no_seckey() {
        // Observed with gpg 2.4 and --pinentry-mode error.
        let s = st("[GNUPG:] ENC_TO BDBDD87164AC25C0 18 0
            [GNUPG:] NO_SECKEY BDBDD87164AC25C0
            [GNUPG:] ERROR pkdecrypt_failed 67108949
            [GNUPG:] BEGIN_DECRYPTION
            [GNUPG:] DECRYPTION_FAILED
            [GNUPG:] END_DECRYPTION");
        assert_eq!(
            classify_decrypt(&s, &[], false),
            Err(Failure::NeedPassphrase)
        );
    }

    #[test]
    fn bad_passphrase() {
        let s = st("[GNUPG:] NO_SECKEY BDBDD87164AC25C0
            [GNUPG:] ERROR pkdecrypt_failed 67108875
            [GNUPG:] DECRYPTION_FAILED");
        assert_eq!(
            classify_decrypt(&s, &[], false),
            Err(Failure::BadPassphrase)
        );
    }

    #[test]
    fn pinentry_cancel_is_cancelled() {
        // pinentry closed without a passphrase: "No passphrase given" (177).
        let s = st("[GNUPG:] NO_SECKEY BDBDD87164AC25C0
            [GNUPG:] ERROR pkdecrypt_failed 67109041
            [GNUPG:] DECRYPTION_FAILED");
        assert_eq!(classify_decrypt(&s, &[], false), Err(Failure::Cancelled));
    }

    #[test]
    fn wrong_key() {
        let s = st("[GNUPG:] NO_SECKEY BDBDD87164AC25C0
            [GNUPG:] ERROR pkdecrypt_failed 33554449
            [GNUPG:] DECRYPTION_FAILED");
        assert_eq!(classify_decrypt(&s, &[], false), Err(Failure::WrongKey));
    }

    #[test]
    fn corrupt() {
        let s = st("[GNUPG:] NODATA 3\n[GNUPG:] FAILURE gpg-exit 33554433");
        assert_eq!(classify_decrypt(&s, &[], false), Err(Failure::Corrupt));
        // Armor CRC error: gpg 2.4 sometimes emits nothing but FAILURE.
        let s = st("[GNUPG:] FAILURE gpg-exit 33554433");
        let msgs = vec!["gpg: CRC error; 45A3A0 - 94F7B3".to_string()];
        assert_eq!(classify_decrypt(&s, &msgs, false), Err(Failure::Corrupt));
    }

    #[test]
    fn good_signature() {
        let s = st("[GNUPG:] DECRYPTION_KEY 6C75 E628 u
            [GNUPG:] PLAINTEXT 62 1796689371
            [GNUPG:] GOODSIG 17157EC5EAC7F2B3 Alice <alice@example.com>
            [GNUPG:] VALIDSIG E62809F937D9214823BAE73017157EC5EAC7F2B3 2026-12-08 1796689371 0 4 0 22 10 00 E628
            [GNUPG:] TRUST_ULTIMATE 0 pgp alice@example.com
            [GNUPG:] DECRYPTION_OKAY");
        assert_eq!(
            classify_decrypt(&s, &[], true),
            Ok(SigStatus::Good {
                uid: "Alice <alice@example.com>".into(),
                fpr: "E62809F937D9214823BAE73017157EC5EAC7F2B3".into(),
                trust: "ultimate".into(),
            })
        );
    }

    #[test]
    fn tampered_clearsign_is_bad_but_shown() {
        let s = st("[GNUPG:] PLAINTEXT 74 0
            [GNUPG:] BADSIG 17157EC5EAC7F2B3 Alice <alice@example.com>
            [GNUPG:] FAILURE gpg-exit 33554433");
        assert_eq!(
            classify_decrypt(&s, &[], false),
            Ok(SigStatus::Bad {
                uid: "Alice <alice@example.com>".into()
            })
        );
    }

    #[test]
    fn encrypt_failures() {
        let s = st("[GNUPG:] INV_RECP 0 nobody@example.com\n[GNUPG:] FAILURE encrypt 167772218");
        assert_eq!(
            classify_encrypt(&s, &[], false),
            Err(Failure::UnknownRecipient("nobody@example.com".into()))
        );
        let s = st("[GNUPG:] INV_RECP 10 carol@example.com");
        assert_eq!(
            classify_encrypt(&s, &[], false),
            Err(Failure::UntrustedRecipient("carol@example.com".into()))
        );
        let s = st("[GNUPG:] FAILURE sign-encrypt 67108949");
        assert_eq!(
            classify_encrypt(&s, &[], false),
            Err(Failure::NeedPassphrase)
        );
        let s = st("[GNUPG:] BEGIN_ENCRYPTION 2 9\n[GNUPG:] END_ENCRYPTION");
        assert_eq!(classify_encrypt(&s, &[], true), Ok(()));
    }
}
