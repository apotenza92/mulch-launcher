//! Artwork for games whose launcher keeps no cover art on disk: the game's own
//! icon, extracted by Windows' shell at the largest size available and cached
//! as a PNG so it only costs time once per game.

mod glyph;
pub use glyph::glyph;
use mulch_core::{Art, Game, Launcher};
use std::collections::hash_map::DefaultHasher;
use std::ffi::c_void;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP,
    HGDIOBJ, ReleaseDC,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::core::HSTRING;

const ICON_SIZE: i32 = 256;

/// Gives every game without art its icon, where one can be found. Slow-ish on
/// first run (shell calls), instant afterwards (cached PNGs).
pub fn fill_missing(games: &mut [Game]) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    for game in games.iter_mut() {
        match &game.art {
            None => {
                if let Some(icon) = game.icon_source.as_deref().and_then(cached_icon) {
                    game.art = Some(Art::Icon(icon));
                }
            }
            // Package logos often sit in a sea of transparent padding; trim it
            // so every icon fills its tile the same way.
            Some(Art::Icon(path)) => {
                if let Some(trimmed) = trimmed_png(path) {
                    game.art = Some(Art::Icon(trimmed));
                }
            }
            Some(Art::Cover(_)) => {}
        }
    }
}

/// Windows AppsFolder icon handlers need a single-threaded apartment.
/// GPUI worker threads may already be initialised for a different COM model.
pub fn shortcut_icons(paths: Vec<PathBuf>) -> Vec<(PathBuf, PathBuf)> {
    std::thread::spawn(move || {
        if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
            return Vec::new();
        }
        let icons = paths
            .into_iter()
            .filter_map(|path| {
                let icon = cached_icon(&path)?;
                Some((path, icon))
            })
            .collect();
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }
        icons
    })
    .join()
    .unwrap_or_default()
}

/// Same for launcher buttons.
pub fn fill_launchers(launchers: &mut [Launcher]) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    for launcher in launchers.iter_mut() {
        launcher.icon = match &launcher.icon {
            None => launcher.icon_source.as_deref().and_then(cached_icon),
            Some(path) => trimmed_png(path).or_else(|| Some(path.clone())),
        };
    }
}

