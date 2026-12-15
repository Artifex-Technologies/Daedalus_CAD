//! XYZ and PTS: point clouds as text, one point to a line, its numbers apart by spaces, tabs, commas or semicolons; a line
//! whose numbers are parted by spaces, tabs or semicolons, with a comma between two digits and no decimal point, is written
//! with decimal commas (`1,5 2,5 3,5` or `1,5;2,5;3,5`). A point is `x y z`, then either a colour `r g b` or a normal `nx ny nz` (six
//! numbers: a normal when every point's three are of unit length within 1 %, as normals written to two decimals are, a
//! colour otherwise, as whole numbers 0 to 255 or fractions 0 to 1), or an intensity and a colour (seven:
//! `x y z intensity r g b`, as laser scanners write PTS); with any other count only `x y z` are kept. Every point has as many
//! numbers as the first. A PTS file starts with its number of points and may hold several scans, each after its count: a
//! line of one whole number is a count and is skipped, as are empty lines and comments (`#` or `//`). Lengths are taken as
//! metres, as Daedalus keeps them.

use crate::IoError;
use daedalus_core::scan::PointCloud;

/// How far a normal's length may be from 1.
const UNIT: f64 = 0.01;

/// The words of a line of numbers: parted by spaces, tabs and semicolons, and by commas too unless the line is written with
/// decimal commas (a comma between two digits where something else parts the numbers, and no decimal point), which then
/// become points.
fn words(line: &str) -> Vec<String> {
    let parts: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == ';').filter(|w| !w.is_empty()).collect();
    let decimal_comma = |w: &&str| w.as_bytes().windows(3).any(|t| t[1] == b',' && t[0].is_ascii_digit() && t[2].is_ascii_digit());
    if parts.len() > 1 && !line.contains('.') && parts.iter().any(decimal_comma) {
        parts.iter().map(|w| w.replace(',', ".")).collect()
    } else {
        parts.iter().flat_map(|w| w.split(',')).filter(|w| !w.is_empty()).map(str::to_string).collect()
    }
}

