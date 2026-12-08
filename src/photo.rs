//! Photos (and other binary files) as INPUT or OUTPUT.
//!
//! A file is read with `:e <file>` or pasted from the clipboard (`Space p`),
//! encrypted as-is, and shown after decryption as a half-block preview
//! (`▀` with a truecolor foreground and background), which works in any
//! truecolor terminal (Alacritty included) and over SSH. Nothing is written
//! to disk unless asked for with `:w <file>`.

use std::fs::OpenOptions;
use std::io::{self, Cursor, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use zeroize::{Zeroize, Zeroizing};

/// Largest file accepted as INPUT. The armored ciphertext of a 12 MiB photo
/// (~16 MiB) still fits, so it can be opened again with `:e`.
pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

/// Longest side of the decoded image kept for the preview. A terminal cell
/// is two preview pixels high, so this covers very large terminals.
const PREVIEW_MAX_SIDE: u32 = 480;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// An image we can decode and preview.
    Image(&'static str),
    /// An image format we recognise but cannot decode (iPhone photos).
    Heic,
    /// A binary (non-armored) OpenPGP message, e.g. a `.gpg` file.
    PgpBinary,
    /// An armored PGP message too large for the editor.
    PgpArmored,
    Other,
}

impl FileKind {
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Image(f) => f,
            FileKind::Heic => "HEIC",
            FileKind::PgpBinary => "OpenPGP (binary)",
            FileKind::PgpArmored => "PGP message",
            FileKind::Other => "binary",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            FileKind::Image("JPEG") => "jpg",
            FileKind::Image("PNG") => "png",
            FileKind::Image("GIF") => "gif",
            FileKind::Image("WebP") => "webp",
            FileKind::Heic => "heic",
            FileKind::PgpBinary => "gpg",
            FileKind::PgpArmored => "asc",
            FileKind::Image(_) | FileKind::Other => "bin",
        }
    }
}

/// Guess the kind of `bytes` from its first bytes.
pub fn sniff(bytes: &[u8]) -> FileKind {
    if let Ok(f) = image::guess_format(bytes) {
        let name = match f {
            ImageFormat::Jpeg => Some("JPEG"),
            ImageFormat::Png => Some("PNG"),
            ImageFormat::Gif => Some("GIF"),
            ImageFormat::WebP => Some("WebP"),
            _ => None,
        };
        if let Some(n) = name {
            return FileKind::Image(n);
        }
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if [b"heic", b"heix", b"mif1", b"msf1", b"heim", b"heis"]
            .iter()
            .any(|b| brand == *b)
        {
            return FileKind::Heic;
        }
    }
    if bytes
        .trim_ascii_start()
        .starts_with(b"-----BEGIN PGP MESSAGE-----")
    {
        return FileKind::PgpArmored;
    }
    if is_pgp_binary(bytes) {
        return FileKind::PgpBinary;
    }
    FileKind::Other
}

/// First packet is a public-key or symmetric-key encrypted session key
/// (tags 1 and 3), or a signed/compressed message (tags 4, 8, 2).
fn is_pgp_binary(bytes: &[u8]) -> bool {
    let Some(&b) = bytes.first() else {
        return false;
    };
    if b & 0x80 == 0 {
        return false;
    }
    let tag = if b & 0x40 != 0 {
        b & 0x3f
    } else {
        (b >> 2) & 0x0f
    };
    matches!(tag, 1 | 3 | 4 | 8)
}

pub fn human_size(n: usize) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.1} KiB", f / K)
    } else {
        format!("{:.1} MiB", f / K / K)
    }
}

/// A cell-sized grid of colours: `rows * 2` pixel rows, top half first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
    /// Pixel rows that hold the image (`rows * 2`, or one less when odd).
    pub px_rows: u32,
    /// Row-major, `cols × rows*2` RGB pixels.
    pub px: Vec<[u8; 3]>,
}

impl Grid {
    pub fn top(&self, x: u16, y: u16) -> [u8; 3] {
        self.px[(y as usize * 2) * self.cols as usize + x as usize]
    }

    pub fn bottom(&self, x: u16, y: u16) -> [u8; 3] {
        self.px[(y as usize * 2 + 1) * self.cols as usize + x as usize]
    }
}

impl Drop for Grid {
    fn drop(&mut self) {
        self.px.zeroize();
    }
}

pub struct Preview {
    /// Size of the original image (after EXIF rotation).
    pub width: u32,
    pub height: u32,
    small_w: u32,
    small_h: u32,
    small: Zeroizing<Vec<u8>>,
    cache: Option<((u16, u16), Grid)>,
}

