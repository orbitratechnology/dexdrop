//! Runs DexDrop directly on this machine's desktop backend (`cargo run`).
//! `nsh run` and `nsh package` build their own runners from `nsh.json`.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    // From info up, as `nsh run` shows (RUST_LOG still overrides it).
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<dexdrop_app::App>()),
        platform::AppOptions {
            title: "DexDrop".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: "dev.dexdrop.app".to_owned(),
            size: (1040, 720),
            // As the packaged runners: Settings' "Open at login" works.
            login_item: true,
            asset_base: dexdrop_app::dev_assets()
                .map(nsh_core::image::loader::AssetBase::Directory),
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn main() {
    // Phones and the web start the root from nsh.json through `nsh run` /
    // `nsh package`; this binary is only for desktops.
}