/// A copy of an icon at exactly `size` × `size` pixels (fitted and centred,
/// never stretched), cached. Shown at that size it's drawn pixel for pixel,
/// instead of being scaled on screen, which looks blurry and jagged.
pub fn sized(icon: &Path, size: u32) -> Option<PathBuf> {
    let out = cache_dir()?.join(format!("{}-{size}px.png", cache_key(icon)?));
    if out.is_file() {
        return Some(out);
    }
    let image = image::open(icon).ok()?.to_rgba8();
    let (w, h) = image.dimensions();
    let scale = size as f32 / w.max(h) as f32;
    let (fw, fh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    // Scaled with its colours premultiplied by their opacity, so edges don't
    // pick up dark fringes from the transparent pixels around them.
    let mut premultiplied = image;
    for p in premultiplied.pixels_mut() {
        let a = p[3] as f32 / 255.;
        for c in 0..3 {
            p[c] = (p[c] as f32 * a).round() as u8;
        }
    }
    let mut small = image::imageops::resize(&premultiplied, fw, fh, image::imageops::FilterType::Lanczos3);
    for p in small.pixels_mut() {
        let a = p[3] as f32 / 255.;
        if a > 0. {
            for c in 0..3 {
                p[c] = (p[c] as f32 / a).round().min(255.) as u8;
            }
        }
    }
    let mut square = image::RgbaImage::new(size, size);
    image::imageops::overlay(&mut square, &small, ((size - fw) / 2) as i64, ((size - fh) / 2) as i64);
    square.save(&out).ok()?;
    Some(out)
}

/// The poster to draw for `cover`: the file itself when it is 2:3 (to 1%)
/// and has no plain border, else a copy with any plain border (bars of one
/// colour baked into the art) trimmed and cropped to 2:3 around its middle.
/// gpui rounds the corners of an image's own bounds, so a poster that is
/// scaled past its tile loses its rounded corners, and a border shows as a
/// bar. Cached.
pub fn cover_2x3(cover: &Path) -> Option<PathBuf> {
    let out = cache_dir()?.join(format!("{}-cover2.png", cache_key(cover)?));
    if out.is_file() {
        return Some(out);
    }
    let image = image::open(cover).ok()?.to_rgb8();
    let (w, h) = image.dimensions();
    if w < 8 || h < 8 {
        return None;
    }
    let (left, top, right, bottom) = plain_border(&image);
    let (w2, h2) = (w - left - right, h - top - bottom);
    let is_2x3 = (w2 as f32 * 3. - h2 as f32 * 2.).abs() <= h2 as f32 * 2. * 0.01;
    if left + top + right + bottom == 0 && is_2x3 {
        return Some(cover.to_path_buf());
    }
    let (crop_w, crop_h) = if w2 * 3 > h2 * 2 { (h2 * 2 / 3, h2) } else { (w2, w2 * 3 / 2) };
    let (crop_w, crop_h) = (crop_w.clamp(1, w2), crop_h.clamp(1, h2));
    let (x, y) = (left + (w2 - crop_w) / 2, top + (h2 - crop_h) / 2);
    image::imageops::crop_imm(&image, x, y, crop_w, crop_h).to_image().save(&out).ok()?;
    Some(out)
}

/// How many rows or columns of one plain colour each edge of `image` has
/// (left, top, right, bottom), at most a tenth of its size per edge. Only
/// near-black or near-white lines count.
fn plain_border(image: &image::RgbImage) -> (u32, u32, u32, u32) {
    let (w, h) = image.dimensions();
    // A line is plain when it is near black or near white (as bars are, not
    // a sky or a backdrop of the art) and every pixel is within a small step
    // of its first.
    let plain = |pixels: &mut dyn Iterator<Item = &image::Rgb<u8>>| {
        let mut pixels = pixels.peekable();
        let Some(first) = pixels.peek().map(|p| p.0) else { return false };
        let dark_or_light = first.iter().all(|&c| c <= 40) || first.iter().all(|&c| c >= 235);
        dark_or_light && pixels.all(|p| p.0.iter().zip(first).all(|(a, b)| a.abs_diff(b) <= 24))
    };
    let row = |y: u32| plain(&mut (0..w).map(|x| image.get_pixel(x, y)));
    let column = |x: u32| plain(&mut (0..h).map(|y| image.get_pixel(x, y)));
    let count = |limit: u32, is_plain: &dyn Fn(u32) -> bool| (0..limit).take_while(|&i| is_plain(i)).count() as u32;
    let top = count(h / 10, &|i| row(i));
    let bottom = count(h / 10, &|i| row(h - 1 - i));
    let left = count(w / 10, &|i| column(i));
    let right = count(w / 10, &|i| column(w - 1 - i));
    (left, top, right, bottom)
}

/// A portrait backdrop for a game that has only an icon, so its tile looks
/// like a poster: the icon's own colours blurred into a soft glow that fills
/// the tile, darker towards the bottom, with a soft shadow where the icon is
/// drawn on top (centred, `icon_share` of the tile's width). Cached.
pub fn backdrop(icon: &Path, icon_share: f32) -> Option<PathBuf> {
    const WIDTH: u32 = 400;
    const HEIGHT: u32 = 600;
    let out = cache_dir()?.join(format!("{}-backdrop.png", cache_key(icon)?));
    if out.is_file() {
        return Some(out);
    }
    let image = image::open(icon).ok()?.to_rgba8();
    let (w, h) = image.dimensions();

    // Transparent parts take the icon's average colour rather than black.
    let average = average_colour(&image)?;
    let flat = image::RgbImage::from_fn(w, h, |x, y| {
        let p = image.get_pixel(x, y);
        let a = p[3] as f32 / 255.;
        image::Rgb(std::array::from_fn(|c| (p[c] as f32 * a + average[c] * (1. - a)).round() as u8))
    });

    // The middle of the icon at the tile's shape, shrunk to a few blobs of
    // colour and spread back out smoothly.
    let (crop_w, crop_h) = if w * 3 > h * 2 { (h * 2 / 3, h) } else { (w, w * 3 / 2) };
    let (crop_w, crop_h) = (crop_w.clamp(1, w), crop_h.clamp(1, h));
    let middle = image::imageops::crop_imm(&flat, (w - crop_w) / 2, (h - crop_h) / 2, crop_w, crop_h).to_image();
    let tiny = image::imageops::resize(&middle, 4, 6, image::imageops::FilterType::Triangle);
    let soft = image::imageops::resize(&tiny, WIDTH / 8, HEIGHT / 8, image::imageops::FilterType::Triangle);
    let soft = image::imageops::fast_blur(&soft, 4.);
    let glow = image::imageops::resize(&soft, WIDTH, HEIGHT, image::imageops::FilterType::Triangle);

    // The icon's silhouette, blurred, a little below where it's drawn.
    let size = (WIDTH as f32 * icon_share).round() as u32;
    let scale = size as f32 / w.max(h) as f32;
    let (sw, sh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    let silhouette = image::imageops::resize(&image, sw, sh, image::imageops::FilterType::Triangle);
    let mut shadow = image::GrayImage::new(WIDTH, HEIGHT);
    let (left, top) = ((WIDTH - sw) / 2, (HEIGHT - sh) / 2 + HEIGHT / 50);
    for (x, y, p) in silhouette.enumerate_pixels() {
        shadow.put_pixel(left + x, top + y, image::Luma([p[3]]));
    }
    let shadow = image::imageops::fast_blur(&shadow, WIDTH as f32 / 30.);

    let backdrop = image::RgbImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let p = glow.get_pixel(x, y);
        let rgb = p.0.map(|c| c as f32 / 255.);
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        // Richer colour, never brighter than a mid tone (white icons make a
        // grey glow, not a white one), and darkest at the bottom.
        let depth = 0.7 - 0.35 * (y as f32 / HEIGHT as f32);
        let ceiling = (0.5 / luma.max(0.01)).min(1.);
        let shade = 1. - 0.5 * shadow.get_pixel(x, y)[0] as f32 / 255.;
        image::Rgb(rgb.map(|c| {
            let saturated = (luma + (c - luma) * 1.3).clamp(0., 1.);
            (saturated * ceiling * depth * shade * 255.).round() as u8
        }))
    });
    fs::create_dir_all(cache_dir()?).ok()?;
    backdrop.save(&out).ok()?;
    Some(out)
}

