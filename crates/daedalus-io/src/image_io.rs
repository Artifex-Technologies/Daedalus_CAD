//! Raster image loading (JPEG, PNG, TIFF, BMP/DIB, TGA and DDS of DXT blocks via the `image` crate; PSD's composite, 8-bit
//! RGB or greyscale, via the `psd` crate). PDF is tracked in the README.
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
        return psd_raster(&bytes)
            .ok_or_else(|| IoError::Unsupported("a PSD whose composite is not whole, or not 8-bit RGB or greyscale, raw or RLE".into()));
    }
    let img = image::open(path).map_err(|e| IoError::Parse(e.to_string()))?.into_rgba8();
    Ok(Raster { width: img.width(), height: img.height(), rgba8: img.into_raw() })
}

/// The most pixels a PSD's composite may have: four bytes each, as much as the `image` crate's own limit (512 MiB) lets it
/// decode of the other formats.
const MAX_PSD_PIXELS: u64 = (512 << 20) / 4;

/// The composite image of a PSD file (8-bit RGB or greyscale, raw or RLE), through the `psd` crate, with the transparency
/// the file gives it: the first channel after the colours when the layer count is negative, as the format's specification
/// says (another channel there is an alpha channel of its own, a saved selection say, and not read). The crate panics on a
/// damaged file (a section or channel cut short, ZIP compression) and reads channels by their number alone, so the header
/// and the composite are checked here first, and the crate is given the header and the channels to read alone (red, green,
/// blue and the transparency; a greyscale's one channel as all three), without the sections before them.
fn psd_raster(bytes: &[u8]) -> Option<Raster> {
    let be16 = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let be32 = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    // the header: signature, version 1, six reserved bytes, then the channels, height, width, depth and colour mode
    let (channels, height, width) = (usize::from(be16(12)?), be32(14)?, be32(18)?);
    let (colours, read_as_rgb): (usize, [usize; 3]) = match be16(24)? {
        1 => (1, [0; 3]),
        3 => (3, [0, 1, 2]),
        _ => return None,
    };
    let pixels = u64::from(width) * u64::from(height);
    if !bytes.starts_with(b"8BPS") || be16(4)? != 1 || be16(22)? != 8 || channels < colours || pixels == 0 || pixels > MAX_PSD_PIXELS {
        return None;
    }
    // the colour mode data, the image resources and the layers, each its length and then that many bytes
    let resources = 30 + be32(26)? as usize;
    let layers = resources + 4 + be32(resources)? as usize;
    let composite = layers + 4 + be32(layers)? as usize;
    // the layers' section starts with its layer info's length and then the layer count
    let negative = be32(layers)? >= 6 && be32(layers + 4)? >= 2 && (be16(layers + 8)? as i16) < 0;
    let transparent = negative && channels > colours;
    let picked: Vec<usize> = read_as_rgb.into_iter().chain(transparent.then_some(colours)).collect();

    let mut psd = bytes[..26].to_vec();
    psd[12..14].copy_from_slice(&(picked.len() as u16).to_be_bytes());
    psd[24..26].copy_from_slice(&3u16.to_be_bytes());
    // no colour mode data, image resources or layers
    psd.extend_from_slice(&[0; 12]);
    let (rows, size) = (height as usize, pixels as usize);
    match be16(composite)? {
        // raw: each channel's rows one after another
        0 => {
            psd.extend_from_slice(&[0, 0]);
            for &c in &picked {
                let at = composite + 2 + c * size;
                psd.extend_from_slice(bytes.get(at..at + size)?);
            }
        }
        // RLE: the packed length of each row of each channel, then each channel's packed rows
        1 => {
            let lengths = composite + 2;
            let mut at = lengths + channels * rows * 2;
            // a row packs to at most two bytes a pixel (one more for every 128 as they are): a longer one is damage, and would
            // only cost time to decode
            let most = 2 * width as usize;
            // the row lengths and packed rows of each channel up to the last one read
            let mut packed = Vec::new();
            for c in 0..colours + usize::from(transparent) {
                let lens = bytes.get(lengths + c * rows * 2..lengths + (c + 1) * rows * 2)?;
                let n = lens
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| usize::from(u16::from_be_bytes(b)))
                    .try_fold(0, |n, row| (row <= most).then_some(n + row))?;
                packed.push((lens, bytes.get(at..at + n)?));
                at += n;
            }
            psd.extend_from_slice(&[0, 1]);
            for &c in &picked {
                psd.extend_from_slice(packed[c].0);
            }
            for &c in &picked {
                psd.extend_from_slice(packed[c].1);
            }
        }
        _ => return None,
    }
    let rgba8 = psd::Psd::from_bytes(&psd).ok()?.rgba();
    Some(Raster { width, height, rgba8 })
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
    average_colour(&std::fs::read(path).ok()?, Some(path))
}

