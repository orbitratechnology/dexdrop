//! A frame of a local video file to show for it (a poster), made by the
//! system's own thumbnailer: Android's `ThumbnailUtils`, Windows' shell
//! thumbnails (`StorageFile`), the Mac's Quick Look (`qlmanage`), and on
//! Linux the desktop's video thumbnailer where one is installed. Videos in
//! the phone's library have the library's own thumbnails
//! (`AssetProvider::thumbnail`); this is for files.
//!
//! Posters are kept in `cache`, one per file version (its path, size and
//! modification time). Blocks: call it off the UI thread.

use std::path::{Path, PathBuf};

/// The poster of the video at `path`, at most `px` on its longer side,
/// kept in `cache`; `None` where the system cannot make one.
pub fn video_poster(path: &Path, cache: &Path, px: u32) -> Option<PathBuf> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let dir = cache.join("posters");
    let stem = key(path, &meta, px);
    for ext in ["jpg", "png", "bmp"] {
        let made = dir.join(format!("{stem}.{ext}"));
        if made.metadata().is_ok_and(|m| m.len() > 0) {
            return Some(made);
        }
    }
    std::fs::create_dir_all(&dir).ok()?;
    make(path, &dir, &stem, px)
}

/// The poster's name: the file's version and the size asked for.
fn key(path: &Path, meta: &std::fs::Metadata, px: u32) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(path.to_string_lossy().as_bytes());
    hasher.update(&meta.len().to_le_bytes());
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    hasher.update(&modified.to_le_bytes());
    hasher.update(&px.to_le_bytes());
    hasher.finalize().to_hex()[..32].to_owned()
}

#[cfg(target_os = "android")]
fn make(path: &Path, dir: &Path, stem: &str, px: u32) -> Option<PathBuf> {
    let to = dir.join(format!("{stem}.jpg"));
    let made = crate::assets::android::call(
        "videoFrame",
        &[
            &path.to_string_lossy(),
            &px.to_string(),
            &to.to_string_lossy(),
        ],
    )
    .ok()?;
    (!made.is_empty()).then_some(to)
}

#[cfg(target_os = "macos")]
fn make(path: &Path, dir: &Path, stem: &str, px: u32) -> Option<PathBuf> {
    // Quick Look writes `<dir>/<file name>.png`: made in a folder of its
    // own, then named for the cache.
    let work = dir.join(format!("{stem}.work"));
    std::fs::create_dir_all(&work).ok()?;
    let ran = std::process::Command::new("/usr/bin/qlmanage")
        .arg("-t")
        .arg("-s")
        .arg(px.to_string())
        .arg("-o")
        .arg(&work)
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let made = ran.ok().filter(|s| s.success()).and_then(|_| {
        let name = format!("{}.png", path.file_name()?.to_string_lossy());
        let from = work.join(name);
        let to = dir.join(format!("{stem}.png"));
        std::fs::rename(&from, &to).ok().map(|()| to)
    });
    let _ = std::fs::remove_dir_all(&work);
    made
}

#[cfg(target_os = "linux")]
fn make(path: &Path, dir: &Path, stem: &str, px: u32) -> Option<PathBuf> {
    let to = dir.join(format!("{stem}.png"));
    let size = px.to_string();
    // The thumbnailers GNOME's and KDE's file managers use, where present.
    let tries: [(&str, Vec<&std::ffi::OsStr>); 2] = [
        (
            "ffmpegthumbnailer",
            vec![
                "-i".as_ref(),
                path.as_os_str(),
                "-o".as_ref(),
                to.as_os_str(),
                "-s".as_ref(),
                size.as_ref(),
            ],
        ),
        (
            "totem-video-thumbnailer",
            vec![
                "-s".as_ref(),
                size.as_ref(),
                path.as_os_str(),
                to.as_os_str(),
            ],
        ),
    ];
    for (tool, args) in tries {
        let ran = std::process::Command::new(tool)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if ran.is_ok_and(|s| s.success()) && to.metadata().is_ok_and(|m| m.len() > 0) {
            return Some(to.clone());
        }
    }
    None
}

#[cfg(windows)]
fn make(path: &Path, dir: &Path, stem: &str, px: u32) -> Option<PathBuf> {
    use windows::{
        Storage::{FileProperties::ThumbnailMode, StorageFile, Streams::DataReader},
        core::HSTRING,
    };

    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))
        .ok()?
        .join()
        .ok()?;
    let thumb = file
        .GetThumbnailAsyncOverloadDefaultOptions(ThumbnailMode::VideosView, px)
        .ok()?
        .join()
        .ok()?;
    let ext = match thumb.ContentType().ok()?.to_string().as_str() {
        "image/png" => "png",
        "image/bmp" => "bmp",
        _ => "jpg",
    };
    let size = u32::try_from(thumb.Size().ok()?).ok()?;
    let reader = DataReader::CreateDataReader(&thumb).ok()?;
    reader.LoadAsync(size).ok()?.join().ok()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let to = dir.join(format!("{stem}.{ext}"));
    std::fs::write(&to, bytes).ok()?;
    Some(to)
}

#[cfg(not(any(
    target_os = "android",
    target_os = "macos",
    target_os = "linux",
    windows
)))]
fn make(_: &Path, _: &Path, _: &str, _: u32) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::video_poster;

    #[test]
    fn no_poster_for_what_is_not_a_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(video_poster(&dir.path().join("missing.mp4"), dir.path(), 256).is_none());
        assert!(video_poster(dir.path(), dir.path(), 256).is_none());
    }
}
