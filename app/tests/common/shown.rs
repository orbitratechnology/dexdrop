//! Waiting for what slides in, such as a sheet's contents: NSH's selectors
//! match what is drawn, and its waits look again only when the app renders
//! or the time is up, not at each frame of a native animation (NSH
//! 0.12.0). So this looks after each `next_change`, which the animations
//! run in too.

use std::time::{Duration, Instant};

use nsh_testing::Headless;

/// How long to wait for a change between two looks.
const LOOK: Duration = Duration::from_millis(50);

/// Waits until a view on screen matches `selector`, `within` at most.
pub fn appears(app: &mut Headless, selector: &str, within: Duration) {
    let deadline = Instant::now() + within;
    while !app.screen().matches(selector).unwrap() {
        assert!(
            Instant::now() < deadline,
            "{selector} never appeared; on screen: {:?}",
            app.screen().texts()
        );
        app.next_change(LOOK).unwrap();
    }
}