impl Preview {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut decoder = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_decoder()
            .ok()?;
        let orientation = decoder.orientation().ok();
        let mut img = DynamicImage::from_decoder(decoder).ok()?;
        if let Some(o) = orientation {
            img.apply_orientation(o);
        }
        let (width, height) = (img.width(), img.height());
        let small = if width.max(height) > PREVIEW_MAX_SIDE {
            img.thumbnail(PREVIEW_MAX_SIDE, PREVIEW_MAX_SIDE)
                .into_rgb8()
        } else {
            img.to_rgb8()
        };
        // The full-size pixels are as secret as the file: wipe them.
        img.into_bytes().zeroize();
        let (small_w, small_h) = small.dimensions();
        Some(Self {
            width,
            height,
            small_w,
            small_h,
            small: Zeroizing::new(small.into_raw()),
            cache: None,
        })
    }

    /// The image scaled to fit `cols × rows` cells, keeping its aspect ratio
    /// (a cell holds two square-ish pixels, one above the other).
    pub fn grid(&mut self, cols: u16, rows: u16) -> &Grid {
        let key = (cols, rows);
        if self.cache.as_ref().is_none_or(|(k, _)| *k != key) {
            self.cache = Some((key, self.render(cols, rows)));
        }
        &self.cache.as_ref().expect("just filled").1
    }

    fn render(&self, cols: u16, rows: u16) -> Grid {
        let (sw, sh) = (self.small_w.max(1) as f64, self.small_h.max(1) as f64);
        let max_w = cols.max(1) as f64;
        let max_h = (rows.max(1) as f64) * 2.0;
        let scale = (max_w / sw).min(max_h / sh);
        let w = ((sw * scale).round() as u16).clamp(1, cols.max(1));
        let ph = ((sh * scale).round() as u32).clamp(1, rows.max(1) as u32 * 2);
        let rows_used = ph.div_ceil(2) as u16;
        let mut px = Vec::with_capacity(w as usize * rows_used as usize * 2);
        for y in 0..rows_used as u32 * 2 {
            for x in 0..w as u32 {
                if y >= ph {
                    px.push([0, 0, 0]);
                    continue;
                }
                px.push(self.average(x, y, w as u32, ph));
            }
        }
        Grid {
            cols: w,
            rows: rows_used,
            px_rows: ph,
            px,
        }
    }

    /// Box-filter the source pixels that fall into target pixel (x, y).
    fn average(&self, x: u32, y: u32, w: u32, h: u32) -> [u8; 3] {
        let x0 = x * self.small_w / w;
        let x1 = ((x + 1) * self.small_w / w).max(x0 + 1).min(self.small_w);
        let y0 = y * self.small_h / h;
        let y1 = ((y + 1) * self.small_h / h).max(y0 + 1).min(self.small_h);
        let mut sum = [0u32; 3];
        let mut n = 0u32;
        for sy in y0..y1 {
            for sx in x0..x1 {
                let i = ((sy * self.small_w + sx) * 3) as usize;
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += self.small[i + c] as u32;
                }
                n += 1;
            }
        }
        let n = n.max(1);
        [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8]
    }
}

/// A file held in memory: INPUT to encrypt, or a decrypted OUTPUT.
pub struct Attachment {
    /// File name only (no directories), used for `--set-filename` and `:w`.
    pub name: String,
    pub bytes: Zeroizing<Vec<u8>>,
    pub kind: FileKind,
    pub preview: Option<Preview>,
}

impl Attachment {
    pub fn new(name: &str, bytes: Zeroizing<Vec<u8>>) -> Self {
        let kind = sniff(&bytes);
        let preview = match kind {
            FileKind::Image(_) => Preview::decode(&bytes),
            _ => None,
        };
        let mut name = safe_name(name);
        if name.is_empty() {
            name = format!("decrypted.{}", kind.extension());
        }
        Self {
            name,
            bytes,
            kind,
            preview,
        }
    }

    pub fn is_image(&self) -> bool {
        matches!(self.kind, FileKind::Image(_) | FileKind::Heic)
    }

    /// `photo.jpg · JPEG 4032×3024 · 2.3 MiB`
    pub fn label(&self) -> String {
        let dims = self
            .preview
            .as_ref()
            .map(|p| format!(" {}×{}", p.width, p.height))
            .unwrap_or_default();
        format!(
            "{} · {}{} · {}",
            self.name,
            self.kind.label(),
            dims,
            human_size(self.bytes.len())
        )
    }
}

/// Keep only the last path component, without control characters, so a
/// name from a decrypted message can never point outside the current dir.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    match clean.trim() {
        "." | ".." => String::new(),
        s => s.to_string(),
    }
}

