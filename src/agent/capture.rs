//! Screenshots of the remote screen for the model: scaled down to fit its image limits and
//! encoded as PNG (docs/ai-computer-use-plan.md §5.4).
//!
//! The pixels are the ones the session already received to show the screen: nothing is
//! captured on the remote side.

use anyhow::{Context as _, bail};
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder as _, Rgba, RgbaImage};

use super::action::{Point, Region};

/// Longest screenshot side sent to the model. Claude takes up to 2576 px but recommends desktop
/// screenshots around 1280x800: fewer tokens per step, and clicks land as accurately.
pub const MAX_LONG_EDGE: u32 = 1280;

/// The AI's pointer as the model sees it: an arrow in screenshot pixels with its tip at the
/// origin, white inside a black edge `POINTER_EDGE` wide on each side of the outline.
const POINTER: [(f32, f32); 7] = [
    (0.0, 0.0),
    (0.0, 17.0),
    (4.0, 13.2),
    (7.0, 20.0),
    (10.0, 18.7),
    (7.0, 12.0),
    (12.0, 12.0),
];
const POINTER_EDGE: f32 = 0.9;
const POINTER_FILL: [u8; 4] = [255, 255, 255, 255];
const POINTER_OUTLINE: [u8; 4] = [0, 0, 0, 255];

/// The remote screen as RGBA pixels, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A PNG for the model and its size in pixels.
#[derive(Debug, Clone)]
pub struct Shot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The size an area of `size` is sent at: shrunk to [`MAX_LONG_EDGE`], never enlarged.
pub fn fit((width, height): (u32, u32)) -> (u32, u32) {
    let long = width.max(height);
    if long <= MAX_LONG_EDGE {
        return (width, height);
    }
    let shrink = |side: u32| {
        let side = u64::from(side) * u64::from(MAX_LONG_EDGE);
        u32::try_from(side.div_ceil(u64::from(long))).map_or(MAX_LONG_EDGE, |side| side.max(1))
    };
    (shrink(width), shrink(height))
}

/// Draws the AI's pointer with its tip on `at`. The session's frames carry no pointer, so
/// without this the model cannot see where its click landed, or how far off it was.
///
/// It is sized for the screenshot: larger on a screen that [`fit`] scales down.
pub fn draw_pointer(pixels: &mut Pixels, at: Point) {
    let (width, height) = (pixels.width as usize, pixels.height as usize);
    if at.x >= pixels.width || at.y >= pixels.height || pixels.rgba.len() != width * height * 4 {
        return;
    }
    #[expect(clippy::cast_precision_loss, reason = "screen sizes")]
    let size = (pixels.width.max(pixels.height) as f32 / MAX_LONG_EDGE as f32).max(1.0);
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a few pixels")]
    let reach = |extent: f32| ((extent + POINTER_EDGE) * size).ceil() as usize;
    let (extent_x, extent_y) = POINTER.iter().fold((0.0f32, 0.0f32), |(x, y), p| (x.max(p.0), y.max(p.1)));
    let (tip_x, tip_y) = (at.x as usize, at.y as usize);
    let left = tip_x.saturating_sub(reach(0.0));
    let top = tip_y.saturating_sub(reach(0.0));
    let right = (tip_x + reach(extent_x) + 1).min(width);
    let bottom = (tip_y + reach(extent_y) + 1).min(height);
    for y in top..bottom {
        for x in left..right {
            // The middle of the pixel, in the arrow's own units from its tip.
            #[expect(clippy::cast_precision_loss, reason = "a few pixels")]
            let point = (
                (x as f32 - tip_x as f32) / size + 0.5 / size,
                (y as f32 - tip_y as f32) / size + 0.5 / size,
            );
            let color = if outline_distance(point) < POINTER_EDGE {
                POINTER_OUTLINE
            } else if inside_pointer(point) {
                POINTER_FILL
            } else {
                continue;
            };
            pixels.rgba[(y * width + x) * 4..][..4].copy_from_slice(&color);
        }
    }
}

