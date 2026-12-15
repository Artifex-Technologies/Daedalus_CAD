//! Raster image loading (JPEG, PNG, TIFF, BMP/DIB via the `image` crate).
//! PSD loads the flattened composite only. PDF is tracked in the README.
//! A model's texture images (DAE, FBX) are read as their average colour, from the model's folder down only.

use crate::IoError;
use daedalus_core::Paint;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};

pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}

pub fn load_raster(path: &Path) -> Result<Raster, IoError> {
    let is_psd = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("psd"));
    if is_psd {
        let bytes = std::fs::read(path)?;
        let psd = psd::Psd::from_bytes(&bytes).map_err(|e| IoError::Parse(e.to_string()))?;
        return Ok(Raster { width: psd.width(), height: psd.height(), rgba8: psd.rgba() });
    }
    let img = image::open(path).map_err(|e| IoError::Parse(e.to_string()))?.into_rgba8();
    Ok(Raster { width: img.width(), height: img.height(), rgba8: img.into_raw() })
}

/// The largest image file a texture's average colour is taken from.
const MAX_IMAGE_BYTES: u64 = 128 << 20;

/// A model's folder as a place to look in: an empty one (a file in the working folder) is `.`.
fn here(folder: &Path) -> &Path {
    if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    }
}

/// The file a texture's relative name (either slash, taken as it is: a space at either end is part of it) gives when it
/// lies in `folder` (the model's own) or a folder inside it. An absolute path, a drive or scheme (`C:`, `file:`) or a `..`
/// is not followed: a file read for a model stays beside it.
pub(crate) fn texture_path(folder: &Path, relative: &str) -> Option<PathBuf> {
    let relative = relative.replace('\\', "/");
    if relative.is_empty() || relative.contains(':') {
        return None;
    }
    let rel = Path::new(&relative);
    rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| here(folder).join(rel))
}

/// The colour the image file at `path` (from [`texture_path`]) averages to, as [`average_colour`] gives it; None when it is
/// not a regular file of at most `MAX_IMAGE_BYTES`, or is a link in `folder` that leads out of it.
pub(crate) fn texture_file_colour(folder: &Path, path: &Path) -> Option<Paint> {
    let inside = std::fs::canonicalize(path).ok()?.starts_with(std::fs::canonicalize(here(folder)).ok()?);
    let meta = std::fs::metadata(path).ok()?;
    if !inside || !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return None;
    }
    average_colour(&std::fs::read(path).ok()?)
}

/// The colour an image file's bytes average to, each pixel weighed by how opaque it is; None when it is not an image
/// Daedalus reads (PNG, JPEG, TIFF, BMP), or is wholly transparent.
pub(crate) fn average_colour(bytes: &[u8]) -> Option<Paint> {
    let image = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.decode().ok()?.into_rgba8();
    let mut sum = [0u64; 4];
    for p in image.pixels() {
        let a = u64::from(p[3]);
        for k in 0..3 {
            sum[k] += u64::from(p[k]) * a;
        }
        sum[3] += a;
    }
    if sum[3] == 0 {
        return None;
    }
    let c = |s: u64| (s as f64 / sum[3] as f64).round() as u8;
    Some(Paint::from([c(sum[0]), c(sum[1]), c(sum[2])]))
}
