# Third-party crates, patched

`.cargo/config.toml`'s `[patch.crates-io]` uses these instead of crates.io's.
The patch is there, not in `Cargo.toml`, so that it also reaches the
workspace NSH generates under `app/.nsh/` for the web runtime (CI run 132
built the unpatched crate there while the workspace used the copy).

## nsh-system-controls 0.2.0

The crates.io release (`longbridge/nsh-system-controls`, now
`native-shell/nsh-system-controls`, commit 088ec9c) with one change, in
`Cargo.toml`: its NSH requirement is `0.9` instead of `0.8` (`nsh-core`,
`nsh-platform-ios`, `nsh-platform-android`, and the dev-dependencies);
`Cargo.lock` and `rust-toolchain.toml` left out. The source compiles
against NSH 0.9.0 unchanged.

Why: DexDrop's switch and segmented control on phones are the system's
(`ui::toggle`, `ui::segments`; ADR-010), from this module, and 0.2.0 is its
newest release. With NSH 0.9.0 in the app, 0.2.0 would bring a second
`nsh-core` (0.8) whose components the app's engine does not know.

Remove the copy and the patch once a release requires NSH 0.9.

## getrandom 0.4.3 (removed)

A copy fixed one `cfg` for NSH's web builds (`getrandom_backend =
"custom"` with Iroh's `wasm_js`: `Error::WEB_CRYPTO` named where it was not
defined, CI run 131). getrandom 0.4.4 guards the constant and its arm the
same way, so DexDrop requires 0.4.4 and the copy is gone.
