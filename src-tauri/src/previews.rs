//! Small copies of shared pictures, for cards and lists. A page that shows hundreds of originals keeps each one
//! decoded at full size (8 MB for a screenshot of 1920 × 1080), and its memory grew past 1 GB with 400 of them.
//! Made the first time a picture is asked for and kept in the project's `previews` folder, outside the backup:
//! a lost one is made again.

use crate::state::AppState;
use crate::visuals;
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{imageops, ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits, Rgba, RgbaImage};
use std::io::{BufReader, Seek, Write};
use std::path::Path;
use std::sync::Arc;
use tauri::http::Response;
use tokio::sync::Semaphore;

/// The end of a picture's address that asks for the small copy.
const SUFFIX: &str = "/preview";
/// A preview still covers a box of this size: a card 280 wide on a screen that shows two pixels for one. Wider ones
/// load the original (`PREVIEW_WIDTH` in `VisualThumb.svelte`).
const COVER: (u32, u32) = (560, 370);
/// A copy that is hardly smaller than the original isn't worth it.
const WORTH: f64 = 0.75;
/// Memory one picture may take while it is read, with the copy in plain colours. A larger one is shown as it is.
const DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// Real colour profiles are smaller. One that is packed to grow to hundreds of MB doesn't go into the copy.
const PROFILE_BYTES: usize = 4 * 1024 * 1024;
/// Pictures read at once, so that the first visit to a long list takes neither all memory nor every core.
static MAKING: Semaphore = Semaphore::const_new(2);

/// A response for one request, as [`visuals::respond`] gives it. An address that ends in `/preview` gets the small
/// copy, or the original when there is none: an animation, a small picture, or one that can't be read.
pub async fn respond(st: &Arc<AppState>, url_path: &str, range: Option<&str>) -> Response<Vec<u8>> {
    let Some(whole) = url_path.strip_suffix(SUFFIX).filter(|p| !p.starts_with("/design/")) else {
        return visuals::respond(st, url_path, range);
    };
    let (state, id) = (st.clone(), whole.trim_start_matches('/').to_string());
    if let Some(bytes) = preview(state, id).await {
        if let Some((mime, _)) = visuals::sniff(&bytes[..bytes.len().min(64)]) {
            let answer = Response::builder()
                .header("Content-Type", mime)
                .header("X-Content-Type-Options", "nosniff")
                .header("Cache-Control", "private, max-age=31536000, immutable")
                .body(bytes);
            if let Ok(answer) = answer {
                return answer;
            }
        }
    }
    visuals::respond(st, whole, range)
}

async fn preview(st: Arc<AppState>, id: String) -> Option<Vec<u8>> {
    let visual = st.store.visual(&id).ok()?;
    if !matches!(visual.mime.as_str(), "image/png" | "image/jpeg" | "image/webp") {
        return None;
    }
    let folder = visuals::preview_dir(&st.paths.data, &visual.project_id);
    let kept = folder.join(&visual.id);
    if let Ok(bytes) = std::fs::read(&kept) {
        return Some(bytes);
    }
    let original = visuals::dir(&st.paths.data, &visual.project_id).join(&visual.file);
    let _turn = MAKING.acquire().await.ok()?;
    // Another request for it may have had its turn first.
    if let Ok(bytes) = std::fs::read(&kept) {
        return Some(bytes);
    }
    tokio::task::spawn_blocking(move || {
        let bytes = shrink(&original)?;
        keep(&folder, &kept, &bytes);
        // Deleted in the meantime: then nothing would ever remove the copy.
        if st.store.visual(&id).is_err() {
            let _ = std::fs::remove_file(&kept);
        }
        Some(bytes)
    })
    .await
    .ok()?
}

/// Written whole or not at all. Without it the preview is made again next time.
fn keep(folder: &Path, kept: &Path, bytes: &[u8]) {
    let save = || -> std::io::Result<()> {
        // Only beside the pictures: a project deleted in the meantime doesn't get its folder back.
        if !folder.is_dir() {
            std::fs::create_dir(folder)?;
        }
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(bytes)?;
        file.persist(kept)?;
        Ok(())
    };
    let _ = save();
}

