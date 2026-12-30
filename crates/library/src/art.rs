//! Artwork scaled to the size the UI draws it, cached on disk.
//!
//! Small images keep decoding and memory cheap on a 4 GB Pi (plan.md 4.6).
//! Cache names hash the source's path, size and mtime, so a replaced image
//! gets a new file and URLs can be cached.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use image::ImageFormat;
use image::imageops::FilterType;

use crate::vfs::Vfs;

/// Card posters fit the 1080p layout with room for a focus scale-up.
pub const CARD_W: u32 = 240;
pub const CARD_H: u32 = 360;
/// The detail page's backdrop fills the 1080p layout.
pub const HERO_W: u32 = 1920;
pub const HERO_H: u32 = 1080;
/// Logos are drawn at most this large over the hero.
pub const LOGO_W: u32 = 900;
pub const LOGO_H: u32 = 320;
/// Episode stills fill the row's 16:9 thumbnail (133px tall) with room to spare.
pub const STILL_W: u32 = 320;
pub const STILL_H: u32 = 180;

#[derive(Clone, Copy)]
enum Kind {
    Card,
    Hero,
    Logo,
    Still,
}

impl Kind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Hero => "hero",
            Self::Logo => "logo",
            Self::Still => "still",
        }
    }
    fn ext(self) -> &'static str {
        match self {
            Self::Logo => "png",
            _ => "jpg",
        }
    }
}

fn name(vfs: &dyn Vfs, kind: Kind, src: &Path) -> Result<String> {
    let meta = vfs.stat(src)?;
    let mut hasher = DefaultHasher::new();
    // As u64, so names cached before the Vfs stay valid.
    (src, meta.size, meta.mtime.max(0) as u64).hash(&mut hasher);
    Ok(format!(
        "{}-{:016x}.{}",
        kind.prefix(),
        hasher.finish(),
        kind.ext()
    ))
}

/// Cache file names every derivative of `src` would have (for sweeping).
pub fn derived_names(vfs: &dyn Vfs, src: &Path) -> Vec<String> {
    [Kind::Card, Kind::Hero, Kind::Logo, Kind::Still]
        .into_iter()
        .filter_map(|k| name(vfs, k, src).ok())
        .collect()
}

fn derive(vfs: &dyn Vfs, kind: Kind, src: &Path, cache_dir: &Path) -> Result<PathBuf> {
    let out = cache_dir.join(name(vfs, kind, src)?);
    if out.is_file() {
        return Ok(out);
    }
    std::fs::create_dir_all(cache_dir)?;
    let img = image::load_from_memory(&vfs.read(src)?)
        .with_context(|| format!("decoding {}", src.display()))?;
    // Write then rename, so a concurrent request never serves half a file.
    let mut tmp = tempfile::NamedTempFile::new_in(cache_dir)?;
    let image = match kind {
        Kind::Card => img
            .resize_to_fill(CARD_W, CARD_H, FilterType::Triangle)
            .to_rgb8()
            .into(),
        Kind::Hero => img
            .resize_to_fill(HERO_W, HERO_H, FilterType::Triangle)
            .to_rgb8()
            .into(),
        Kind::Still => img
            .resize_to_fill(STILL_W, STILL_H, FilterType::Triangle)
            .to_rgb8()
            .into(),
        // Keep transparency; never enlarge.
        Kind::Logo => {
            let fitted = if img.width() > LOGO_W || img.height() > LOGO_H {
                img.resize(LOGO_W, LOGO_H, FilterType::Triangle)
            } else {
                img
            };
            fitted.to_rgba8().into()
        }
    };
    let format = if matches!(kind, Kind::Logo) {
        ImageFormat::Png
    } else {
        ImageFormat::Jpeg
    };
    let mut writer = BufWriter::new(tmp.as_file_mut());
    image::DynamicImage::write_to(&image, &mut writer, format)?;
    std::io::Write::flush(&mut writer)?;
    drop(writer);
    tmp.persist(&out)?;
    Ok(out)
}

pub fn card(vfs: &dyn Vfs, src: &Path, cache_dir: &Path) -> Result<PathBuf> {
    derive(vfs, Kind::Card, src, cache_dir)
}

pub fn hero(vfs: &dyn Vfs, src: &Path, cache_dir: &Path) -> Result<PathBuf> {
    derive(vfs, Kind::Hero, src, cache_dir)
}

pub fn logo(vfs: &dyn Vfs, src: &Path, cache_dir: &Path) -> Result<PathBuf> {
    derive(vfs, Kind::Logo, src, cache_dir)
}

pub fn still(vfs: &dyn Vfs, src: &Path, cache_dir: &Path) -> Result<PathBuf> {
    derive(vfs, Kind::Still, src, cache_dir)
}