/// The average colour of an image's visible pixels.
fn average_colour(image: &image::RgbaImage) -> Option<[f32; 3]> {
    let mut sum = [0f32; 3];
    let mut weight = 0f32;
    for p in image.pixels() {
        let a = p[3] as f32 / 255.;
        for c in 0..3 {
            sum[c] += p[c] as f32 * a;
        }
        weight += a;
    }
    (weight > 0.).then(|| sum.map(|c| c / weight))
}

/// Cache key for a source file: its path and modification time, so an
/// updated game or launcher gets fresh art.
fn cache_key(source: &Path) -> Option<String> {
    let modified = fs::metadata(source).ok()?.modified().ok()?;
    let mut hasher = DefaultHasher::new();
    source.to_string_lossy().to_lowercase().hash(&mut hasher);
    modified.hash(&mut hasher);
    Some(format!("{:016x}", hasher.finish()))
}

/// A copy of a PNG with its transparent border trimmed, cached.
fn trimmed_png(source: &Path) -> Option<PathBuf> {
    let dir = cache_dir()?;
    if source.starts_with(&dir) {
        return None; // already one of ours
    }
    let cached = dir.join(format!("{}-trim.png", cache_key(source)?));
    if cached.is_file() {
        return Some(cached);
    }
    let (width, height, rgba) = read_rgba_png(source)?;
    let (width, height, rgba) = trim_transparent(width, height, &rgba);
    fs::create_dir_all(&dir).ok()?;
    write_png(&cached, width, height, &rgba)?;
    Some(cached)
}

