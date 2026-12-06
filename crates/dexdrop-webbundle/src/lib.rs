//! The browser page inside the native apps (ADR-028): the app's own web
//! build, embedded at build time from `DEXDROP_WEB_BUNDLE` (see build.rs)
//! and served by the engine to a browser on the local network, which opens
//! `http://<this device>:<port>` with no internet.

include!("kinds.rs");

/// One file of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asset {
    /// Where it is served: `/index.html`, `/browser.4f2a.js`.
    pub path: &'static str,
    pub mime: &'static str,
    /// Its bytes, gzipped (every browser takes `Content-Encoding: gzip`;
    /// Brotli is offered only over HTTPS).
    pub gz: &'static [u8],
}

/// The page, empty in a build made without it.
pub static BUNDLE: &[Asset] = include!(concat!(env!("OUT_DIR"), "/bundle.rs"));

/// Whether this build has the page.
pub fn present() -> bool {
    BUNDLE.iter().any(|a| a.path == "/index.html")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_served_as_browsers_need() {
        assert_eq!(mime_of("/browser.4f2a.wasm"), "application/wasm");
        assert_eq!(mime_of("/index.HTML"), "text/html; charset=utf-8");
        assert_eq!(mime_of("/nsh.js"), "text/javascript; charset=utf-8");
        assert_eq!(
            mime_of("/manifest.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(mime_of("/blob"), "application/octet-stream");
        assert!(left_out("browser.wasm.br") && left_out("index.html.gz"));
        assert!(!left_out("index.html"));
    }

    #[test]
    fn a_build_without_the_page_says_so() {
        // Tests build without DEXDROP_WEB_BUNDLE.
        if std::env::var_os("DEXDROP_WEB_BUNDLE").is_none() {
            assert!(BUNDLE.is_empty() && !present());
        }
    }
}

#[cfg(test)]
mod embedded {
    use std::io::Read;

    /// Built with `DEXDROP_WEB_BUNDLE` set to a folder: each file there
    /// (not the precompressed copies) is served, gzipped, from its path.
    #[test]
    fn a_build_with_the_page_serves_each_file() {
        let Some(root) = std::env::var_os("DEXDROP_WEB_BUNDLE") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        assert!(super::present());
        for asset in super::BUNDLE {
            assert!(!super::left_out(asset.path), "{}", asset.path);
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(asset.gz)
                .read_to_end(&mut plain)
                .unwrap();
            let on_disk = std::fs::read(root.join(&asset.path[1..])).unwrap();
            assert_eq!(plain, on_disk, "{}", asset.path);
            assert_eq!(asset.mime, super::mime_of(asset.path));
        }
    }
}
