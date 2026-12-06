//! Pasting what the clipboard holds to send it (Cmd+V, Ctrl+V;
//! docs/ARCHITECTURE.md ADR-022): files copied in Finder, Explorer or a
//! Linux file manager are added to the selection where they are; an image
//! (a screenshot copied to the clipboard) is saved in the staging folder as
//! a PNG (or its own format) and added. Send opens with them, as files
//! dropped on the window do.

use std::path::PathBuf;
use std::sync::Mutex;

use dexdrop_core::api::NoticeKind;
use nsh_core::prelude::*;

use crate::state::{Route, Tab};

/// What a test puts on the clipboard: headless runs cannot fake the
/// system's files and images (NSH answers those reads only on a real
/// platform), so [`paste`] reads this instead while it is set.
static FAKE: Mutex<Option<Clipboard>> = Mutex::new(None);

/// The clipboard's files (`file:` URLs) and image (its type and bytes).
#[derive(Clone, Debug, Default)]
struct Clipboard {
    files: Vec<String>,
    image: Option<ImageBytes>,
}

/// An image on the clipboard: its type ("image/png") and bytes.
pub type ImageBytes = (String, Vec<u8>);

/// Tests: what [`paste`] finds on the clipboard from now on (`files` as
/// `file:` URLs, `image` as its type and bytes); `None` goes back to the
/// system's.
#[doc(hidden)]
pub fn set_clipboard_for_tests(clipboard: Option<(Vec<String>, Option<ImageBytes>)>) {
    *FAKE.lock().unwrap_or_else(|e| e.into_inner()) =
        clipboard.map(|(files, image)| Clipboard { files, image });
}

/// What a test put on the clipboard (its files and image), while it is set.
pub(crate) fn fake() -> Option<(Vec<String>, Option<ImageBytes>)> {
    FAKE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .map(|c| (c.files, c.image))
}

/// Tests: an image written to the clipboard (Universal Clipboard) goes on
/// the test's clipboard while it is set: `true` then.
pub(crate) fn set_fake_image(content: &dexdrop_core::clipboard::ClipContent) -> bool {
    let mut fake = FAKE.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(fake), dexdrop_core::clipboard::ClipContent::Image { mime, bytes }) =
        (fake.as_mut(), content)
    else {
        return false;
    };
    fake.files.clear();
    fake.image = Some((mime.clone(), bytes.clone()));
    true
}

/// Tests: the image on the test's clipboard (what [`set_clipboard_for_tests`]
/// put there, or what came from a device since).
#[doc(hidden)]
pub fn clipboard_image_for_tests() -> Option<ImageBytes> {
    FAKE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|c| c.image.clone())
}

/// Adds what the clipboard holds to the selection and opens Send; says so
/// when there is nothing to send on it. Runs in the window's scope: the
/// reads outlive the key press.
pub fn paste() {
    crate::ui::in_window(|| {
        spawn(async move {
            let clipboard = read().await;
            let mut paths = crate::pages::send::file_paths(&clipboard.files);
            if paths.is_empty()
                && let Some((mime, bytes)) = clipboard.image
            {
                match save_image(&mime, bytes).await {
                    Some(path) => paths.push(path),
                    None => {
                        crate::state::toast(NoticeKind::Error, "Could not paste the image.");
                        return;
                    }
                }
            }
            if paths.is_empty() {
                crate::state::toast(NoticeKind::Info, "Nothing to send on the clipboard.");
                return;
            }
            crate::pages::send::select(paths);
            if !crate::state::showing(Tab::Share, |r| *r == Route::Send) {
                crate::state::open(Tab::Share, Route::Send);
            }
        });
    });
}

/// The clipboard's files, else its image.
async fn read() -> Clipboard {
    let fake = FAKE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(fake) = fake {
        return fake;
    }
    let files = clipboard_files().await;
    if !files.is_empty() {
        return Clipboard { files, image: None };
    }
    let image = clipboard_image().await.and_then(|image| {
        nsh_core::platform::clipboard::decode_data_uri(&image.url)
            .map(|(mime, bytes)| (mime.to_owned(), bytes))
    });
    Clipboard {
        files: Vec::new(),
        image,
    }
}

/// The file name a pasted image is saved as, at `at` (local time):
/// "Pasted image 2026-12-05 at 14.03.07.png", as macOS names screenshots.
pub fn image_name(mime: &str, at: chrono::NaiveDateTime) -> String {
    let ext = match mime {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/tiff" => "tiff",
        "image/bmp" => "bmp",
        "image/heic" => "heic",
        _ => "png",
    };
    format!("Pasted image {}.{ext}", at.format("%Y-%m-%d at %H.%M.%S"))
}

/// Saves the image in a folder of its own in staging (cleaned up by the
/// engine), named for when it was pasted.
async fn save_image(mime: &str, bytes: Vec<u8>) -> Option<PathBuf> {
    let name = image_name(mime, chrono::Local::now().naive_local());
    #[cfg(not(target_arch = "wasm32"))]
    {
        let staging = crate::bridge::state_dir("staging");
        crate::bridge::off_thread(move || {
            let dir = staging.join(dexdrop_core::hex(&dexdrop_core::random_bytes::<6>()));
            std::fs::create_dir_all(&dir).ok()?;
            let path = dexdrop_core::naming::first_free(&dir, &name);
            std::fs::write(&path, bytes).ok()?;
            Some(path)
        })
        .await
        .flatten()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (name, bytes);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::image_name;

    #[test]
    fn pasted_images_are_named_for_when() {
        let at = chrono::NaiveDate::from_ymd_opt(2026, 12, 5)
            .unwrap()
            .and_hms_opt(14, 3, 7)
            .unwrap();
        assert_eq!(
            image_name("image/png", at),
            "Pasted image 2026-12-05 at 14.03.07.png"
        );
        assert_eq!(
            image_name("image/jpeg", at),
            "Pasted image 2026-12-05 at 14.03.07.jpg"
        );
        assert_eq!(
            image_name("image/x-unknown", at),
            "Pasted image 2026-12-05 at 14.03.07.png"
        );
    }
}
