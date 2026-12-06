//! Small pictures of an offer's files, for the receiver's question
//! ("Ana wants to send 3 photos", each with its picture): made by the sender
//! after the manifest ([`make`]), read by the receiver ([`show`]).
//!
//! - **What is pictured:** the offer's top-level image files (JPEG, PNG,
//!   WebP, GIF, BMP: what this crate decodes; not HEIC or video), the first
//!   [`MAX_COUNT`], each at most [`MAX_SOURCE_BYTES`], within a time
//!   [`make`] is given, so the question is never kept waiting.
//! - **On the wire:** JPEGs at most [`SIDE`] pixels on the longer side and
//!   [`MAX_BYTES`] long ([`crate::protocol::Message::Previews`]).
//! - **On the receiver**, before anyone accepted: from any device, so not
//!   trusted. Each is decoded here (pure Rust, with limits), checked and
//!   encoded again as a PNG; only that goes to the screen, never the bytes
//!   that came.

use std::{
    io::{Cursor, Read},
    path::Path,
    time::{Duration, Instant},
};

use image::{ImageFormat, ImageReader, Limits};

use crate::{
    manifest::Manifest,
    protocol::{EntryKind, Preview},
};

/// The longer side of a picture, in pixels (three times the 80-point
/// picture a single file shows).
pub const SIDE: u32 = 240;
/// The most a picture on the wire may weigh.
pub const MAX_BYTES: usize = 32 * 1024;
/// How many files are pictured.
pub const MAX_COUNT: usize = 6;
/// The largest file pictured (bigger ones take too long to decode).
pub const MAX_SOURCE_BYTES: u64 = 40 * 1024 * 1024;

/// Whether `name` is an image this crate pictures, by its extension.
pub fn pictured(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
    )
}

/// Pictures of `manifest`'s top-level image files, as many as fit in
/// `budget` (none past it: the offer goes on without them).
pub fn make(manifest: &Manifest, budget: Duration) -> Vec<Preview> {
    let deadline = Instant::now() + budget;
    let mut out = Vec::new();
    for (index, entry) in manifest.entries.iter().enumerate() {
        if out.len() >= MAX_COUNT || Instant::now() >= deadline {
            break;
        }
        let wire = &entry.wire;
        let top = !wire.path.contains('/');
        if wire.kind != EntryKind::File || !top || wire.size > MAX_SOURCE_BYTES {
            continue;
        }
        if !pictured(&wire.path) {
            continue;
        }
        let Some(source) = &entry.source else {
            continue;
        };
        if let Some(jpeg) = picture(source, wire.size) {
            out.push(Preview {
                index: index as u32,
                jpeg,
            });
        }
    }
    out
}

/// One file's picture: read through [`crate::source`] (a reference to a
/// phone's photo included), shrunk and encoded as a JPEG.
fn picture(source: &Path, size: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(size as usize);
    crate::source::open(source)
        .ok()?
        .take(MAX_SOURCE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(SIDE, SIDE).into_rgb8();
    for quality in [72, 55, 40] {
        let mut jpeg = Vec::new();
        let encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), quality);
        image.write_with_encoder(encoder).ok()?;
        if jpeg.len() <= MAX_BYTES {
            return Some(jpeg);
        }
    }
    None
}

/// A picture that came with an offer, made safe to show: decoded here
/// within limits (a JPEG, at most [`SIDE`] on each side and [`MAX_BYTES`]
/// long) and encoded again, as a PNG `data:` URI. `None` for anything
/// else.
pub fn show(jpeg: &[u8]) -> Option<String> {
    if jpeg.len() > MAX_BYTES {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE);
    limits.max_image_height = Some(SIDE);
    limits.max_alloc = Some(4 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgb8();
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        data_encoding::BASE64.encode(&png)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::SourceEntry;
    use crate::protocol::WireEntry;

    fn photo(path: &Path, w: u32, h: u32) {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        img.save(path).unwrap();
    }

    fn entry(dir: &Path, name: &str) -> SourceEntry {
        let source = dir.join(name);
        let size = std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
        SourceEntry {
            wire: WireEntry {
                path: name.into(),
                kind: EntryKind::File,
                size,
                mtime: None,
            },
            source: Some(source),
        }
    }

    #[test]
    fn top_level_photos_are_pictured_small_and_shown_again() {
        let dir = tempfile::tempdir().unwrap();
        photo(&dir.path().join("beach.jpg"), 1200, 800);
        photo(&dir.path().join("plan.png"), 300, 900);
        std::fs::write(dir.path().join("notes.txt"), "hello").unwrap();
        std::fs::write(dir.path().join("broken.jpg"), "not a picture").unwrap();
        let manifest = Manifest {
            entries: ["beach.jpg", "notes.txt", "broken.jpg", "plan.png"]
                .iter()
                .map(|n| entry(dir.path(), n))
                .collect(),
            ..Default::default()
        };
        let made = make(&manifest, Duration::from_secs(10));
        assert_eq!(
            made.iter().map(|p| p.index).collect::<Vec<_>>(),
            vec![0, 3],
            "the photos, not the text or what is no picture"
        );
        for p in &made {
            assert!(p.jpeg.len() <= MAX_BYTES);
            let img = image::load_from_memory(&p.jpeg).unwrap();
            assert!(img.width().max(img.height()) <= SIDE);
            let shown = show(&p.jpeg).unwrap();
            assert!(shown.starts_with("data:image/png;base64,"));
        }
        // No time: no pictures, the offer goes on.
        assert!(make(&manifest, Duration::ZERO).is_empty());
    }

    #[test]
    fn only_a_device_that_speaks_them_gets_pictures() {
        use crate::protocol::{Hello, PREVIEWS_FROM};
        let mut theirs = Hello::new("Old", "linux", None);
        assert!(theirs.takes_previews());
        theirs.protocol = PREVIEWS_FROM - 1;
        assert!(
            !theirs.takes_previews(),
            "an older build neither sends nor reads them"
        );
    }

    #[test]
    fn a_long_list_stops_and_counts_the_rest() {
        use crate::api::RequestItem;
        let entries: Vec<WireEntry> = (0..RequestItem::MAX + 7)
            .map(|i| WireEntry {
                path: format!("f{i}.txt"),
                kind: EntryKind::File,
                size: 1,
                mtime: None,
            })
            .collect();
        let components: Vec<Vec<String>> = entries.iter().map(|e| vec![e.path.clone()]).collect();
        let (items, more) = RequestItem::list(&entries, &components, &[]);
        assert_eq!((items.len(), more), (RequestItem::MAX, 7));
    }

    #[test]
    fn what_came_is_shown_only_as_a_small_jpeg() {
        assert!(show(b"not a jpeg").is_none());
        assert!(show(&vec![0xff; MAX_BYTES + 1]).is_none());
        // Larger than a preview: refused, whatever it holds.
        let big = image::RgbImage::new(SIDE + 1, 10);
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(big)
            .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        assert!(show(&jpeg).is_none());
        // A PNG is not what the wire carries.
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(10, 10))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        assert!(show(&png).is_none());
        assert!(pictured("IMG_1.JPG") && !pictured("clip.mov") && !pictured("photo.heic"));
    }
}