/// `~/x` → `$HOME/x`.
pub fn expand_path(p: &str) -> PathBuf {
    let p = p.trim();
    if (p == "~" || p.starts_with("~/"))
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(p.trim_start_matches('~').trim_start_matches('/'));
    }
    PathBuf::from(p)
}

/// Read a whole file, refusing anything over `MAX_FILE_BYTES`.
pub fn read_file(path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    let f = std::fs::File::open(path)?;
    let meta = f.metadata()?;
    if meta.is_dir() {
        return Err(io::Error::other("is a directory"));
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err(io::Error::other(format!(
            "too large ({}, limit {})",
            human_size(meta.len() as usize),
            human_size(MAX_FILE_BYTES)
        )));
    }
    read_limited(f)
}

/// Read up to `MAX_FILE_BYTES` (+1 to detect overflow) into a zeroizing buffer.
pub fn read_limited(r: impl Read) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::new());
    r.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut out)?;
    if out.len() > MAX_FILE_BYTES {
        return Err(io::Error::other(format!(
            "too large (limit {})",
            human_size(MAX_FILE_BYTES)
        )));
    }
    Ok(out)
}

/// Write `bytes` to `path` with mode 0600. Without `overwrite`, an existing
/// file is an error.
pub fn write_file(path: &Path, bytes: &[u8], overwrite: bool) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).mode(0o600);
    if overwrite {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn sniffs_kinds() {
        assert_eq!(sniff(&png(2, 2, |_, _| [0, 0, 0])), FileKind::Image("PNG"));
        assert_eq!(sniff(b"\xff\xd8\xff\xe0rest"), FileKind::Image("JPEG"));
        assert_eq!(sniff(b"\0\0\0\x18ftypheic\0\0\0\0"), FileKind::Heic);
        // old-format PKESK (tag 1) and new-format (0xC1)
        assert_eq!(sniff(b"\x85\x01\x0c"), FileKind::PgpBinary);
        assert_eq!(sniff(b"\xc1\x5e\x03"), FileKind::PgpBinary);
        assert_eq!(sniff(b"plain text"), FileKind::Other);
        assert_eq!(
            sniff(b"\n-----BEGIN PGP MESSAGE-----\n"),
            FileKind::PgpArmored
        );
        assert_eq!(sniff(b""), FileKind::Other);
    }

    #[test]
    fn preview_keeps_aspect_and_colours() {
        // left half red, right half blue, 2:1
        let bytes = png(
            40,
            20,
            |x, _| if x < 20 { [255, 0, 0] } else { [0, 0, 255] },
        );
        let mut a = Attachment::new("pic.png", Zeroizing::new(bytes));
        assert!(a.is_image());
        assert_eq!(
            a.label(),
            "pic.png · PNG 40×20 · ".to_string() + &human_size(a.bytes.len())
        );
        let p = a.preview.as_mut().unwrap();
        // 10 cols × 10 rows: width-bound → 10 px wide, 5 px high → 3 rows
        let g = p.grid(10, 10).clone();
        assert_eq!((g.cols, g.rows), (10, 3));
        assert_eq!(g.top(0, 0), [255, 0, 0]);
        assert_eq!(g.top(9, 0), [0, 0, 255]);
        // height-bound: 40 cols × 2 rows → 4 px high → 8 px wide
        let g = p.grid(40, 2);
        assert_eq!((g.cols, g.rows), (8, 2));
    }

    #[test]
    fn non_image_has_no_preview() {
        let a = Attachment::new("x.bin", Zeroizing::new(vec![0, 1, 2, 255]));
        assert!(a.preview.is_none());
        assert!(!a.is_image());
        assert_eq!(a.label(), "x.bin · binary · 4 B");
    }

    #[test]
    fn names_stay_in_the_current_dir() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\x\\photo.jpg"), "photo.jpg");
        assert_eq!(safe_name(".."), "");
        assert_eq!(safe_name("a\u{1b}[31mb.png"), "a[31mb.png");
        let a = Attachment::new("", Zeroizing::new(png(1, 1, |_, _| [1, 2, 3])));
        assert_eq!(a.name, "decrypted.png");
    }

    #[test]
    fn write_refuses_to_overwrite_without_bang() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.bin");
        write_file(&p, b"one", false).unwrap();
        assert!(write_file(&p, b"two", false).is_err());
        write_file(&p, b"two", true).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn read_rejects_large_files() {
        let big = vec![0u8; MAX_FILE_BYTES + 1];
        assert!(read_limited(&big[..]).is_err());
        assert_eq!(read_limited(&b"ok"[..]).unwrap().as_slice(), b"ok");
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human_size(10), "10 B");
        assert_eq!(human_size(2048), "2.0 KiB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MiB");
    }
}
