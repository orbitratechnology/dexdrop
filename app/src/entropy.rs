//! The browser's random numbers for getrandom (ADR-012). NSH's web builds
//! select getrandom's custom backend, whose function NSH defines only where
//! its JavaScript engine is linked; a Rust app's web runtime has none, so
//! Iroh's keys (getrandom 0.4) would not link (CI run 133:
//! `undefined symbol: __getrandom_v03_custom`). This defines it with the
//! page's `crypto.getRandomValues`, as getrandom's own browser backend does.

/// getrandom's custom backend (shared by its 0.3 and 0.4 releases): fills
/// `len` bytes at `dest`.
///
/// # Safety
///
/// getrandom calls it with a writable range of exactly `len` bytes.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    if len == 0 {
        return Ok(());
    }
    // SAFETY: getrandom hands a writable range of exactly `len` bytes.
    let dest = unsafe { std::slice::from_raw_parts_mut(dest, len) };
    let crypto = web_sys::window()
        .and_then(|w| w.crypto().ok())
        .ok_or(getrandom::Error::UNSUPPORTED)?;
    // The browser fills at most 65536 bytes a call.
    for chunk in dest.chunks_mut(65536) {
        crypto
            .get_random_values_with_u8_array(chunk)
            .map_err(|_| getrandom::Error::UNSUPPORTED)?;
    }
    Ok(())
}
