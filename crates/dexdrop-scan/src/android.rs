//! Android's live scanner through `android/src/dev/dexdrop/scan/`:
//! `ScanBridge` opens `ScannerActivity` and hands over its camera frames'
//! brightness; this side reads the QR code in each with DexDrop's own
//! decoder (`dexdrop_core::invitation::read_qr_luma`, the one pictures are
//! read with) and closes the scanner once one is wanted.
//!
//! The classes come with `android/scan.aar`, which this crate's
//! `Cargo.toml` lists for the package; the application's class loader finds
//! them. The Java VM and the application's `Context` come from
//! `ndk-context`, which NSH sets before the app's code runs.

use std::sync::{Arc, Mutex, OnceLock};

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JByteArray, JObject, JString, JValue},
};

use crate::{Backend, ScanError, frame, opened};

const CLASS: &str = "dev.dexdrop.scan.ScanBridge";
/// How long one wait for a frame lasts before it is asked for again.
const FRAME_WAIT_MS: &str = "500";

static BRIDGE: OnceLock<Result<(JavaVM, GlobalRef), String>> = OnceLock::new();

fn bridge() -> Result<&'static (JavaVM, GlobalRef), String> {
    BRIDGE
        .get_or_init(|| {
            let context = ndk_context::android_context();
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

/// `new ScanBridge(application)`, its class loaded by the application's
/// class loader (a thread Rust started finds only the system's classes).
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

/// The text of a pending Java exception (cleared), or of `err`.
fn describe(env: &mut JNIEnv<'_>, err: jni::errors::Error) -> String {
    if !env.exception_check().unwrap_or(false) {
        return err.to_string();
    }
    let Ok(thrown) = env.exception_occurred() else {
        return err.to_string();
    };
    let _ = env.exception_clear();
    env.call_method(&thrown, "toString", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .and_then(|s| env.get_string(&JString::from(s)).map(String::from))
        .unwrap_or_else(|_| err.to_string())
}

/// Calls the bridge's `method(String…)` returning a string.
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
    result.map_err(|err| describe(&mut env, err))
}

/// The next frame: `Some(bytes)` (empty once the scanner closed), `None`
/// when none came in time.
fn next_frame() -> Result<Option<Vec<u8>>, String> {
    let (vm, bridge) = bridge()?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let result = env.with_local_frame(8, |env| -> jni::errors::Result<Option<Vec<u8>>> {
        let wait = env.new_string(FRAME_WAIT_MS)?;
        let out = env
            .call_method(
                bridge.as_obj(),
                "nextFrame",
                "(Ljava/lang/String;)[B",
                &[JValue::Object(&wait)],
            )?
            .l()?;
        if out.is_null() {
            return Ok(None);
        }
        Ok(Some(env.convert_byte_array(JByteArray::from(out))?))
    });
    result.map_err(|err| describe(&mut env, err))
}

pub(crate) fn backend() -> Arc<dyn Backend> {
    static ONE: OnceLock<Arc<AndroidScanner>> = OnceLock::new();
    ONE.get_or_init(|| Arc::new(AndroidScanner::default()))
        .clone()
}

#[derive(Default)]
struct AndroidScanner {
    /// One scan at a time.
    scanning: Mutex<()>,
}

impl Backend for AndroidScanner {
    fn available(&self) -> bool {
        call("available", &[]).is_ok_and(|a| a == "yes")
    }

    fn scan(&self, wanted: &(dyn Fn(&str) -> bool + Sync)) -> Result<Option<String>, ScanError> {
        let _one = self.scanning.lock().unwrap_or_else(|e| e.into_inner());
        let reply = call("open", &[]).map_err(ScanError::Unavailable)?;
        if !opened(&reply)? {
            return Ok(None);
        }
        loop {
            let bytes = match next_frame().map_err(ScanError::Unavailable)? {
                Some(bytes) if bytes.is_empty() => return Ok(None),
                Some(bytes) => bytes,
                None => continue,
            };
            let Some((w, h, luma)) = frame(&bytes) else {
                continue;
            };
            let (w, h, luma) = crate::halve(w, h, luma);
            if let Ok(text) = dexdrop_core::invitation::read_qr_luma(w, h, &luma)
                && wanted(&text)
            {
                if let Err(err) = call("close", &[]) {
                    log::warn!("scan: {err}");
                }
                return Ok(Some(text));
            }
        }
    }
}