/// The points of an XYZ or PTS file, with their colours or normals when it has them.
pub fn read_points(bytes: &[u8]) -> Result<PointCloud, IoError> {
    let text = std::str::from_utf8(bytes).map_err(|_| IoError::Parse("the point file is not text".into()))?;
    // the byte-order mark some text editors start a file with
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (mut positions, mut extra, mut width) = (Vec::new(), Vec::new(), None);
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let (mut values, mut count) = ([0.0; 7], 0);
        for word in words(line) {
            let x: f64 = word.parse().map_err(|_| IoError::Parse(format!("line {}: \"{word}\" is not a number", number + 1)))?;
            if let Some(v) = values.get_mut(count) {
                *v = x;
            }
            count += 1;
        }
        if count == 1 && values[0].fract() == 0.0 {
            continue;
        }
        if count < 3 {
            return Err(IoError::Parse(format!("line {}: a point needs x, y and z", number + 1)));
        }
        match width {
            None => width = Some(count),
            Some(w) if w != count => {
                return Err(IoError::Parse(format!("line {}: {count} numbers where the first point has {w}", number + 1)));
            }
            Some(_) => {}
        }
        positions.push([values[0], values[1], values[2]]);
        match count {
            6 => extra.push([values[3], values[4], values[5]]),
            7 => extra.push([values[4], values[5], values[6]]),
            _ => {}
        }
    }
    if positions.is_empty() {
        return Err(IoError::Parse("the file holds no points".into()));
    }
    if !positions.iter().flatten().all(|c| c.is_finite()) {
        return Err(IoError::Parse("a point in the file is not a finite number (NaN or an infinity)".into()));
    }
    let mut cloud = PointCloud::new(positions);
    if extra.is_empty() {
        return Ok(cloud);
    }
    let unit = |v: &[f64; 3]| ((v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() - 1.0).abs() <= UNIT;
    if width == Some(6) && extra.iter().all(unit) {
        cloud.normals = Some(extra.iter().map(|v| v.map(|c| c / (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt())).collect());
    } else if extra.iter().flatten().all(|&c| (0.0..=255.0).contains(&c) && c.fract() == 0.0) {
        cloud.colours = Some(extra.iter().map(|v| v.map(|c| c as u8)).collect());
    } else if extra.iter().flatten().all(|&c| (0.0..=1.0).contains(&c)) {
        cloud.colours = Some(extra.iter().map(|v| v.map(|c| (c * 255.0).round() as u8)).collect());
    } else {
        return Err(IoError::Parse("the numbers after x, y and z are neither a colour (0 to 255, or 0 to 1) nor a normal".into()));
    }
    Ok(cloud)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_points_read_with_any_separator() {
        let cloud = read_points(b"# a scan\n0 0 0\n1.5\t2,3\n\n-1;-2 ;-3\r\n").unwrap();
        assert_eq!(cloud, PointCloud::new(vec![[0.0, 0.0, 0.0], [1.5, 2.0, 3.0], [-1.0, -2.0, -3.0]]));
    }

    #[test]
    fn a_colour_or_a_normal_follows_the_point() {
        let colours = read_points(b"0 0 0 255 128 0\n1 0 0 0 0 0\n").unwrap();
        assert_eq!(colours.colours, Some(vec![[255, 128, 0], [0, 0, 0]]));
        assert_eq!(colours.normals, None);
        let fractions = read_points(b"0 0 0 1 0.5 0\n1 0 0 0.2 0.2 0.2\n").unwrap();
        assert_eq!(fractions.colours, Some(vec![[255, 128, 0], [51, 51, 51]]));
        // of unit length on every line: a normal, even where it is whole numbers
        let normals = read_points(b"0 0 0 0 0 1\n1 0 0 0.6 0 -0.8\n").unwrap();
        assert_eq!(normals.normals, Some(vec![[0.0, 0.0, 1.0], [0.6, 0.0, -0.8]]));
        assert_eq!(normals.colours, None);
        // written to two decimals, 0.58 -0.58 0.58 is 1.0046 long: a normal, made unit length
        let rounded = read_points(b"0 0 0 0.58 -0.58 0.58\n1 0 0 0 0 1\n").unwrap().normals.unwrap();
        let third = 1.0 / 3f64.sqrt();
        assert!(rounded[0].iter().zip([third, -third, third]).all(|(a, b)| (a - b).abs() < 1e-12), "{:?}", rounded[0]);
        assert!(read_points(b"0 0 0 300 2 -7\n").unwrap_err().to_string().contains("neither a colour"));
    }

    #[test]
    fn decimal_commas_are_read_where_something_else_parts_the_numbers() {
        let points = vec![[1.5, 2.5, 3.5], [-1.0, 0.25, 2.0]];
        for text in ["1,5 2,5 3,5\n-1 0,25 2\n", "1,5;2,5;3,5\n-1;0,25;2\n", "1,5\t2,5\t3,5\n-1\t0,25\t2\n"] {
            assert_eq!(read_points(text.as_bytes()).unwrap(), PointCloud::new(points.clone()), "{text:?}");
        }
        // commas alone, with a space after them, or beside decimal points, part the numbers
        assert_eq!(read_points(b"1.5,2.5,3.5\n-1, 0.25, 2\n").unwrap(), PointCloud::new(points.clone()));
        assert_eq!(read_points(b"1.5 2,3.5\n-1\t0.25,2\n").unwrap(), PointCloud::new(vec![[1.5, 2.0, 3.5], points[1]]));
    }

    #[test]
    fn a_byte_order_mark_before_the_points_is_skipped() {
        assert_eq!(read_points("\u{feff}0 0 0\n1 1 1\n".as_bytes()).unwrap(), PointCloud::new(vec![[0.0; 3], [1.0; 3]]));
    }

    #[test]
    fn a_pts_file_has_counts_and_an_intensity_before_the_colour() {
        let pts = b"2\n0.5 1 2 -1200 10 20 30\n1 1 1 300 40 50 60\n1\n2 2 2 0 70 80 90\n";
        let cloud = read_points(pts).unwrap();
        assert_eq!(cloud.positions, vec![[0.5, 1.0, 2.0], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]);
        assert_eq!(cloud.colours, Some(vec![[10, 20, 30], [40, 50, 60], [70, 80, 90]]));
        // an intensity alone is not kept
        assert_eq!(read_points(b"1\n0 0 0 -50\n").unwrap(), PointCloud::new(vec![[0.0; 3]]));
    }

    #[test]
    fn a_broken_point_file_is_refused_with_the_reason() {
        let refused = |text: &[u8], why: &str| {
            let e = read_points(text).err().unwrap_or_else(|| panic!("refused: {why}")).to_string();
            assert!(e.contains(why), "{e} does not say {why}");
        };
        refused(b"0 0 0\n1 1\n", "line 2: a point needs x, y and z");
        refused(b"0 0 0\n1 1 1 255 0 0\n", "line 2: 6 numbers where the first point has 3");
        refused(b"0 0 zero\n", "line 1: \"zero\" is not a number");
        refused(b"0 0 nan\n", "not a finite number");
        refused(b"# nothing\n12\n", "no points");
        refused(&[0xff, 0xfe, 0], "not text");
    }
}