/// The picture made small, or None when it should be shown as it is.
fn shrink(path: &Path) -> Option<Vec<u8>> {
    if moves(path)? {
        return None;
    }
    let mut reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    reader.limits(limits());
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let turn = decoder.orientation().ok()?;
    let scale = (COVER.0 as f64 / w as f64).max(COVER.1 as f64 / h as f64);
    if scale > WORTH || decoder.total_bytes().saturating_add(w as u64 * h as u64 * 4) > DECODE_BYTES {
        return None;
    }
    // Colours outside sRGB keep their profile. One for CMYK or grey no longer fits the pixels below.
    let profile = match decoder.original_color_type() {
        image::ExtendedColorType::Cmyk8 => None,
        _ if !decoder.color_type().has_color() => None,
        _ => decoder.icc_profile().ok().flatten().filter(|p| p.len() <= PROFILE_BYTES),
    };
    let whole = DynamicImage::from_decoder(decoder).ok()?;
    let size = |n: u32| ((n as f64 * scale).round() as u32).max(1);
    let clear = whole.color().has_alpha();
    let mut small = if clear {
        DynamicImage::ImageRgba8(shrink_clear(whole.into_rgba8(), size(w), size(h)))
    } else {
        DynamicImage::ImageRgb8(imageops::thumbnail(&whole.into_rgb8(), size(w), size(h)))
    };
    small.apply_orientation(turn);
    let (w, h) = (small.width(), small.height());
    let mut out = Vec::new();
    if clear {
        let mut encoder = PngEncoder::new(&mut out);
        let _ = profile.map(|p| encoder.set_icc_profile(p));
        encoder.write_image(small.as_bytes(), w, h, ColorType::Rgba8.into()).ok()?;
    } else {
        let mut encoder = JpegEncoder::new_with_quality(&mut out, 85);
        let _ = profile.map(|p| encoder.set_icc_profile(p));
        encoder.write_image(small.as_bytes(), w, h, ColorType::Rgb8.into()).ok()?;
    }
    Some(out)
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_alloc = Some(DECODE_BYTES);
    limits
}

/// Each pixel counts by how solid it is. Otherwise the unseen colour of clear pixels darkens soft edges.
fn shrink_clear(mut whole: RgbaImage, w: u32, h: u32) -> RgbaImage {
    for Rgba([r, g, b, a]) in whole.pixels_mut() {
        for c in [r, g, b] {
            *c = ((*c as u32 * *a as u32 + 127) / 255) as u8;
        }
    }
    let mut small = imageops::thumbnail(&whole, w, h);
    for Rgba([r, g, b, a]) in small.pixels_mut().filter(|p| p.0[3] > 0) {
        for c in [r, g, b] {
            *c = ((*c as u32 * 255 + *a as u32 / 2) / *a as u32).min(255) as u8;
        }
    }
    small
}