fn read_rgba_png(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(fs::File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).ok()?;
    let pixels = &buffer[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => pixels.to_vec(),
        png::ColorType::GrayscaleAlpha => pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        // No alpha channel means nothing to trim.
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

/// Crops away fully (or almost fully) transparent rows and columns.
fn trim_transparent(width: u32, height: u32, rgba: &[u8]) -> (u32, u32, Vec<u8>) {
    let alpha = |x: u32, y: u32| rgba[((y * width + x) * 4 + 3) as usize];
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    for y in 0..height {
        for x in 0..width {
            if alpha(x, y) > 8 {
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
    }
    if left > right || top > bottom {
        return (width, height, rgba.to_vec());
    }
    let (new_width, new_height) = (right - left + 1, bottom - top + 1);
    let mut out = Vec::with_capacity((new_width * new_height * 4) as usize);
    for y in top..=bottom {
        let start = ((y * width + left) * 4) as usize;
        out.extend_from_slice(&rgba[start..start + (new_width * 4) as usize]);
    }
    (new_width, new_height, out)
}

fn cache_dir() -> Option<PathBuf> {
    mulch_core::paths::cache_dir("icons")
}

/// The cached PNG for an executable's (or .ico's) icon, extracting it on first use.
/// Keyed by path and modification time, so an updated game gets a fresh icon.
fn cached_icon(source: &Path) -> Option<PathBuf> {
    // Launchers often record paths with forward slashes, which the shell's
    // parsing-name lookup rejects.
    let source = PathBuf::from(source.to_string_lossy().replace('/', "\\"));
    let source = source.as_path();
    let key = if source.starts_with("shell:AppsFolder") {
        let mut hash = DefaultHasher::new();
        source.hash(&mut hash);
        format!("app-{:016x}", hash.finish())
    } else {
        cache_key(source)?
    };
    let cached = cache_dir()?.join(format!("{key}-icon.png"));
    if cached.is_file() {
        return Some(cached);
    }

    let (width, height, rgba) = extract_icon(source)?;
    let (width, height, rgba) = trim_transparent(width, height, &rgba);
    fs::create_dir_all(cached.parent()?).ok()?;
    write_png(&cached, width, height, &rgba)?;
    Some(cached)
}

fn extract_icon(source: &Path) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(source.as_os_str()), None).ok()?;
        let bitmap =
            factory.GetImage(SIZE { cx: ICON_SIZE, cy: ICON_SIZE }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let pixels = bitmap_pixels(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        pixels
    }
}

/// Reads a 32-bit bitmap's pixels as straight (non-premultiplied) RGBA.
unsafe fn bitmap_pixels(bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let mut info = BITMAP::default();
        let read =
            GetObjectW(HGDIOBJ(bitmap.0), size_of::<BITMAP>() as i32, Some(&mut info as *mut BITMAP as *mut c_void));
        if read == 0 || info.bmWidth <= 0 || info.bmHeight <= 0 {
            return None;
        }
        let (width, height) = (info.bmWidth, info.bmHeight);

        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        if lines == 0 {
            return None;
        }

        // BGRA, premultiplied alpha -> RGBA, straight alpha.
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2);
            let alpha = px[3] as u32;
            if alpha > 0 && alpha < 255 {
                for channel in &mut px[..3] {
                    *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Some((width as u32, height as u32, pixels))
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Option<()> {
    let file = fs::File::create(path).ok()?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(rgba).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_transparent_border() {
        // 4x4 image with one opaque pixel at (1, 2).
        let mut rgba = vec![0u8; 4 * 4 * 4];
        rgba[((2 * 4 + 1) * 4 + 3) as usize] = 255;
        let (w, h, out) = trim_transparent(4, 4, &rgba);
        assert_eq!((w, h), (1, 1));
        assert_eq!(out[3], 255);
    }
}
