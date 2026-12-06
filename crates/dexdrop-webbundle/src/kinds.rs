// Shared by build.rs and the crate (included by both): what each file of
// the page is served as.

/// The media type a browser needs for `path` (`.wasm` must be
/// `application/wasm` to compile while it downloads).
pub fn mime_of(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("wav") => "audio/wav",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        _ => "application/octet-stream",
    }
}

/// Whether a file of the build is left out of the bundle: precompressed
/// copies (each file is gzipped here), source maps and the hosting's own
/// files.
pub fn left_out(path: &str) -> bool {
    path.ends_with(".br")
        || path.ends_with(".gz")
        || path.ends_with(".map")
        || path.ends_with("vercel.json")
        || path.ends_with("robots.txt")
        || path.ends_with("sitemap.xml")
}
