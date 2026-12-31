//! Android's NFC through `android/src/dev/dexdrop/nfc/NfcBridge.java`:
//! reader mode to read another phone, and the card (`ApduService`) that
//! answers from the table of [`dexdrop_core::nfc::Card`].
//!
//! The bridge's classes come with `android/nfc.aar`, which this crate's
//! `Cargo.toml` lists for the package; the application's class loader
//! finds them (a thread Rust started finds only the system's classes
//! through `FindClass`). The Java VM and the application's `Context` come
//! from `ndk-context`, which NSH sets before the app's code runs.
//!
//! Every bridge method catches what Java throws and answers in words
//! (`error\noff`); anything that still escapes (a JNI failure) is cleared
//! here and logged. Neither reaches a page: reads answer a [`ReadError`]
//! whose message is for people.

use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use dexdrop_core::nfc::{self, Card, NfcError, Transceive};
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JObject, JString, JValue},
};

use crate::{
    Backend, NoSettings, POLL, READ_TIMEOUT, ReadError, State, Unavailable, answer, refusal, state,
};

const CLASS: &str = "dev.dexdrop.nfc.NfcBridge";

/// The bridge, made once.
static BRIDGE: OnceLock<Result<(JavaVM, GlobalRef), String>> = OnceLock::new();

fn bridge() -> Result<&'static (JavaVM, GlobalRef), String> {
    BRIDGE
        .get_or_init(|| {
            let context = ndk_context::android_context();
            if context.vm().is_null() || context.context().is_null() {
                return Err("ndk-context is not set".into());
            }
            // SAFETY: NSH set a valid VM pointer, which lives as long as the
            // process.
            let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }.map_err(|e| e.to_string())?;
            let made = {
                let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
                // SAFETY: a global reference NSH keeps for the life of the
                // process; a `JObject` made from it never deletes it.
                let application = unsafe { JObject::from_raw(context.context().cast()) };
                let made = make(&mut env, &application).and_then(|b| env.new_global_ref(b));
                made.map_err(|err| describe(&mut env, err))?
            };
            Ok((vm, made))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// `new NfcBridge(application)`, its class loaded by the application's
/// class loader.
fn make<'a>(env: &mut JNIEnv<'a>, application: &JObject<'_>) -> jni::errors::Result<JObject<'a>> {
    let loader = env
        .call_method(
            application,
            "getClassLoader",
            "()Ljava/lang/ClassLoader;",
            &[],
        )?
        .l()?;
    let name = env.new_string(CLASS)?;
    let class = env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&name)],
        )?
        .l()?;
    env.new_object(
        jni::objects::JClass::from(class),
        "(Landroid/content/Context;)V",
        &[JValue::Object(application)],
    )
}

