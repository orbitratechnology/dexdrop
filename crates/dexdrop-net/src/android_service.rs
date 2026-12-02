//! Android: what DexDrop shows outside the app, through
//! `android/dev/dexdrop/TransferService.java` (docs/BACKGROUND.md,
//! ADR-017), run beside the engine whether or not the app's screen is
//! open ([`run`], from `crate::keep`):
//!
//! - the foreground service with its notification ([`ServiceView`]): the
//!   transfers' progress with *Pause* or *Resume* and *Stop*, or *Ready to
//!   receive* with *Turn off*. Of type `connectedDevice` (reachable by
//!   nearby devices) and, while files move, `dataSync`, with Wi-Fi locks;
//! - a request's notification with *Accept* and *Decline*, and one when a
//!   transfer ends, both only while the app is not in front;
//! - the buttons pressed, from `TransferActions` (a broadcast receiver
//!   the Java side declares), back as commands.
//!
//! Android starts a foreground service only while the app is in front
//! (Android 12+): the engine starts with the app, and with DexDrop staying
//! reachable the service runs from then on, so transfers that start later,
//! with the app closed, keep it. dexdrop-net's `Cargo.toml` declares the
//! service, the receiver and their permissions.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jni::{JNIEnv, objects::JValue};

use crate::background::{Finished, Model, Post, RequestView, ServiceView, hex_id};
use crate::jvm::{app_class, application, describe, java_vm};
use crate::{EngineHandle, hub::Hub};

const CLASS: &str = "dev.dexdrop.TransferService";
/// Progress updates at most this often (Android drops faster ones).
const PROGRESS_EVERY: Duration = Duration::from_millis(700);

/// Calls `TransferService`'s static `method(signature)` with `args`.
fn call<F>(what: &str, f: F)
where
    F: for<'a> FnOnce(&mut JNIEnv<'a>, &jni::objects::JClass<'a>) -> jni::errors::Result<()>,
{
    let Some(vm) = java_vm() else {
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        return;
    };
    let result = env.with_local_frame(16, |env| -> jni::errors::Result<()> {
        let class = app_class(env, CLASS)?;
        f(env, &class)
    });
    if let Err(err) = result {
        tracing::warn!("transfer service ({what}): {}", describe(&mut env, err));
    }
}

/// Shows `view` (starting the service), or stops the service.
fn service(view: Option<&ServiceView>) {
    let Some(view) = view else {
        call("hide", |env, class| {
            env.call_static_method(
                class,
                "hide",
                "(Landroid/content/Context;)V",
                &[JValue::Object(&application())],
            )?;
            Ok(())
        });
        return;
    };
    call("show", |env, class| {
        let title = env.new_string(&view.title)?;
        let text = env.new_string(&view.text)?;
        let actions: Vec<String> = view
            .actions
            .iter()
            .map(|a| format!("{}={}", a.name(), a.label()))
            .collect();
        let actions = env.new_string(actions.join("\n"))?;
        let answer = env
            .call_static_method(
                class,
                "show",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;IZZLjava/lang/String;)Ljava/lang/String;",
                &[
                    JValue::Object(&application()),
                    JValue::Object(&title),
                    JValue::Object(&text),
                    JValue::Int(view.percent.map_or(-1, i32::from)),
                    JValue::Bool(view.upload.into()),
                    JValue::Bool(view.moving.into()),
                    JValue::Object(&actions),
                ],
            )?
            .l()?;
        let answer: String = env.get_string(&answer.into())?.into();
        if answer != "ok" {
            tracing::info!("transfer service: {answer}");
        }
        Ok(())
    });
}

fn request(view: &RequestView) {
    call("request", |env, class| {
        let id = env.new_string(hex_id(&view.id))?;
        let title = env.new_string(&view.title)?;
        let text = env.new_string(&view.text)?;
        env.call_static_method(
            class,
            "request",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Object(&application()),
                JValue::Object(&id),
                JValue::Object(&title),
                JValue::Object(&text),
            ],
        )?;
        Ok(())
    });
}