/// The colour an image file's bytes average to, each pixel weighed by how opaque it is; None when it is not an image
/// Daedalus reads (PNG, JPEG, TIFF, BMP, TGA, DDS of DXT1, DXT3 or DXT5 blocks, PSD as [`psd_raster`] reads it), or is
/// wholly transparent. The bytes say which kind of image they are; a TGA, whose bytes carry no mark of their kind, is known
/// by its file's `name`.
pub(crate) fn average_colour(bytes: &[u8], name: Option<&Path>) -> Option<Paint> {
    let rgba = if bytes.starts_with(b"8BPS") {
        psd_raster(bytes)?.rgba8
    } else {
        let mut reader = image::ImageReader::new(Cursor::new(bytes));
        if let Some(format) = name.and_then(|n| image::ImageFormat::from_path(n).ok()) {
            reader.set_format(format);
        }
        reader.with_guessed_format().ok()?.decode().ok()?.into_rgba8().into_raw()
    };
    let mut sum = [0u64; 4];
    for p in rgba.as_chunks::<4>().0 {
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn purple() -> Option<Paint> {
        Some(Paint::from([128, 0, 128]))
    }

    /// Pixels as a 32-bit TGA stores them: blue, green, red, alpha.
    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const CLEAR_GREEN: [u8; 4] = [0, 255, 0, 0];

    /// A TGA one row high of 32-bit pixels, `packed` as the file stores them: raw, or run-length encoded.
    fn tga(width: u16, run_length: bool, packed: &[u8]) -> Vec<u8> {
        // no image id or colour map; true colour, raw (2) or run-length encoded (10)
        let mut b = vec![0, 0, if run_length { 10 } else { 2 }, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        b.extend(width.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        // 32 bits a pixel, 8 of them alpha, the first row at the top
        b.extend([32, 0x28]);
        b.extend_from_slice(packed);
        b
    }

    /// A TGA that averages to purple. Raw: red, blue and a green that is wholly transparent. Run-length encoded: red twice
    /// (a run), blue and the green as they are, then blue once more (a run of one).
    pub(crate) fn purple_tga(run_length: bool) -> Vec<u8> {
        if run_length {
            tga(5, true, &[&[0x81][..], &RED, &[0x01], &BLUE, &CLEAR_GREEN, &[0x80], &BLUE].concat())
        } else {
            tga(3, false, &[RED, BLUE, CLEAR_GREEN].concat())
        }
    }

    /// A DDS of one 4 x 4 block of `code`: the block's `alpha` (none in DXT1, eight bytes in DXT3 and DXT5), then its
    /// colours, red and blue, eight pixels each, which average to purple when they are opaque.
    fn dds(code: &[u8; 4], alpha: &[u8]) -> Vec<u8> {
        let mut b = b"DDS ".to_vec();
        // the header's size, its flags (caps, height, width, pixel format), height, width, size of the data, depth and mipmaps,
        // then eleven reserved words
        for v in [124u32, 0x1007, 4, 4, 8 + alpha.len() as u32, 0, 0] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 44]);
        // the pixel format: its size, its flags (a four-character code), the code, then a bit count and masks not used
        b.extend(32u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend(code);
        b.extend([0; 20]);
        // caps (a texture), three more caps words and a reserved one
        b.extend(0x1000u32.to_le_bytes());
        b.extend([0; 16]);
        // the block: its alpha, then red and blue in RGB 565 and two bits a pixel, the first eight red (0) and the last eight
        // blue (1)
        b.extend(alpha);
        b.extend(0xF800u16.to_le_bytes());
        b.extend(0x001Fu16.to_le_bytes());
        b.extend([0, 0, 0x55, 0x55]);
        b
    }

    pub(crate) fn purple_dds() -> Vec<u8> {
        dds(b"DXT1", &[])
    }

    /// An 8-bit PSD 2 x 2 in colour mode `mode` (1 greyscale, 3 RGB, 4 CMYK), each channel's four bytes (two rows of two), raw
    /// or RLE (PackBits), with an image resource the reader passes over, and a layer section giving the layer count `layers`
    /// when there is one.
    fn psd(mode: u16, channels: &[[u8; 4]], rle: bool, layers: Option<i16>) -> Vec<u8> {
        let mut b = b"8BPS".to_vec();
        b.extend(1u16.to_be_bytes());
        b.extend([0; 6]);
        b.extend((channels.len() as u16).to_be_bytes());
        b.extend(2u32.to_be_bytes());
        b.extend(2u32.to_be_bytes());
        b.extend(8u16.to_be_bytes());
        b.extend(mode.to_be_bytes());
        // no colour mode data; one image resource (its signature, id 1005, an empty name and no data)
        b.extend(0u32.to_be_bytes());
        b.extend(12u32.to_be_bytes());
        b.extend(b"8BIM");
        b.extend(1005u16.to_be_bytes());
        b.extend([0; 6]);
        match layers {
            // the section's length, its layer info's length, then the count (the layers themselves left out)
            Some(n) => {
                b.extend(6u32.to_be_bytes());
                b.extend(2u32.to_be_bytes());
                b.extend(n.to_be_bytes());
            }
            None => b.extend(0u32.to_be_bytes()),
        }
        if rle {
            // a row of two bytes the same as a run, else as they are
            let row = |r: &[u8]| if r[0] == r[1] { vec![0xFF, r[0]] } else { vec![1, r[0], r[1]] };
            let rows: Vec<Vec<u8>> = channels.iter().flat_map(|c| [row(&c[..2]), row(&c[2..])]).collect();
            b.extend(1u16.to_be_bytes());
            for r in &rows {
                b.extend((r.len() as u16).to_be_bytes());
            }
            b.extend(rows.concat());
        } else {
            b.extend(0u16.to_be_bytes());
            b.extend(channels.concat());
        }
        b
    }

    /// A PSD of red, blue, red and blue.
    pub(crate) fn purple_psd() -> Vec<u8> {
        psd(3, &[[255, 0, 255, 0], [0; 4], [0, 255, 0, 255]], true, None)
    }

    #[test]
    fn a_tga_raw_or_run_length_encoded_is_known_by_its_files_name_and_averaged() {
        for bytes in [purple_tga(false), purple_tga(true)] {
            assert_eq!(average_colour(&bytes, Some(Path::new("tex/brick.tga"))), purple());
            assert_eq!(average_colour(&bytes, Some(Path::new("BRICK.TGA"))), purple());
            // its bytes carry no mark of their kind
            assert_eq!(average_colour(&bytes, None), None);
            assert_eq!(average_colour(&bytes, Some(Path::new("brick"))), None);
        }
        // the bytes' own kind comes before the name
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255])
            .unwrap()
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(average_colour(png.get_ref(), Some(Path::new("brick.tga"))), purple());
    }

    #[test]
    fn a_dds_of_dxt1_dxt3_or_dxt5_blocks_is_known_by_its_bytes_and_averaged() {
        assert_eq!(average_colour(&purple_dds(), None), purple());
        assert_eq!(average_colour(&purple_dds(), Some(Path::new("brick.png"))), purple());
        // DXT3's alpha is four bits a pixel; DXT5's two alphas, then three bits a pixel picking one (0 the first, 1 the
        // second). Opaque, then with the eight blue pixels wholly transparent, which leaves red
        let red = Some(Paint::from([255, 0, 0]));
        for (code, opaque, blue_clear) in [
            (b"DXT3", [0xFF; 8], [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]),
            (b"DXT5", [255, 255, 0, 0, 0, 0, 0, 0], [255, 0, 0, 0, 0, 0x49, 0x92, 0x24]),
        ] {
            assert_eq!(average_colour(&dds(code, &opaque), None), purple(), "{}", String::from_utf8_lossy(code));
            assert_eq!(average_colour(&dds(code, &blue_clear), None), red, "{}", String::from_utf8_lossy(code));
        }
        // block compression the decoder does not have (BC5 here) is not read
        assert_eq!(average_colour(&dds(b"ATI2", &[]), None), None);
    }

    #[test]
    fn a_psd_averages_its_composite_with_the_transparency_its_layer_count_gives() {
        // red, red, blue and green; the green wholly transparent in the fourth channel
        let rgb = [[255, 255, 0, 0], [0, 0, 0, 255], [0, 0, 255, 0]];
        let alpha = [255, 255, 255, 0];
        let with_alpha = [rgb[0], rgb[1], rgb[2], alpha];
        for rle in [false, true] {
            assert_eq!(average_colour(&purple_psd(), None), purple());
            // a negative layer count makes the first channel after the colours the composite's transparency
            assert_eq!(average_colour(&psd(3, &with_alpha, rle, Some(-1)), None), Some(Paint::from([170, 0, 85])));
            // with no layers, or a count that is not negative, it is an alpha channel of its own (a saved selection): every
            // pixel counts
            for layers in [None, Some(1)] {
                assert_eq!(average_colour(&psd(3, &with_alpha, rle, layers), None), Some(Paint::from([128, 64, 64])), "{layers:?}");
            }
            assert_eq!(average_colour(&psd(3, &rgb, rle, Some(-1)), None), Some(Paint::from([128, 64, 64])));
            // greyscale: its one channel is red, green and blue
            let grey = [200, 200, 50, 0];
            assert_eq!(average_colour(&psd(1, &[grey, alpha], rle, Some(-1)), None), Some(Paint::from([150; 3])));
            assert_eq!(average_colour(&psd(1, &[grey], rle, None), None), Some(Paint::from([113; 3])));
        }
    }

    #[test]
    fn a_psd_that_is_damaged_or_not_8_bit_rgb_or_greyscale_gives_no_colour() {
        let rgb = [[255, 255, 0, 0], [0, 0, 0, 255], [0, 0, 255, 0]];
        for rle in [false, true] {
            let good = psd(3, &rgb, rle, Some(-1));
            assert_eq!(average_colour(&good, None), Some(Paint::from([128, 64, 64])));
            // cut short anywhere
            for n in 0..good.len() {
                assert_eq!(average_colour(&good[..n], None), None, "{n} bytes");
            }
            // a section (the image resources) longer than the file
            let mut long = good.clone();
            long[30..34].copy_from_slice(&u32::MAX.to_be_bytes());
            assert_eq!(average_colour(&long, None), None);
            // 16 bits a channel
            let mut deep = good.clone();
            deep[22..24].copy_from_slice(&16u16.to_be_bytes());
            assert_eq!(average_colour(&deep, None), None);
            // CMYK
            assert_eq!(average_colour(&psd(4, &[rgb[0], rgb[1], rgb[2], [0; 4]], rle, None), None), None);
            // an RGB of fewer than three channels
            assert_eq!(average_colour(&psd(3, &rgb[..2], rle, None), None), None);
        }
        // an RLE row longer than any packing of it: the first row of red (the packed rows are the last 14 bytes, after six
        // lengths) behind ten packets that do nothing (-128)
        let mut padded = psd(3, &rgb, true, None);
        let data = padded.len() - 14;
        padded.splice(data..data + 2, [&[0x80; 10][..], &[0xFF, 255]].concat());
        padded[data - 12..data - 10].copy_from_slice(&12u16.to_be_bytes());
        assert_eq!(average_colour(&padded, None), None);
        // compressed with ZIP
        let mut zip = psd(3, &rgb, false, None);
        let at = zip.len() - 12 - 2;
        zip[at..at + 2].copy_from_slice(&2u16.to_be_bytes());
        assert_eq!(average_colour(&zip, None), None);
    }

    #[test]
    fn a_psd_file_loads_as_its_composite() {
        let dir = std::env::temp_dir().join(format!("daedalus-image-io-psd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.psd");
        std::fs::write(&path, purple_psd()).unwrap();
        let r = load_raster(&path).unwrap();
        assert_eq!((r.width, r.height), (2, 2));
        assert_eq!(r.rgba8, [255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255, 0, 0, 255, 255]);
        std::fs::write(&path, &purple_psd()[..40]).unwrap();
        assert!(load_raster(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
