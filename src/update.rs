//! `gpg-vault-tui update`: self-update without network code in this binary.
//!
//! The TUI itself never connects anywhere. This explicit, user-invoked
//! command delegates all network access to external tools, the same way the
//! TUI delegates crypto to `gpg`:
//!
//! * installed with `cargo install`: `cargo install --git … --tag <tag> --locked --force`
//! * installed from a release tarball: `curl` downloads the tarball and
//!   `SHA256SUMS`, the checksum is verified here, `gh attestation verify`
//!   checks the build provenance (who built it, from which tag, with which
//!   workflow), and only then is the binary replaced atomically.
//!
//! Without `gh` the release path refuses to proceed: a checksum fetched from
//! the same place as the tarball proves integrity, not authenticity.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::Args;
use sha2::{Digest, Sha256};

pub const REPO: &str = "sora-grayscale/gpg-vault-tui";
const SIGNER_WORKFLOW: &str = "sora-grayscale/gpg-vault-tui/.github/workflows/release.yml";
const BIN: &str = "gpg-vault-tui";

#[derive(Debug, Args, Default, Clone)]
pub struct UpdateArgs {
    /// Only check whether a newer release exists
    #[arg(long)]
    pub check: bool,
    /// Install this release tag instead of the latest (e.g. v0.1.0)
    #[arg(long, value_name = "TAG")]
    pub version: Option<String>,
    /// Reinstall even if already up to date
    #[arg(long)]
    pub force: bool,
    /// Do not ask for confirmation
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// Installed by `cargo install` into `$CARGO_HOME/bin`.
    Cargo,
    /// Managed by Homebrew: let brew update it.
    Homebrew,
    /// A release binary we may replace in place.
    Release { exe: PathBuf },
}

/// `vMAJOR.MINOR.PATCH` only. Tags end up in URLs and argv, so be strict.
pub fn parse_tag(tag: &str) -> Option<(u64, u64, u64)> {
    let v = tag.strip_prefix('v')?;
    let mut it = v.split('.');
    let mut num = || -> Option<u64> {
        let p = it.next()?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || p.len() > 9 {
            return None;
        }
        p.parse().ok()
    };
    let out = (num()?, num()?, num()?);
    it.next().is_none().then_some(out)
}

/// Extract the tag from the `location:` header of `/releases/latest`.
pub fn tag_from_headers(headers: &str) -> Option<String> {
    headers.lines().rev().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        if !k.trim().eq_ignore_ascii_case("location") {
            return None;
        }
        let tag = v
            .trim()
            .trim_end_matches('/')
            .rsplit('/')
            .next()?
            .to_string();
        parse_tag(&tag).map(|_| tag)
    })
}

/// Release target triple for this build, if we publish one.
pub fn target_triple() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-musl")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("aarch64-unknown-linux-musl")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else {
        None
    }
}

/// Decide how this binary was installed from its (canonical) path.
pub fn detect_method(exe: &Path, cargo_home: Option<&Path>) -> Method {
    if let Some(home) = cargo_home
        && exe.starts_with(home.join("bin"))
    {
        return Method::Cargo;
    }
    let s = exe.to_string_lossy();
    if s.contains("/Cellar/") || s.contains("/linuxbrew/") || s.starts_with("/opt/homebrew/") {
        return Method::Homebrew;
    }
    Method::Release {
        exe: exe.to_path_buf(),
    }
}

/// Look up `file` in a `sha256sum`-style listing.
pub fn expected_sha256<'a>(sums: &'a str, file: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| {
        let (hash, name) = l.split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(hash)
    })
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let data = std::fs::read(path)?;
    let digest = Sha256::digest(&data);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn cargo_home() -> Option<PathBuf> {
    let home = match std::env::var_os("CARGO_HOME").filter(|v| !v.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".cargo"),
    };
    // Canonicalize so it compares equal to the canonical exe path.
    Some(home.canonicalize().unwrap_or(home))
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--tlsv1.2",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!(
            "curl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn latest_tag() -> Result<String, String> {
    let headers = curl(&[
        "--head",
        &format!("https://github.com/{REPO}/releases/latest"),
    ])?;
    tag_from_headers(&String::from_utf8_lossy(&headers))
        .ok_or_else(|| "could not determine the latest release tag".to_string())
}