/// The arrow's outline as segments, each corner to the next.
fn pointer_segments() -> impl Iterator<Item = ((f32, f32), (f32, f32))> {
    (0..POINTER.len()).map(|index| (POINTER[index], POINTER[(index + 1) % POINTER.len()]))
}

/// How far `point` is from the arrow's outline.
fn outline_distance((x, y): (f32, f32)) -> f32 {
    pointer_segments()
        .map(|((ax, ay), (bx, by))| {
            let (dx, dy) = (bx - ax, by - ay);
            let along = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            (x - ax - dx * along).hypot(y - ay - dy * along)
        })
        .fold(f32::INFINITY, f32::min)
}

/// Whether `point` is within the arrow's outline (even-odd).
fn inside_pointer((x, y): (f32, f32)) -> bool {
    pointer_segments()
        .filter(|((ax, ay), (bx, by))| (*ay > y) != (*by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax))
        .count()
        % 2
        == 1
}

/// The whole screen.
pub fn screenshot(pixels: &Pixels) -> anyhow::Result<Shot> {
    let whole = Region {
        left: 0,
        top: 0,
        right: pixels.width,
        bottom: pixels.height,
    };
    capture(pixels, whole)
}

/// An area of the screen at up to full resolution, sized like a screenshot.
pub fn capture(pixels: &Pixels, region: Region) -> anyhow::Result<Shot> {
    let expected = u64::from(pixels.width) * u64::from(pixels.height) * 4;
    if u64::try_from(pixels.rgba.len()).ok() != Some(expected) || expected == 0 {
        bail!("no screen to capture yet");
    }
    if region.left >= region.right || region.top >= region.bottom || region.right > pixels.width || region.bottom > pixels.height {
        bail!("region {region:?} is not on the {}x{} screen", pixels.width, pixels.height);
    }
    let (row, line) = (pixels.width as usize * 4, region.width() as usize * 4);
    let mut area = Vec::with_capacity(line * region.height() as usize);
    for y in region.top as usize..region.bottom as usize {
        let start = y * row + region.left as usize * 4;
        area.extend_from_slice(&pixels.rgba[start..start + line]);
    }
    let area = RgbaImage::from_raw(region.width(), region.height(), area).context("copy the screen area")?;
    let (width, height) = fit((region.width(), region.height()));
    let area = if (width, height) == (area.width(), area.height()) {
        area
    } else {
        // Catmull-Rom keeps small text legible at a fraction of Lanczos' cost.
        imageops::resize(&area, width, height, FilterType::CatmullRom)
    };
    // The screen is opaque: RGB makes a smaller PNG.
    let rgb: Vec<u8> = area.pixels().flat_map(|Rgba([r, g, b, _])| [*r, *g, *b]).collect();
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Adaptive)
        .write_image(&rgb, width, height, ExtendedColorType::Rgb8)
        .context("encode screenshot")?;
    Ok(Shot { png, width, height })
}

#[cfg(test)]
mod tests {
    use image::{GenericImageView as _, ImageFormat};

    use super::*;