/// The text of a pending Java exception (cleared, so the thread can call
/// Java again), or of `err`. For the log only.
fn describe(env: &mut JNIEnv<'_>, err: jni::errors::Error) -> String {
    if !env.exception_check().unwrap_or(false) {
        return err.to_string();
    }
    let Ok(thrown) = env.exception_occurred() else {
        let _ = env.exception_clear();
        return err.to_string();
    };
    let _ = env.exception_clear();
    env.call_method(&thrown, "toString", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .and_then(|s| env.get_string(&JString::from(s)).map(String::from))
        .unwrap_or_else(|_| err.to_string())
}

/// Calls the bridge's `method(String…)` and returns its text. An error is
/// what went wrong, for the log.
fn call(method: &str, args: &[&str]) -> Result<String, String> {
    let (vm, bridge) = bridge()?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let signature = format!(
        "({})Ljava/lang/String;",
        "Ljava/lang/String;".repeat(args.len())
    );
    let result = env.with_local_frame(16, |env| -> jni::errors::Result<String> {
        let strings = args
            .iter()
            .map(|a| env.new_string(a))
            .collect::<Result<Vec<_>, _>>()?;
        let values: Vec<JValue> = strings.iter().map(|s| JValue::Object(s)).collect();
        let out = env
            .call_method(bridge.as_obj(), method, &signature, &values)?
            .l()?;
        if out.is_null() {
            return Ok(String::new());
        }
        Ok(env.get_string(&JString::from(out))?.into())
    });
    result.map_err(|err| format!("{method}: {}", describe(&mut env, err)))
}

/// Calls the bridge and logs a failure; `None` then.
fn call_logged(method: &str, args: &[&str]) -> Option<String> {
    call(method, args)
        .inspect_err(|err| log::warn!("nfc: {err}"))
        .ok()
}

pub(crate) fn prepare() {
    if let Err(err) = bridge() {
        log::warn!("nfc: {err}");
    }
}

/// Tells the bridge which activity shows the app, found with `find`.
pub(crate) fn presented(
    find: impl FnOnce(&mut JNIEnv<'_>) -> jni::errors::Result<Option<GlobalRef>>,
) {
    let told = bridge().and_then(|(vm, bridge)| {
        let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
        let told = find(&mut env).and_then(|activity| match activity {
            Some(activity) => env
                .call_method(
                    bridge.as_obj(),
                    "presented",
                    "(Landroid/app/Activity;)V",
                    &[JValue::Object(activity.as_obj())],
                )
                .map(drop),
            None => Ok(()),
        });
        told.map_err(|err| describe(&mut env, err))
    });
    if let Err(err) = told {
        log::warn!("nfc: presented: {err}");
    }
}

pub(crate) fn backend() -> Arc<dyn Backend> {
    static ONE: OnceLock<Arc<AndroidNfc>> = OnceLock::new();
    ONE.get_or_init(|| Arc::new(AndroidNfc::default())).clone()
}

/// The phone connected in reader mode.
struct Tag;

impl Transceive for Tag {
    fn transceive(&mut self, apdu: &[u8]) -> Result<Vec<u8>, NfcError> {
        let reply = answer(call("transceive", &[&nfc::hex(apdu)])).map_err(NfcError::Lost)?;
        reply
            .first()
            .and_then(|hex| nfc::unhex(hex))
            .ok_or(NfcError::Corrupt)
    }
}

#[derive(Default)]
struct AndroidNfc {
    /// One read at a time.
    reading: Mutex<()>,
    /// Bumped by each cancel: a read started before it stops.
    cancels: AtomicU64,
}

impl AndroidNfc {
    fn wait(&self, keep: &dyn Fn() -> bool, epoch: u64) -> Result<String, ReadError> {
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            if !keep() || self.cancels.load(Ordering::Acquire) != epoch {
                return Err(ReadError::Cancelled);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ReadError::TimedOut);
            }
            let slice = left.min(POLL);
            let found = call("awaitTag", &[&slice.as_millis().to_string()]).map_err(|err| {
                log::warn!("nfc: {err}");
                ReadError::Unavailable(Unavailable::Interrupted)
            })?;
            let mut words = found.split('\n');
            match words.next().unwrap_or_default() {
                "ok" => match nfc::read_text(&mut Tag) {
                    Ok(text) => return Ok(text),
                    // Moved apart before it was read: the next tap reads.
                    Err(NfcError::Lost(why)) => log::info!("nfc: lost the other phone: {why}"),
                    Err(err) => return Err(ReadError::Failed(err)),
                },
                // A slice over: ask whether to go on.
                "timeout" => {}
                // Switched off meanwhile, cancelled.
                "off" | "cancelled" => return Err(refusal(&found)),
                // Not a phone (a transit card, a sticker), or one that went
                // before it connected: wait for the next.
                _ => log::info!("nfc: passed over: {}", words.collect::<Vec<_>>().join(" ")),
            }
        }
    }
}

impl Backend for AndroidNfc {
    fn reader(&self) -> State {
        call_logged("readerState", &[]).map_or(State::Unavailable, |s| state(&s))
    }

    fn card(&self) -> State {
        call_logged("cardState", &[]).map_or(State::Unavailable, |s| state(&s))
    }

    fn read(&self, keep: &dyn Fn() -> bool) -> Result<String, ReadError> {
        let epoch = self.cancels.load(Ordering::Acquire);
        let _one = self.reading.lock().unwrap_or_else(|e| e.into_inner());
        if !keep() || self.cancels.load(Ordering::Acquire) != epoch {
            return Err(ReadError::Cancelled);
        }
        match answer(call("startReading", &[])) {
            Ok(_) => {}
            Err(why) => {
                let err = refusal(&why);
                if err == ReadError::Unavailable(Unavailable::Interrupted) {
                    log::warn!("nfc: reading did not start: {why}");
                }
                return Err(err);
            }
        }
        let read = self.wait(keep, epoch);
        call_logged("stopReading", &[]);
        read
    }

    fn cancel(&self) {
        self.cancels.fetch_add(1, Ordering::AcqRel);
        call_logged("cancel", &[]);
    }

    fn share(&self, invitation: Option<&str>) -> Result<(), String> {
        let table = match invitation {
            Some(text) => Card::new(text.as_bytes())
                .map_err(|e| format!("{e:?}"))?
                .to_table_text(),
            None => String::new(),
        };
        answer(call("share", &[&table])).map(|_| ())
    }

    fn open_settings(&self) -> Result<(), NoSettings> {
        match call("openSettings", &[]).map(|reply| answer(Ok(reply))) {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(why)) | Err(why) => {
                log::warn!("nfc: settings: {why}");
                Err(NoSettings)
            }
        }
    }

    fn wait_for_change(&self, timeout: Duration) -> Option<bool> {
        match call("awaitStateChange", &[&timeout.as_millis().to_string()]) {
            Ok(reply) => Some(reply.trim() == "changed"),
            Err(err) => {
                log::warn!("nfc: {err}");
                // No bridge: nothing will ever say, so stop asking.
                // Otherwise wait out the slice (a failing call returns at
                // once) and ask again.
                bridge().ok()?;
                std::thread::sleep(timeout);
                Some(false)
            }
        }
    }
}
