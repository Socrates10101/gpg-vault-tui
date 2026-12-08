//! `--with-colons` key listing parser.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub fpr: String,
    pub keyid: String,
    pub uid: String,
    /// All user IDs (for filtering).
    pub uids: Vec<String>,
    /// Expiry as a Unix timestamp, if any.
    pub expires: Option<u64>,
    /// Validity field of the primary key (`u`, `f`, `m`, `-`, `e`, `r`, …).
    pub validity: char,
    pub can_encrypt: bool,
    pub disabled: bool,
    pub has_secret: bool,
}

impl Key {
    pub fn revoked(&self) -> bool {
        self.validity == 'r'
    }

    pub fn expired(&self) -> bool {
        self.validity == 'e'
    }

    /// Shown in the picker at all (encryption-capable, not revoked/disabled).
    pub fn listable(&self) -> bool {
        self.can_encrypt && !self.revoked() && !self.disabled
    }

    /// Selectable as a recipient.
    pub fn usable(&self) -> bool {
        self.listable() && !self.expired()
    }

    pub fn short_id(&self) -> &str {
        &self.keyid
    }

    pub fn expiry_label(&self) -> String {
        match self.expires {
            Some(t) => format_date(t),
            None => "never".into(),
        }
    }

    pub fn validity_label(&self) -> &'static str {
        match self.validity {
            'u' => "ultimate",
            'f' => "full",
            'm' => "marginal",
            'n' => "never",
            'e' => "expired",
            'r' => "revoked",
            'i' => "invalid",
            _ => "unknown",
        }
    }

    /// Case-insensitive match against UIDs, key ID and fingerprint.
    pub fn matches(&self, needle: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        let n = needle.to_lowercase();
        self.uids.iter().any(|u| u.to_lowercase().contains(&n))
            || self.fpr.to_lowercase().contains(&n)
            || self.keyid.to_lowercase().contains(&n)
    }
}

/// Decode gpg's `\xHH` escapes in colon fields.
fn unescape(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1] == b'x' {
            let hex = std::str::from_utf8(&bytes[i + 2..i + 4]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse `gpg --with-colons --list-keys` (or `--list-secret-keys`) output.
pub fn parse_colons(text: &str) -> Vec<Key> {
    let mut keys: Vec<Key> = Vec::new();
    let mut want_fpr = false;
    for line in text.lines() {
        let f: Vec<&str> = line.split(':').collect();
        let field = |i: usize| f.get(i).copied().unwrap_or("");
        match field(0) {
            "pub" | "sec" => {
                let caps = field(11);
                keys.push(Key {
                    fpr: String::new(),
                    keyid: field(4).to_string(),
                    uid: String::new(),
                    uids: Vec::new(),
                    expires: field(6).parse().ok(),
                    validity: field(1).chars().next().unwrap_or('-'),
                    can_encrypt: caps.contains('E'),
                    disabled: caps.contains('D'),
                    has_secret: field(0) == "sec",
                });
                want_fpr = true;
            }
            "fpr" if want_fpr => {
                if let Some(k) = keys.last_mut() {
                    k.fpr = field(9).to_string();
                }
                want_fpr = false;
            }
            "sub" | "ssb" => want_fpr = false,
            "uid" => {
                if let Some(k) = keys.last_mut() {
                    let uid = unescape(field(9));
                    let revoked = field(1) == "r";
                    if k.uid.is_empty() && !revoked {
                        k.uid = uid.clone();
                    }
                    k.uids.push(uid);
                }
            }
            _ => {}
        }
    }
    for k in &mut keys {
        if k.uid.is_empty() {
            k.uid = k
                .uids
                .first()
                .cloned()
                .unwrap_or_else(|| format!("0x{}", k.keyid));
        }
    }
    keys
}

/// Unix timestamp → `YYYY-MM-DD` (UTC), without pulling in a date crate.
pub fn format_date(ts: u64) -> String {
    let days = (ts / 86_400) as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Resolve a user-supplied key spec (email, UID fragment, key ID or
/// fingerprint) to exactly one usable key.
pub fn resolve<'a>(keys: &'a [Key], spec: &str) -> Option<&'a Key> {
    let spec = spec.trim().trim_start_matches("0x");
    if spec.is_empty() {
        return None;
    }
    let mut hits = keys.iter().filter(|k| k.usable() && k.matches(spec));
    let first = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "tru::1:1796689358:1828225357:3:1:5
pub:u:255:22:17157EC5EAC7F2B3:1796689357:1828225357::u:::scESC:::::ed25519:::0:
fpr:::::::::E62809F937D9214823BAE73017157EC5EAC7F2B3:
uid:u::::1796689357::AD66::Alice <alice@example.com>::::::::::0:
sub:u:255:18:52485FCC884C513D:1796689357:1828225357:::::e:::::cv25519::
fpr:::::::::6C75F99F3E7DA579F29D205152485FCC884C513D:
pub:e:255:22:486AE037BF65A3E6:1696689357:1728225357::u:::scSC:::::ed25519:::0:
fpr:::::::::FF20AB906A11B2B17E90526F486AE037BF65A3E6:
uid:r::::1796689357::53B7::Old Bob <old@example.com>::::::::::0:
uid:e::::1796689357::53B7::Bob\\x3a Builder <bob@example.com>::::::::::0:
pub:f:255:22:AAAABBBBCCCCDDDD:1796689357:::u:::scESCD:::::ed25519:::0:
fpr:::::::::0000AAAABBBBCCCCDDDD:
uid:f::::1796689357::53B7::Dee <dee@example.com>::::::::::0:
";

    #[test]
    fn parses_keys() {
        let keys = parse_colons(LISTING);
        assert_eq!(keys.len(), 3);
        let a = &keys[0];
        assert_eq!(a.fpr, "E62809F937D9214823BAE73017157EC5EAC7F2B3");
        assert_eq!(a.uid, "Alice <alice@example.com>");
        assert!(a.usable());
        assert_eq!(a.expiry_label(), "2027-12-08");

        let b = &keys[1];
        assert_eq!(b.fpr, "FF20AB906A11B2B17E90526F486AE037BF65A3E6"); // not the subkey fpr
        assert_eq!(b.uid, "Bob: Builder <bob@example.com>"); // skips revoked uid, unescapes
        assert!(!b.can_encrypt);
        assert!(!b.listable());

        assert!(keys[2].disabled);
        assert!(!keys[2].listable());
        assert_eq!(keys[2].expiry_label(), "never");
    }

    #[test]
    fn resolves_unique_specs() {
        let keys = parse_colons(LISTING);
        assert_eq!(
            resolve(&keys, "alice@example.com").unwrap().keyid,
            "17157EC5EAC7F2B3"
        );
        assert_eq!(
            resolve(&keys, "0x17157EC5EAC7F2B3").unwrap().keyid,
            "17157EC5EAC7F2B3"
        );
        assert!(resolve(&keys, "bob").is_none()); // cannot encrypt
        assert!(resolve(&keys, "example.com").is_some()); // only alice is usable
        assert!(resolve(&keys, "").is_none());
    }

    #[test]
    fn dates() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(951_782_400), "2000-02-29");
    }
}