fn confirm(prompt: &str) -> bool {
    eprint!("{prompt} [y/N] ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim(), "y" | "Y" | "yes" | "YES")
}

/// A private (0700) scratch directory, removed on drop. Only public release
/// files go in here; no plaintext ever does.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::temp_dir();
        for i in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let p = base.join(format!("gvt-update-{}-{nanos:x}-{i}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Ok(Self(p)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("cannot create a scratch directory"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn update_cargo(tag: &str) -> Result<(), String> {
    if which("cargo").is_none() {
        return Err("this copy was installed with cargo, but `cargo` is not on PATH".into());
    }
    let url = format!("https://github.com/{REPO}");
    eprintln!("running: cargo install --git {url} --tag {tag} --locked --force");
    let status = Command::new("cargo")
        .args([
            "install", "--git", &url, "--tag", tag, "--locked", "--force",
        ])
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo install failed ({status})"))
    }
}

fn update_release(exe: &Path, tag: &str, target: &str) -> Result<(), String> {
    let dir = exe
        .parent()
        .ok_or_else(|| format!("cannot determine the directory of {}", exe.display()))?;
    let scratch = Scratch::new().map_err(|e| format!("scratch dir: {e}"))?;
    let asset = format!("{BIN}-{tag}-{target}.tar.gz");
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let tarball = scratch.0.join(&asset);

    eprintln!("downloading {asset}");
    curl(&[
        "--location",
        "--output",
        &tarball.to_string_lossy(),
        &format!("{base}/{asset}"),
    ])?;
    let sums = curl(&["--location", &format!("{base}/SHA256SUMS")])?;
    let sums = String::from_utf8_lossy(&sums);

    let want = expected_sha256(&sums, &asset)
        .ok_or_else(|| format!("{asset} is not listed in SHA256SUMS"))?;
    let got = sha256_file(&tarball).map_err(|e| e.to_string())?;
    if !got.eq_ignore_ascii_case(want) {
        return Err(format!(
            "checksum mismatch for {asset}: expected {want}, got {got}"
        ));
    }
    eprintln!("sha256 ok");

    eprintln!("verifying build provenance with gh attestation verify");
    let status = Command::new("gh")
        .args(["attestation", "verify"])
        .arg(&tarball)
        .args([
            "--repo",
            REPO,
            "--signer-workflow",
            SIGNER_WORKFLOW,
            "--source-ref",
            &format!("refs/tags/{tag}"),
            "--deny-self-hosted-runners",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run gh: {e}"))?;
    if !status.success() {
        return Err(
            "attestation verification failed; not installing (is `gh auth login` done?)".into(),
        );
    }
    eprintln!("attestation ok");

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&scratch.0)
        .status()
        .map_err(|e| format!("cannot run tar: {e}"))?;
    if !status.success() {
        return Err("could not extract the release tarball".into());
    }
    let new_bin = scratch.0.join(format!("{BIN}-{tag}-{target}")).join(BIN);
    let meta =
        std::fs::symlink_metadata(&new_bin).map_err(|e| format!("{}: {e}", new_bin.display()))?;
    if !meta.file_type().is_file() {
        return Err("the release tarball does not contain a regular binary".into());
    }
    let out = Command::new(&new_bin)
        .arg("--version")
        .output()
        .map_err(|e| format!("the new binary does not run: {e}"))?;
    let expected = format!("{BIN} {}", tag.trim_start_matches('v'));
    let reported = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if reported != expected {
        return Err(format!(
            "the new binary reports {reported:?}, expected {expected:?}"
        ));
    }

    // Stage next to the target (same filesystem), then rename over it.
    let staged = dir.join(format!(".{BIN}.update-{}", std::process::id()));
    std::fs::copy(&new_bin, &staged).map_err(|e| permission_hint(dir, e))?;
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
    }
    if let Err(e) = std::fs::rename(&staged, exe) {
        let _ = std::fs::remove_file(&staged);
        return Err(permission_hint(dir, e));
    }
    Ok(())
}

fn permission_hint(dir: &Path, e: io::Error) -> String {
    if e.kind() == io::ErrorKind::PermissionDenied {
        format!(
            "cannot write to {} ({e}); reinstall manually (see README) or run with the right permissions",
            dir.display()
        )
    } else {
        format!("cannot install into {}: {e}", dir.display())
    }
}

/// Entry point for `gpg-vault-tui update`. Returns the process exit code.
pub fn run(args: &UpdateArgs) -> i32 {
    match run_inner(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("gpg-vault-tui update: {e}");
            1
        }
    }
}

