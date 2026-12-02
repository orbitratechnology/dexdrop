//! iOS: transfers going on after the user leaves DexDrop (docs/BACKGROUND.md,
//! ADR-017). iOS suspends an app moments after it leaves the screen and gives
//! no way to listen in the background, so an iPhone cannot be reached with
//! DexDrop closed. What it can do is finish what the user started.
//!
//! - **iOS 26**: while any transfer moves, one *continued processing* task
//!   (`BGContinuedProcessingTask`), submitted as the transfer starts (the
//!   user just pressed Send or Accept, as iOS requires). iOS shows its
//!   title, subtitle and progress (the same words as Android's
//!   notification, from [`crate::background::Model`]) and lets the user
//!   stop it; the app stays running until it completes, or iOS expires it.
//! - **Earlier iOS**, or when iOS declines the task: UIKit's background
//!   task (`beginBackgroundTaskWithName:`), half a minute or so after
//!   leaving, enough to finish a small transfer.
//!
//! Either way a transfer iOS stops is journaled and resumes when DexDrop
//! comes back. `Info.plist` lists the task's identifiers
//! (`BGTaskSchedulerPermittedIdentifiers`: `<bundle>.transfer.*`, in the
//! app's `nsh.json`).

use std::{
    ptr::NonNull,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::{
    AllocAnyThread, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_background_tasks::{
    BGContinuedProcessingTask, BGContinuedProcessingTaskRequest,
    BGContinuedProcessingTaskRequestSubmissionStrategy, BGTask, BGTaskScheduler,
};
use objc2_foundation::{NSBundle, NSProgressReporting, NSString};

use crate::background::{Model, Post, ServiceView};
use crate::{EngineHandle, hub::Hub};

/// An Objective-C object handed between queues.
struct Handed<T>(T);

// SAFETY: BackgroundTasks' objects are made to be used from any queue (the
// launch handler runs on a background queue; progress and completion may be
// reported from any thread).
unsafe impl<T> Send for Handed<T> {}

/// What keeps DexDrop running now.
enum Keep {
    Nothing,
    /// A continued task submitted, its launch to come.
    Asked(String),
    /// A continued task running.
    Running(Handed<Retained<BGContinuedProcessingTask>>),
    /// UIKit's background task (its identifier).
    Grace(usize),
    /// iOS ended what kept DexDrop running; transfers resume on return.
    Over,
}

struct State {
    keep: Keep,
    /// The newest words, for a task that launches after them.
    view: Option<ServiceView>,
}

static COVERED: AtomicBool = AtomicBool::new(false);

/// Whether a continued task keeps DexDrop's transfers going after it leaves
/// the screen (the app then needs no notice asking the user to return).
pub fn covered() -> bool {
    COVERED.load(Ordering::Acquire)
}

fn ns(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

/// The task's words and progress from `view`.
fn report(task: &BGContinuedProcessingTask, view: &ServiceView) {
    // SAFETY: a running task; both may be called from any thread.
    unsafe {
        task.updateTitle_subtitle(&ns(&view.title), &ns(&view.text));
        let progress = task.progress();
        progress.setTotalUnitCount(100);
        progress.setCompletedUnitCount(i64::from(view.percent.unwrap_or(0)));
    }
}

/// `<bundle>.transfer.<n>`, under the identifiers `Info.plist` permits.
fn identifier() -> Option<String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    // The main bundle's identifier, readable from any thread.
    let bundle = NSBundle::mainBundle().bundleIdentifier()?;
    Some(format!(
        "{bundle}.transfer.{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Asks iOS (26+) to keep DexDrop running while transfers move: `true` once
/// submitted. Main thread.
fn ask_continued(state: &Arc<Mutex<State>>, view: &ServiceView) -> bool {
    if AnyClass::get(c"BGContinuedProcessingTaskRequest").is_none() {
        return false; // Before iOS 26.
    }
    let Some(id) = identifier() else {
        return false;
    };
    let launched = state.clone();
    let handler = RcBlock::new(move |task: NonNull<BGTask>| {
        // SAFETY: the task iOS launches for this identifier, a continued one.
        let task: Retained<BGTask> =
            unsafe { Retained::retain(task.as_ptr()) }.expect("iOS passes a task");
        let Ok(task) = task.downcast::<BGContinuedProcessingTask>() else {
            return;
        };
        let expired = launched.clone();
        let on_expiry = RcBlock::new(move || {
            let mut s = expired.lock().unwrap_or_else(|e| e.into_inner());
            if let Keep::Running(task) = std::mem::replace(&mut s.keep, Keep::Over) {
                // SAFETY: completing the expired task, as iOS asks.
                unsafe { task.0.setTaskCompletedWithSuccess(false) };
            }
            COVERED.store(false, Ordering::Release);
        });
        // SAFETY: an expiration handler on a running task.
        unsafe { task.setExpirationHandler(Some(&on_expiry)) };
        let mut s = launched.lock().unwrap_or_else(|e| e.into_inner());
        match (&s.keep, s.view.clone()) {
            // Still wanted: it runs, with the newest words.
            (Keep::Asked(_), Some(view)) => {
                report(&task, &view);
                s.keep = Keep::Running(Handed(task));
            }
            // Over before it launched.
            _ => {
                // SAFETY: completing a task no transfer needs.
                unsafe { task.setTaskCompletedWithSuccess(true) };
            }
        }
    });
    // SAFETY: BackgroundTasks' documented calls; a continued task may be
    // registered after launch, and the identifier is a new one each time.
    unsafe {
        let scheduler = BGTaskScheduler::sharedScheduler();
        if !scheduler.registerForTaskWithIdentifier_usingQueue_launchHandler(
            &ns(&id),
            None,
            &handler,
        ) {
            tracing::info!("background: {id} is not permitted (Info.plist)");
            return false;
        }
        let request = BGContinuedProcessingTaskRequest::initWithIdentifier_title_subtitle(
            BGContinuedProcessingTaskRequest::alloc(),
            &ns(&id),
            &ns(&view.title),
            &ns(&view.text),
        );
        // Now or not at all: a transfer does not wait in a queue.
        request.setStrategy(BGContinuedProcessingTaskRequestSubmissionStrategy::Fail);
        if let Err(err) = scheduler.submitTaskRequest_error(&request) {
            tracing::info!("background: not continued: {}", err.localizedDescription());
            return false;
        }
    }
    state.lock().unwrap_or_else(|e| e.into_inner()).keep = Keep::Asked(id);
    COVERED.store(true, Ordering::Release);
    true
}

/// UIKit's background task: half a minute or so after leaving. Main thread.
fn ask_grace(state: &Arc<Mutex<State>>) {
    let Some(class) = AnyClass::get(c"UIApplication") else {
        return;
    };
    let ended = state.clone();
    let on_expiry = RcBlock::new(move || {
        let mut s = ended.lock().unwrap_or_else(|e| e.into_inner());
        if let Keep::Grace(id) = std::mem::replace(&mut s.keep, Keep::Over) {
            end_grace(id);
        }
    });
    // SAFETY: UIApplication's documented call on the main thread.
    let id: usize = unsafe {
        let app: Option<Retained<AnyObject>> = msg_send![class, sharedApplication];
        let Some(app) = app else {
            return;
        };
        msg_send![
            &*app,
            beginBackgroundTaskWithName: &*ns("DexDrop transfer"),
            expirationHandler: &*on_expiry
        ]
    };
    // UIBackgroundTaskInvalid is 0.
    if id != 0 {
        state.lock().unwrap_or_else(|e| e.into_inner()).keep = Keep::Grace(id);
    }
}

fn end_grace(id: usize) {
    let Some(class) = AnyClass::get(c"UIApplication") else {
        return;
    };
    // SAFETY: ending a background task UIKit gave; safe from any thread.
    unsafe {
        let app: Option<Retained<AnyObject>> = msg_send![class, sharedApplication];
        if let Some(app) = app {
            let _: () = msg_send![&*app, endBackgroundTask: id];
        }
    }
}

/// Ends what keeps DexDrop running: the transfers are over.
fn end(state: &Arc<Mutex<State>>) {
    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
    match std::mem::replace(&mut s.keep, Keep::Nothing) {
        // SAFETY (each): ending what was begun, from any thread.
        Keep::Running(task) => unsafe { task.0.setTaskCompletedWithSuccess(true) },
        Keep::Asked(id) => unsafe {
            BGTaskScheduler::sharedScheduler().cancelTaskRequestWithIdentifier(&ns(&id));
        },
        Keep::Grace(id) => end_grace(id),
        Keep::Nothing | Keep::Over => {}
    }
    s.view = None;
    COVERED.store(false, Ordering::Release);
}

/// What the transfers say now: begin keeping DexDrop running, update the
/// words, or end.
fn show(state: &Arc<Mutex<State>>, view: Option<ServiceView>) {
    let Some(view) = view.filter(ServiceView::transfers) else {
        end(state);
        return;
    };
    let begin = {
        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
        s.view = Some(view.clone());
        match &s.keep {
            Keep::Running(task) => {
                report(&task.0, &view);
                false
            }
            Keep::Nothing => true,
            Keep::Asked(_) | Keep::Grace(_) | Keep::Over => false,
        }
    };
    if begin {
        let state = state.clone();
        DispatchQueue::main().exec_async(move || {
            if !ask_continued(&state, &view) {
                ask_grace(&state);
            }
        });
    }
}

/// Runs the driver beside the engine: its events (from `hub`) keep DexDrop
/// running while transfers move. Ends when the engine stops.
pub fn run(hub: &Hub, _handle: EngineHandle) {
    let state = Arc::new(Mutex::new(State {
        keep: Keep::Nothing,
        view: None,
    }));
    let mut events = hub.subscribe();
    let spawned = std::thread::Builder::new()
        .name("dexdrop-background".into())
        .spawn(move || {
            let mut model = Model::default();
            while let Some(event) = events.blocking_recv() {
                let stopped = matches!(event, dexdrop_core::api::Event::Stopped);
                for post in model.apply(&event) {
                    if let Post::Service(view) = post {
                        show(&state, view);
                    }
                }
                if stopped {
                    end(&state);
                    break;
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("background: no thread: {err}");
    }
}
