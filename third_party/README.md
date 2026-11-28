# Third-party crates, patched

`.cargo/config.toml`'s `[patch.crates-io]` uses these instead of crates.io's.
The patch is there, not in `Cargo.toml`, so that it also reaches the
workspace NSH generates under `app/.nsh/` for the web runtime (CI run 132
built the unpatched crate there while the workspace used the copy).

## getrandom 0.4.3

The crates.io release with one change, in `src/error.rs`: the
`Error::WEB_CRYPTO` arm of its description also requires
`not(getrandom_backend = "custom")`.

Why: NSH's web builds (`nsh package --target web`, `nsh test --target web`)
compile with `--cfg getrandom_backend="custom"`, and NSH supplies the
browser's entropy (`__getrandom_v03_custom`, shared by getrandom 0.3 and
0.4). Iroh turns on getrandom's `wasm_js` feature for WebAssembly. With
both, getrandom 0.4.3 selects the custom backend, so the wasm_js module and
its `WEB_CRYPTO` constant are not compiled, but `error.rs` still names the
constant under `feature = "wasm_js"` alone, and the build fails:

    error[E0599]: no associated function or constant named `WEB_CRYPTO`
    found for struct `error::Error`

(CI run 131.) Remove the copy and the patch once a getrandom release
guards that arm the same way.