fn run_inner(args: &UpdateArgs) -> Result<(), String> {
    let current = env!("CARGO_PKG_VERSION");
    let current_tag = format!("v{current}");
    let cur = parse_tag(&current_tag).ok_or("cannot parse own version")?;

    if which("curl").is_none() && args.version.is_none() {
        return Err("`curl` is needed to look up the latest release".into());
    }
    let tag = match &args.version {
        Some(t) => {
            let t = if t.starts_with('v') {
                t.clone()
            } else {
                format!("v{t}")
            };
            parse_tag(&t).ok_or_else(|| format!("not a release tag: {t} (expected vX.Y.Z)"))?;
            t
        }
        None => latest_tag()?,
    };
    let newer = parse_tag(&tag).is_some_and(|t| t > cur);

    if args.check {
        if newer {
            println!("update available: {current_tag} → {tag}  (run `gpg-vault-tui update`)");
        } else {
            println!("up to date ({current_tag}; latest release {tag})");
        }
        return Ok(());
    }
    if !newer && !args.force && args.version.is_none() {
        println!("already up to date ({current_tag})");
        return Ok(());
    }

    let exe = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("cannot locate this executable: {e}"))?;
    let method = detect_method(&exe, cargo_home().as_deref());

    match &method {
        Method::Homebrew => {
            return Err("this copy is managed by Homebrew; update it with `brew upgrade`".into());
        }
        Method::Cargo => {
            eprintln!("{current_tag} → {tag} via cargo install (builds from source)");
        }
        Method::Release { exe } => {
            if target_triple().is_none() {
                return Err("no prebuilt release for this platform; use cargo install".into());
            }
            if which("gh").is_none() {
                return Err(
                    "`gh` (GitHub CLI) is needed to verify the release's build provenance; \
                     install it, or update manually following the README"
                        .into(),
                );
            }
            if which("tar").is_none() {
                return Err("`tar` is needed to unpack the release".into());
            }
            eprintln!("{current_tag} → {tag}: replace {}", exe.display());
        }
    }
    if !args.yes && !confirm("proceed?") {
        return Err("cancelled".into());
    }

    match method {
        Method::Cargo => update_cargo(&tag)?,
        Method::Release { exe } => update_release(&exe, &tag, target_triple().unwrap_or_default())?,
        Method::Homebrew => unreachable!(),
    }
    println!("updated to {tag}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        assert_eq!(parse_tag("v0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_tag("v10.20.30"), Some((10, 20, 30)));
        for bad in [
            "0.1.0",
            "v0.1",
            "v0.1.0.1",
            "v0.1.x",
            "v0..1",
            "v0.1.0-rc1",
            "v0.1.0;rm",
            "v",
        ] {
            assert_eq!(parse_tag(bad), None, "{bad}");
        }
        assert!(parse_tag("v0.2.0") > parse_tag("v0.1.9"));
        assert!(parse_tag("v0.10.0") > parse_tag("v0.9.0"));
    }

    #[test]
    fn location_header() {
        let h = "HTTP/2 302\r\ndate: x\r\nlocation: https://github.com/sora-grayscale/gpg-vault-tui/releases/tag/v0.2.1\r\n\r\n";
        assert_eq!(tag_from_headers(h).as_deref(), Some("v0.2.1"));
        assert_eq!(tag_from_headers("HTTP/2 404\r\n\r\n"), None);
        let evil = "location: https://github.com/x/y/releases/tag/v1.0.0;curl%20evil\r\n";
        assert_eq!(tag_from_headers(evil), None);
    }

    #[test]
    fn sums_lookup() {
        let h = "a".repeat(64);
        let sums = format!(
            "{h}  gpg-vault-tui-v0.1.0-x86_64-unknown-linux-musl.tar.gz\n{}  other.tar.gz\n",
            "b".repeat(64)
        );
        assert_eq!(
            expected_sha256(
                &sums,
                "gpg-vault-tui-v0.1.0-x86_64-unknown-linux-musl.tar.gz"
            ),
            Some(h.as_str())
        );
        assert_eq!(expected_sha256(&sums, "missing.tar.gz"), None);
        assert_eq!(expected_sha256("zz  f.tar.gz", "f.tar.gz"), None);
    }

    #[test]
    fn install_method() {
        let home = Path::new("/home/u/.cargo");
        assert_eq!(
            detect_method(Path::new("/home/u/.cargo/bin/gpg-vault-tui"), Some(home)),
            Method::Cargo
        );
        assert_eq!(
            detect_method(
                Path::new(
                    "/home/linuxbrew/.linuxbrew/Cellar/gpg-vault-tui/0.1.0/bin/gpg-vault-tui"
                ),
                Some(home)
            ),
            Method::Homebrew
        );
        assert_eq!(
            detect_method(Path::new("/home/u/.local/bin/gpg-vault-tui"), Some(home)),
            Method::Release {
                exe: "/home/u/.local/bin/gpg-vault-tui".into()
            }
        );
    }

    #[test]
    fn this_platform_has_a_release_target() {
        if cfg!(any(target_os = "linux", target_os = "macos"))
            && cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        {
            assert!(target_triple().is_some());
        }
    }
}
