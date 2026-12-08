//! Detect ASCII-armored PGP blocks in the input.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Armor {
    Message,
    SignedMessage,
    PublicKey,
    PrivateKey,
    Signature,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Encrypt,
    Decrypt,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Encrypt => "ENCRYPT",
            Mode::Decrypt => "DECRYPT",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Mode::Encrypt => Mode::Decrypt,
            Mode::Decrypt => Mode::Encrypt,
        }
    }
}

impl Armor {
    /// Which mode this block implies, or `None` if we do not handle it.
    pub fn mode(self) -> Option<Mode> {
        match self {
            Armor::Message | Armor::SignedMessage => Some(Mode::Decrypt),
            Armor::PublicKey | Armor::PrivateKey | Armor::Signature => None,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Armor::Message => "PGP message",
            Armor::SignedMessage => "clearsigned message",
            Armor::PublicKey => "public key block",
            Armor::PrivateKey => "private key block",
            Armor::Signature => "detached signature",
        }
    }
}

/// Return the first armor header found at the start of a line.
pub fn detect(text: &str) -> Option<Armor> {
    text.lines().find_map(|line| {
        let l = line.trim();
        let inner = l.strip_prefix("-----BEGIN PGP ")?.strip_suffix("-----")?;
        Some(match inner {
            "MESSAGE" => Armor::Message,
            "SIGNED MESSAGE" => Armor::SignedMessage,
            "PUBLIC KEY BLOCK" => Armor::PublicKey,
            "PRIVATE KEY BLOCK" => Armor::PrivateKey,
            "SIGNATURE" => Armor::Signature,
            _ => return None,
        })
    })
}

/// Mode implied by the input text (Encrypt unless it holds a decryptable block).
pub fn auto_mode(text: &str) -> Mode {
    detect(text).and_then(Armor::mode).unwrap_or(Mode::Encrypt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_encrypt() {
        assert_eq!(detect("今日19時に例の場所で"), None);
        assert_eq!(auto_mode("hello"), Mode::Encrypt);
    }

    #[test]
    fn message_block_is_decrypt() {
        let t = "garbage\n  -----BEGIN PGP MESSAGE-----\n\nhQEMA9\n-----END PGP MESSAGE-----\n";
        assert_eq!(detect(t), Some(Armor::Message));
        assert_eq!(auto_mode(t), Mode::Decrypt);
    }

    #[test]
    fn clearsign_is_decrypt() {
        let t = "-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA512\r\n";
        assert_eq!(detect(t), Some(Armor::SignedMessage));
        assert_eq!(auto_mode(t), Mode::Decrypt);
    }

    #[test]
    fn unsupported_blocks_stay_encrypt() {
        let t = "-----BEGIN PGP PUBLIC KEY BLOCK-----\n";
        assert_eq!(detect(t), Some(Armor::PublicKey));
        assert_eq!(auto_mode(t), Mode::Encrypt);
        assert_eq!(
            detect("-----BEGIN PGP SIGNATURE-----"),
            Some(Armor::Signature)
        );
    }

    #[test]
    fn marker_must_be_whole_line() {
        assert_eq!(detect("say -----BEGIN PGP MESSAGE----- inline"), None);
    }
}
