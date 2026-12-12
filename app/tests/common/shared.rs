//! Which views moved as one end of a shared transition (docs/animation,
//! "Shared elements"; `ui::shared_bounds`): NSH pairs a view leaving and
//! one coming in the same update with the same key, and sends the new
//! view's frame under a layout animation with its `sharedTransition`. The
//! headless engine mounts what a platform would get, so the move shows in
//! the batches: a `LayoutAnimation` whose update is the app's shared
//! motion, then the view's `Frame`. The views are found by test id, which
//! each view's props carry.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use nsh_core::{
    MountItem, NodeId,
    element::{LayoutTransition, Spring},
};
use nsh_testing::Headless;

/// The app's shared motion (`ui::motion::shared`, private to the app): the
/// radar's spring (`motion::SLOW`, 360 ms), damped to 0.9.
pub fn shared_motion() -> LayoutTransition {
    LayoutTransition::spring(Spring::new(360.0).damping_ratio(0.9))
}

#[derive(Default)]
struct Seen {
    /// The views carrying each test id, newest last.
    ids: HashMap<String, Vec<NodeId>>,
    /// The views whose frame came under the shared motion.
    moved: Vec<NodeId>,
}

/// Watches the batches an app mounts for shared moves.
pub struct Moves(Arc<Mutex<Seen>>);

impl Moves {
    pub fn watch(app: &mut Headless) -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let into = seen.clone();
        let shared = shared_motion();
        app.observe(move |_, batch| {
            let mut seen = into.lock().unwrap();
            let mut animating = None;
            for item in &batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = &props.test_id {
                            seen.ids.entry(test_id.to_string()).or_default().push(*id);
                        }
                    }
                    MountItem::LayoutAnimation(a) => animating = a.update,
                    MountItem::Frame { id, .. } if animating == Some(shared) => {
                        seen.moved.push(*id)
                    }
                    _ => {}
                }
            }
        });
        Moves(seen)
    }

    /// Whether the newest view with `test_id` moved from where its pair
    /// showed.
    pub fn moved(&self, test_id: &str) -> bool {
        let seen = self.0.lock().unwrap();
        let Some(id) = seen.ids.get(test_id).and_then(|ids| ids.last()) else {
            return false;
        };
        seen.moved.contains(id)
    }
}
