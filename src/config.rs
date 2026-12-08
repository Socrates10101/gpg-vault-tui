//! Configuration file + CLI overrides.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use serde::Deserialize;

use crate::anim::GlyphSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Animation {
    #[default]
    Full,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum PinentryMode {
    #[default]
    Agent,
    Loopback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Glyphs {
    #[default]
    Kana,
    Ascii,
}

impl From<Glyphs> for GlyphSet {
    fn from(g: Glyphs) -> Self {
        match g {
            Glyphs::Kana => GlyphSet::Kana,
            Glyphs::Ascii => GlyphSet::Ascii,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub animation: Animation,
    pub speed: f64,
    pub accent: String,
    pub mono: bool,
    pub glyphs: Glyphs,
    pub auto_mode: bool,
    pub tick_rate_ms: u64,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            animation: Animation::Full,
            speed: 1.0,
            accent: "#6d4aff".into(),
            mono: false,
            glyphs: Glyphs::Kana,
            auto_mode: true,
            tick_rate_ms: 50,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct GpgConfig {
    pub binary: String,
    pub sign: bool,
    pub local_user: String,
    pub default_recipient: String,
    pub encrypt_to_self: bool,
    pub pinentry: PinentryMode,
}

impl Default for GpgConfig {
    fn default() -> Self {
        Self {
            binary: "gpg".into(),
            sign: false,
            local_user: String::new(),
            default_recipient: String::new(),
            encrypt_to_self: false,
            pinentry: PinentryMode::Agent,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardConfig {
    pub clear_after_sec: u64,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            clear_after_sec: 30,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub ui: UiConfig,
    pub gpg: GpgConfig,
    pub clipboard: ClipboardConfig,
    /// Not in the file: CLI only.
    #[serde(skip)]
    pub seed: u64,
}

pub const DEFAULT_SEED: u64 = 0x6d4a_ff00_c17f_0042;

/// GPG encryption & decryption, visualized. No network (except `update`), no history.
#[derive(Debug, Parser, Default)]
#[command(name = "gpg-vault-tui", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<CliCommand>,
    /// Config file (default: $XDG_CONFIG_HOME/gpg-vault-tui/config.toml)
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Animation style
    #[arg(long, value_enum)]
    pub animation: Option<Animation>,
    /// Animation speed multiplier (0.1–10)
    #[arg(long)]
    pub speed: Option<f64>,
    /// Accent color, e.g. "#6d4aff"
    #[arg(long)]
    pub accent: Option<String>,
    /// No colors at all
    #[arg(long)]
    pub mono: bool,
    /// Glyph set for the scramble effect
    #[arg(long, value_enum)]
    pub glyphs: Option<Glyphs>,
    /// Switch to DECRYPT automatically when a PGP block is pasted
    #[arg(long, value_enum, value_name = "on|off")]
    pub auto_mode: Option<OnOff>,
    /// Animation tick in milliseconds
    #[arg(long, value_name = "MS")]
    pub tick_rate: Option<u64>,
    /// RNG seed for reproducible animation (e.g. for recordings)
    #[arg(long)]
    pub seed: Option<u64>,
    /// Path to the gpg binary
    #[arg(long, value_name = "PATH")]
    pub gpg: Option<String>,
    /// How to ask for passphrases
    #[arg(long, value_enum)]
    pub pinentry: Option<PinentryMode>,
}

#[derive(Debug, Subcommand)]
pub enum CliCommand {
    /// Update to the latest release (the only command that uses the network,
    /// via curl/gh/cargo; the TUI itself never connects anywhere)
    Update(crate::update::UpdateArgs),
}

pub fn default_path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(x) => PathBuf::from(x),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
    };
    Some(base.join("gpg-vault-tui").join("config.toml"))
}

pub fn parse_str(text: &str) -> Result<Config, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

fn load_file(path: &Path, explicit: bool) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((p(0)?, p(2)?, p(4)?))
}

impl Config {
    /// Apply CLI overrides on top of the file config and validate.
    pub fn apply(mut self, cli: &Cli) -> Result<Self, String> {
        if let Some(a) = cli.animation {
            self.ui.animation = a;
        }
        if let Some(s) = cli.speed {
            self.ui.speed = s;
        }
        if let Some(a) = &cli.accent {
            self.ui.accent = a.clone();
        }
        if cli.mono {
            self.ui.mono = true;
        }
        if let Some(g) = cli.glyphs {
            self.ui.glyphs = g;
        }
        if let Some(m) = cli.auto_mode {
            self.ui.auto_mode = m == OnOff::On;
        }
        if let Some(t) = cli.tick_rate {
            self.ui.tick_rate_ms = t;
        }
        if let Some(g) = &cli.gpg {
            self.gpg.binary = g.clone();
        }
        if let Some(p) = cli.pinentry {
            self.gpg.pinentry = p;
        }
        self.seed = cli.seed.unwrap_or(DEFAULT_SEED);

        if !(0.1..=10.0).contains(&self.ui.speed) {
            return Err(format!(
                "ui.speed must be within 0.1–10 (got {})",
                self.ui.speed
            ));
        }
        if !(10..=1000).contains(&self.ui.tick_rate_ms) {
            return Err(format!(
                "tick rate must be within 10–1000 ms (got {})",
                self.ui.tick_rate_ms
            ));
        }
        if parse_hex_color(&self.ui.accent).is_none() {
            return Err(format!(
                "ui.accent must look like \"#6d4aff\" (got {:?})",
                self.ui.accent
            ));
        }
        Ok(self)
    }

    pub fn load(cli: &Cli) -> Result<Self, String> {
        let base = match (&cli.config, default_path()) {
            (Some(p), _) => load_file(p, true)?,
            (None, Some(p)) => load_file(&p, false)?,
            (None, None) => Config::default(),
        };
        base.apply(cli)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_is_defaults() {
        let c = parse_str("").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.ui.accent, "#6d4aff");
        assert_eq!(c.clipboard.clear_after_sec, 30);
    }

    #[test]
    fn full_file() {
        let c = parse_str(
            r##"
            [ui]
            animation = "none"
            speed = 2.0
            accent = "#ff0080"
            mono = true
            glyphs = "ascii"
            auto_mode = false
            [gpg]
            sign = true
            default_recipient = "alice@example.com"
            pinentry = "loopback"
            [clipboard]
            clear_after_sec = 0
            "##,
        )
        .unwrap();
        assert_eq!(c.ui.animation, Animation::None);
        assert_eq!(c.ui.glyphs, Glyphs::Ascii);
        assert!(!c.ui.auto_mode);
        assert!(c.gpg.sign);
        assert_eq!(c.gpg.pinentry, PinentryMode::Loopback);
        assert_eq!(c.gpg.binary, "gpg");
    }

    #[test]
    fn typos_are_rejected() {
        assert!(parse_str("[ui]\nanimaton = \"none\"").is_err());
        assert!(parse_str("[ui]\nanimation = \"decrypt\"").is_err());
    }

    #[test]
    fn cli_overrides_and_validation() {
        let cli = Cli::parse_from([
            "gpg-vault-tui",
            "--animation",
            "none",
            "--mono",
            "--auto-mode",
            "off",
            "--seed",
            "7",
        ]);
        let c = Config::default().apply(&cli).unwrap();
        assert_eq!(c.ui.animation, Animation::None);
        assert!(c.ui.mono);
        assert!(!c.ui.auto_mode);
        assert_eq!(c.seed, 7);

        let bad = Cli::parse_from(["gpg-vault-tui", "--speed", "0"]);
        assert!(Config::default().apply(&bad).is_err());
        let bad = Cli::parse_from(["gpg-vault-tui", "--accent", "purple"]);
        assert!(Config::default().apply(&bad).is_err());
    }

    #[test]
    fn update_subcommand_parses() {
        let cli = Cli::parse_from(["gpg-vault-tui", "update", "--check"]);
        match cli.command {
            Some(CliCommand::Update(a)) => assert!(a.check && !a.yes),
            other => panic!("{other:?}"),
        }
        let cli = Cli::parse_from(["gpg-vault-tui", "update", "--version", "v0.1.0", "-y"]);
        match cli.command {
            Some(CliCommand::Update(a)) => assert_eq!(a.version.as_deref(), Some("v0.1.0")),
            other => panic!("{other:?}"),
        }
        assert!(Cli::parse_from(["gpg-vault-tui"]).command.is_none());
    }

    #[test]
    fn hex_colors() {
        assert_eq!(parse_hex_color("#6d4aff"), Some((0x6d, 0x4a, 0xff)));
        assert_eq!(parse_hex_color("6d4aff"), None);
        assert_eq!(parse_hex_color("#6d4af"), None);
    }
}