    /// A screen whose pixel at (x, y) is `[x, y, 7, 255]` (sizes up to 256).
    fn screen(width: u32, height: u32) -> Pixels {
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend([u8::try_from(x % 256).unwrap(), u8::try_from(y % 256).unwrap(), 7, 255]);
            }
        }
        Pixels { width, height, rgba }
    }

    fn decode(shot: &Shot) -> image::DynamicImage {
        image::load_from_memory_with_format(&shot.png, ImageFormat::Png).expect("a PNG")
    }

    #[test]
    fn large_screens_shrink_to_the_long_edge_limit() {
        assert_eq!(fit((2560, 1600)), (1280, 800));
        assert_eq!(fit((3840, 2160)), (1280, 720));
        assert_eq!(fit((1600, 2560)), (800, 1280));
        assert_eq!(fit((1024, 768)), (1024, 768));
        assert_eq!(fit((100_000, 1)), (1280, 1));
    }

    #[test]
    fn small_screens_are_sent_as_they_are() {
        let pixels = screen(4, 3);
        let shot = screenshot(&pixels).unwrap();
        assert_eq!((shot.width, shot.height), (4, 3));
        let image = decode(&shot);
        assert_eq!(image.dimensions(), (4, 3));
        assert_eq!(image.get_pixel(3, 2).0, [3, 2, 7, 255]);
    }

    #[test]
    fn a_zoom_shows_the_area_at_full_resolution() {
        let pixels = screen(200, 100);
        let region = Region {
            left: 10,
            top: 20,
            right: 30,
            bottom: 25,
        };
        let shot = capture(&pixels, region).unwrap();
        assert_eq!((shot.width, shot.height), (20, 5));
        assert_eq!(decode(&shot).get_pixel(0, 0).0, [10, 20, 7, 255]);
    }

    #[test]
    fn a_large_screen_is_scaled_down() {
        let pixels = Pixels {
            width: 2560,
            height: 1600,
            rgba: vec![128; 2560 * 1600 * 4],
        };
        let shot = screenshot(&pixels).unwrap();
        assert_eq!((shot.width, shot.height), (1280, 800));
        assert_eq!(decode(&shot).dimensions(), (1280, 800));
    }

    #[test]
    fn the_pointer_is_drawn_with_its_tip_on_the_spot() {
        let mut pixels = Pixels {
            width: 60,
            height: 60,
            rgba: vec![128; 60 * 60 * 4],
        };
        draw_pointer(&mut pixels, Point { x: 20, y: 20 });
        let at = |x: usize, y: usize| pixels.rgba[(y * 60 + x) * 4..][..4].to_vec();
        assert_eq!(at(20, 20), [0, 0, 0, 255], "the tip is the pixel pointed at");
        assert_eq!(at(23, 30), [255, 255, 255, 255], "the arrow's body below the tip");
        for (x, y) in [(18, 18), (20, 18), (18, 20), (26, 21), (40, 40)] {
            assert_eq!(at(x, y), [128; 4], "({x}, {y}) is off the arrow");
        }
    }

    #[test]
    fn the_pointer_grows_with_a_screen_that_is_scaled_down() {
        let mut pixels = Pixels {
            width: 2560,
            height: 100,
            rgba: vec![128; 2560 * 100 * 4],
        };
        draw_pointer(&mut pixels, Point { x: 100, y: 10 });
        let at = |x: usize, y: usize| pixels.rgba[(y * 2560 + x) * 4..][..4].to_vec();
        // Twice the size, so that it is a system pointer's size in the 1280 px screenshot.
        assert_eq!(at(106, 30), [255, 255, 255, 255]);
        assert_eq!(at(100, 10), [0, 0, 0, 255]);
    }

    #[test]
    fn a_pointer_at_the_edge_is_cut_off() {
        let mut pixels = screen(4, 3);
        draw_pointer(&mut pixels, Point { x: 3, y: 2 });
        assert_eq!(pixels.rgba[(2 * 4 + 3) * 4..][..4], [0, 0, 0, 255]);
        assert_eq!(pixels.rgba[..4], [0, 0, 7, 255]);
        // Off the screen: nothing to draw.
        draw_pointer(&mut pixels, Point { x: 9, y: 9 });
    }

    #[test]
    fn no_screen_or_a_region_off_the_screen_is_an_error() {
        let empty = Pixels {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert!(screenshot(&empty).is_err());
        let pixels = screen(4, 3);
        let off = Region {
            left: 2,
            top: 0,
            right: 5,
            bottom: 1,
        };
        assert!(capture(&pixels, off).is_err());
    }
}
