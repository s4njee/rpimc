//! Artwork scaled to the size the UI draws it, cached on disk.
//!
//! Small images keep decoding and memory cheap on a 4 GB Pi (plan.md 4.6).

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use image::imageops::FilterType;

/// Card posters fit the 1080p layout with room for a focus scale-up.
pub const CARD_W: u32 = 240;
pub const CARD_H: u32 = 360;

/// Path of `src` scaled and cropped to card size, creating it if needed. The
/// cache name hashes the source path, size and mtime, so a replaced poster
/// gets a new file and the URL can be cached forever.
pub fn card(src: &Path, cache_dir: &Path) -> Result<PathBuf> {
    let meta = std::fs::metadata(src).with_context(|| format!("reading {}", src.display()))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let mut hasher = DefaultHasher::new();
    (src, meta.len(), mtime).hash(&mut hasher);
    let out = cache_dir.join(format!("card-{:016x}.jpg", hasher.finish()));
    if out.is_file() {
        return Ok(out);
    }
    std::fs::create_dir_all(cache_dir)?;
    let img = image::open(src).with_context(|| format!("decoding {}", src.display()))?;
    let card = img.resize_to_fill(CARD_W, CARD_H, FilterType::Triangle);
    // Write then rename, so a concurrent request never serves half a file.
    let tmp = out.with_extension("tmp");
    card.to_rgb8()
        .save_with_format(&tmp, image::ImageFormat::Jpeg)?;
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}