fn request_gone(id: &dexdrop_core::protocol::TransferId) {
    call("requestGone", |env, class| {
        let id = env.new_string(hex_id(id))?;
        env.call_static_method(
            class,
            "requestGone",
            "(Landroid/content/Context;Ljava/lang/String;)V",
            &[JValue::Object(&application()), JValue::Object(&id)],
        )?;
        Ok(())
    });
}

fn finished(done: &Finished) {
    call("finished", |env, class| {
        let id = env.new_string(hex_id(&done.id))?;
        let title = env.new_string(&done.title)?;
        let text = env.new_string(&done.text)?;
        env.call_static_method(
            class,
            "finished",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Object(&application()),
                JValue::Object(&id),
                JValue::Object(&title),
                JValue::Object(&text),
            ],
        )?;
        Ok(())
    });
}

/// The next button pressed, waiting up to `millis`: its action and
/// argument, `None` when none came.
fn next_action(millis: u64) -> Option<(String, String)> {
    let vm = java_vm()?;
    let mut env = vm.attach_current_thread().ok()?;
    let result = env.with_local_frame(8, |env| -> jni::errors::Result<String> {
        let class = app_class(env, CLASS)?;
        let wait = env.new_string(millis.to_string())?;
        let answer = env
            .call_static_method(
                &class,
                "nextAction",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&wait)],
            )?
            .l()?;
        Ok(env.get_string(&answer.into())?.into())
    });
    let answer = match result {
        Ok(answer) => answer,
        Err(err) => {
            tracing::warn!("transfer actions: {}", describe(&mut env, err));
            std::thread::sleep(Duration::from_millis(millis));
            return None;
        }
    };
    let (action, arg) = answer.split_once('\n').unwrap_or((answer.as_str(), ""));
    (!action.is_empty()).then(|| (action.to_owned(), arg.to_owned()))
}

/// Runs the background driver: the engine's events (from `hub`) shown
/// outside the app on one thread, the buttons pressed turned into commands
/// for `handle` on another. Both end when the engine stops.
pub fn run(hub: &Hub, handle: EngineHandle) {
    if java_vm().is_none() {
        // The command-line tool: no Android services.
        return;
    }
    let model = Arc::new(Mutex::new(Model::default()));
    let mut events = hub.subscribe();
    let showing = model.clone();
    let shown = std::thread::Builder::new()
        .name("dexdrop-background".into())
        .spawn(move || {
            let mut last: Option<(Instant, Option<ServiceView>)> = None;
            while let Some(event) = events.blocking_recv() {
                let stopped = matches!(event, dexdrop_core::api::Event::Stopped);
                let posts = showing
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .apply(&event);
                for post in posts {
                    match post {
                        Post::Service(view) => {
                            // Progress alone waits its turn; anything else
                            // (a state, a button) shows at once.
                            let only_progress = matches!(
                                (&last, &view),
                                (Some((at, Some(before))), Some(now))
                                    if at.elapsed() < PROGRESS_EVERY
                                        && before.actions == now.actions
                                        && before.title == now.title
                                        && before.moving == now.moving
                            );
                            if only_progress {
                                continue;
                            }
                            service(view.as_ref());
                            last = Some((Instant::now(), view));
                        }
                        Post::Request(r) => request(&r),
                        Post::RequestGone(id) => request_gone(&id),
                        Post::Finished(f) => finished(&f),
                    }
                }
                if stopped {
                    service(None);
                    break;
                }
            }
        });
    if let Err(err) = shown {
        tracing::warn!("background: no thread: {err}");
        return;
    }
    let pressing = std::thread::Builder::new()
        .name("dexdrop-actions".into())
        .spawn(move || {
            // Ends with the engine: its command channel then refuses.
            loop {
                let Some((action, arg)) = next_action(1000) else {
                    if handle.is_closed() {
                        break;
                    }
                    continue;
                };
                let commands = model
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .commands(&action, &arg);
                for command in commands {
                    handle.send(command);
                }
            }
        });
    if let Err(err) = pressing {
        tracing::warn!("background: no thread: {err}");
    }
}