/// Whether the picture is an animation, which a still copy would stop.
fn moves(path: &Path) -> Option<bool> {
    let mut file = BufReader::new(std::fs::File::open(path).ok()?);
    let mut head = [0u8; 64];
    let n = std::io::Read::read(&mut file, &mut head).ok()?;
    file.rewind().ok()?;
    match visuals::sniff(&head[..n])?.0 {
        "image/png" => image::codecs::png::PngDecoder::with_limits(file, limits()).ok()?.is_apng().ok(),
        "image/webp" => Some(image::codecs::webp::WebPDecoder::new(file).ok()?.has_animation()),
        _ => Some(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewVisual, ProjectInput};
    use image::{GrayImage, Rgb, RgbImage};

    struct Shared {
        _dir: tempfile::TempDir,
        st: Arc<AppState>,
        project: String,
    }

    impl Shared {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let paths = crate::paths::Paths::under(dir.path());
            paths.ensure().unwrap();
            let st = AppState::new(paths, crate::store::Store::in_memory().unwrap(), Default::default());
            let project = st.store.create_project(&ProjectInput { name: "P".into(), short: "pp".into(), ..Default::default() }).unwrap().id;
            Self { _dir: dir, st: Arc::new(st), project }
        }

        fn add(&self, bytes: &[u8]) -> String {
            visuals::add_bytes(&self.st, &self.project, bytes, "progress", "", "You").unwrap().id
        }

        async fn get(&self, id: &str) -> (String, Vec<u8>) {
            let r = respond(&self.st, &format!("/{id}/preview"), None).await;
            assert_eq!(r.status().as_u16(), 200);
            (r.headers()["content-type"].to_str().unwrap().into(), r.into_body())
        }

        fn kept(&self, id: &str) -> std::path::PathBuf {
            visuals::preview_dir(&self.st.paths.data, &self.project).join(id)
        }
    }

    fn png(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        picture.into().write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[tokio::test]
    async fn a_large_picture_gets_a_small_copy_that_is_kept() {
        let s = Shared::new();
        let original = png(RgbImage::from_pixel(1920, 1080, Rgb([200, 40, 40])));
        let id = s.add(&original);
        let (mime, bytes) = s.get(&id).await;
        let small = image::load_from_memory(&bytes).unwrap().into_rgb8();
        assert_eq!((mime.as_str(), small.dimensions()), ("image/jpeg", (658, 370)));
        let Rgb([r, g, b]) = *small.get_pixel(300, 200);
        assert!(r.abs_diff(200) < 6 && g.abs_diff(40) < 6 && b.abs_diff(40) < 6, "{r} {g} {b}");
        assert_eq!(visuals::respond(&s.st, &format!("/{id}"), None).into_body(), original, "the full picture stays as it is");

        // The second time it is read from the folder.
        std::fs::write(s.kept(&id), png(RgbImage::new(3, 2))).unwrap();
        assert_eq!(image::load_from_memory(&s.get(&id).await.1).unwrap().width(), 3);
        visuals::remove(&s.st, &id).unwrap();
        assert!(!s.kept(&id).exists());
        assert_eq!(respond(&s.st, &format!("/{id}/preview"), None).await.status().as_u16(), 404);
    }

    #[tokio::test]
    async fn see_through_and_wide_pictures_stay_sharp_and_see_through() {
        let s = Shared::new();
        let id = s.add(&png(RgbaImage::from_pixel(2568, 764, Rgba([0, 90, 200, 128]))));
        let (mime, bytes) = s.get(&id).await;
        let small = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!((mime.as_str(), small.dimensions(), small.get_pixel(5, 5).0[3]), ("image/png", (1244, 370), 128));
    }

    #[tokio::test]
    async fn soft_edges_keep_their_colour() {
        let s = Shared::new();
        // White stripes on clear pixels, which are stored as black.
        let id = s.add(&png(RgbaImage::from_fn(1680, 1110, |x, _| if x % 3 == 0 { Rgba([255; 4]) } else { Rgba([0; 4]) })));
        let small = image::load_from_memory(&s.get(&id).await.1).unwrap().into_rgba8();
        let Rgba([r, g, b, a]) = *small.get_pixel(200, 200);
        assert!(r > 250 && g > 250 && b > 250 && (60..110).contains(&a), "{r} {g} {b} {a}");
    }

    #[tokio::test]
    async fn a_small_file_that_unpacks_to_a_lot_stays_small() {
        let s = Shared::new();
        // 8,000 x 8,000 in grey: 64 MB as it is, 256 MB more in plain colours.
        let wide = png(GrayImage::new(8_000, 8_000));
        let id = s.add(&wide);
        assert!(s.get(&id).await.1 == wide, "sent whole");
        // Packed colour profiles, over the limit for memory and over the one for profiles.
        for size in [DECODE_BYTES as usize + 1, PROFILE_BYTES + 1] {
            let mut packed = Vec::new();
            let mut encoder = PngEncoder::new(&mut packed);
            encoder.set_icc_profile(vec![0; size]).unwrap();
            encoder.write_image(RgbaImage::new(1_600, 1_200).as_raw(), 1_600, 1_200, ColorType::Rgba8.into()).unwrap();
            let id = s.add(&packed);
            let bytes = s.get(&id).await.1;
            let mut copy = ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().unwrap().into_decoder().unwrap();
            assert_eq!((copy.dimensions(), copy.icc_profile().unwrap()), ((560, 420), None));
        }
    }

    #[test]
    fn a_deleted_project_does_not_get_its_folder_back() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("gone/previews");
        keep(&folder, &folder.join("x"), b"y");
        assert!(!dir.path().join("gone").exists());
    }

    #[tokio::test]
    async fn what_has_no_small_copy_is_sent_whole() {
        let s = Shared::new();
        let broken = [b"\x89PNG\r\n\x1a\n".as_slice(), &[7; 300]].concat();
        // An animation would stand still, and a small picture gains nothing.
        for bytes in [broken, b"GIF89a and the rest".to_vec(), png(RgbImage::new(640, 400)), b"\x1a\x45\xdf\xa3....webm".to_vec()] {
            let id = s.add(&bytes);
            assert_eq!(s.get(&id).await.1, bytes);
            assert!(!s.kept(&id).exists());
        }
        for path in ["/not-an-id/preview", "/../../etc/passwd/preview", "/preview"] {
            assert_eq!(respond(&s.st, path, None).await.status().as_u16(), 404, "{path}");
        }
    }

    #[tokio::test]
    async fn a_photo_taken_sideways_is_turned() {
        let s = Shared::new();
        let mut photo = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut photo, 90);
        // Exif with one entry: orientation 6, a quarter turn.
        encoder.set_exif_metadata(b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec()).unwrap();
        encoder.write_image(RgbImage::new(1600, 1200).as_raw(), 1600, 1200, ColorType::Rgb8.into()).unwrap();
        let id = s.add(&photo);
        let small = image::load_from_memory(&s.get(&id).await.1).unwrap();
        assert_eq!((small.width(), small.height()), (420, 560));
    }

    #[test]
    fn a_visual_of_another_type_is_never_read_as_a_picture() {
        let s = Shared::new();
        let st = &s.st;
        st.store.add_visual(NewVisual { id: "x", project_id: &s.project, thread_id: None, kind: "final", caption: "", file: "x.glb", mime: "model/gltf-binary", by_label: "", by_backend: "user" }).unwrap();
        assert!(tauri::async_runtime::block_on(preview(st.clone(), "x".into())).is_none());
    }
}
