//! The app started at the size a test gives (`EngineConfig::viewport`): on
//! a computer a headless run opens the app's window at the window's own
//! `default_size` (1040 x 720), as the platform does, so the viewport is
//! then set as a person resizing the window would. Phones and browsers
//! take the viewport as it is.

use nsh_core::element::Os;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

pub fn start(config: EngineConfig) -> std::io::Result<Headless> {
    let size = config.viewport;
    let computer = matches!(config.environment.os, Os::MacOs | Os::Windows | Os::Linux);
    let mut app = Headless::start(config)?;
    if computer {
        // Its window is open from the first render on.
        app.first_render().map_err(std::io::Error::other)?;
        app.set_viewport(size).map_err(std::io::Error::other)?;
    }
    Ok(app)
}
