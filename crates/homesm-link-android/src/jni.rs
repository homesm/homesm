//! The JNI functions of the app's class `io.github.homesm.link.LinkNative`
//! (each a static method there). Text in, text out: a call that answers
//! gives an empty string for done, a short name for a refusal
//! (`not_started`, `bad_code`, ...), or JSON. Nothing given out is a
//! phone's secret; the start's secret (from `proxy`) is the one the app
//! must have.
//!
//! | Method | Answer |
//! |---|---|
//! | `start(path: String, key: ByteArray): String` | `""`, `started` (already), `bad_key`, `unreadable`, `io` |
//! | `status(): String` | JSON: `state`, `paired`, `outside`, `pairing`, `compare` |
//! | `network(handle: Long)` | nothing |
//! | `check()` | nothing |
//! | `proxy(port: Int): String` | JSON `{"port", "secret"}` or `{"error"}` |
//! | `pair(code: String, name: String, model: String): String` | `""`, `bad_code`, `not_home_address`, `no_home_network`, `bad_name`, `already_paired`, `not_started` |
//! | `confirmPairing(): Boolean` | whether a pairing waited for the person's tap |
//! | `rejectPairing()` | nothing |
//! | `cancelPairing()` | nothing |
//! | `forget(): String` | `""`, `not_started`, or why the file stays |
//! | `stop()` | nothing |
//!
//! One library is held for the process; `stop` wipes it. A panic never
//! crosses into Java: it is caught and answered as `failed`.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use jni_sys::{JNIEnv, jboolean, jbyte, jbyteArray, jclass, jint, jlong, jstring};
use zeroize::Zeroize;

use crate::Link;

static LINK: Mutex<Option<Link>> = Mutex::new(None);

fn held() -> MutexGuard<'static, Option<Link>> {
    LINK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `f`, a panic answered as `failed`.
fn guarded(f: impl FnOnce() -> String) -> String {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| "failed".to_owned())
}

/// A Java string as Rust's, none for null or text that is not UTF-8.
///
/// # Safety
/// `env` is the calling thread's, `s` a local reference or null.
unsafe fn text_in(env: *mut JNIEnv, s: jstring) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: as the caller promised; the characters are released below.
    unsafe {
        let chars = ((**env).v1_1.GetStringUTFChars)(env, s, std::ptr::null_mut());
        if chars.is_null() {
            return None;
        }
        let out = CStr::from_ptr(chars).to_str().ok().map(str::to_owned);
        ((**env).v1_1.ReleaseStringUTFChars)(env, s, chars);
        out
    }
}

/// Rust's text as a Java string (null when it holds a NUL).
///
/// # Safety
/// `env` is the calling thread's.
unsafe fn text_out(env: *mut JNIEnv, s: &str) -> jstring {
    let Ok(c) = CString::new(s) else {
        return std::ptr::null_mut();
    };
    // SAFETY: as the caller promised; the JVM copies the characters.
    unsafe { ((**env).v1_1.NewStringUTF)(env, c.as_ptr().cast::<c_char>()) }
}

/// A Java byte array's bytes.
///
/// # Safety
/// `env` is the calling thread's, `a` a local reference or null.
unsafe fn bytes_in(env: *mut JNIEnv, a: jbyteArray) -> Option<Vec<u8>> {
    if a.is_null() {
        return None;
    }
    // SAFETY: as the caller promised; the region asked is the whole array.
    unsafe {
        let len = ((**env).v1_1.GetArrayLength)(env, a);
        let n = usize::try_from(len).ok()?;
        let mut buf = vec![0 as jbyte; n];
        ((**env).v1_1.GetByteArrayRegion)(env, a, 0, len, buf.as_mut_ptr());
        let out = buf.iter().map(|b| b.cast_unsigned()).collect();
        buf.zeroize();
        Some(out)
    }
}

/// `start(path, key)`: starts the library with the pairing's file and its key.
///
/// # Safety
/// Called by the JVM, with the calling thread's `env`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_start(
    env: *mut JNIEnv,
    _class: jclass,
    path: jstring,
    key: jbyteArray,
) -> jstring {
    // SAFETY: the JVM's own arguments.
    let (path, key) = unsafe { (text_in(env, path), bytes_in(env, key)) };
    let answer = guarded(move || {
        let (Some(path), Some(mut key)) = (path, key) else {
            return "bad_key".into();
        };
        let mut link = held();
        let answer = if link.is_some() {
            "started".to_owned()
        } else {
            match Link::start(Path::new(&path), &key) {
                Ok(l) => {
                    *link = Some(l);
                    String::new()
                }
                Err(e) => e.name().to_owned(),
            }
        };
        key.zeroize();
        answer
    });
    // SAFETY: the calling thread's env.
    unsafe { text_out(env, &answer) }
}

/// `status()`: the state as JSON.
///
/// # Safety
/// Called by the JVM, with the calling thread's `env`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_status(
    env: *mut JNIEnv,
    _class: jclass,
) -> jstring {
    let answer = guarded(|| match &*held() {
        Some(l) => l.status().to_json(),
        None => {
            r#"{"state":"not_started","paired":false,"outside":false,"pairing":"idle","compare":null}"#.into()
        }
    });
    // SAFETY: the calling thread's env.
    unsafe { text_out(env, &answer) }
}

/// `network(handle)`: the home network's handle, 0 for none.
///
/// # Safety
/// Called by the JVM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_network(
    _env: *mut JNIEnv,
    _class: jclass,
    handle: jlong,
) {
    let _ = guarded(|| {
        if let Some(l) = &*held() {
            l.network(handle.cast_unsigned());
        }
        String::new()
    });
}

/// `check()`: one link, to learn the state.
///
/// # Safety
/// Called by the JVM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_check(_env: *mut JNIEnv, _class: jclass) {
    let _ = guarded(|| {
        if let Some(l) = &*held() {
            l.check();
        }
        String::new()
    });
}

/// `proxy(port)`: the proxy's port and the start's secret, as JSON.
///
/// # Safety
/// Called by the JVM, with the calling thread's `env`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_proxy(
    env: *mut JNIEnv,
    _class: jclass,
    port: jint,
) -> jstring {
    let answer = guarded(|| {
        let port = u16::try_from(port).unwrap_or(0);
        let r = match &*held() {
            Some(l) => l.proxy(port),
            None => Err("not_started".into()),
        };
        match r {
            Ok((port, secret)) => serde_json::json!({ "port": port, "secret": secret }).to_string(),
            Err(e) => serde_json::json!({ "error": e }).to_string(),
        }
    });
    // SAFETY: the calling thread's env.
    unsafe { text_out(env, &answer) }
}

/// `pair(code, name, model)`: starts a pairing.
///
/// # Safety
/// Called by the JVM, with the calling thread's `env`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_pair(
    env: *mut JNIEnv,
    _class: jclass,
    code: jstring,
    name: jstring,
    model: jstring,
) -> jstring {
    // SAFETY: the JVM's own arguments.
    let (code, name, model) = unsafe { (text_in(env, code), text_in(env, name), text_in(env, model)) };
    let answer = guarded(move || {
        let (Some(mut code), Some(name), Some(model)) = (code, name, model) else {
            return "bad_code".into();
        };
        let r = match &*held() {
            Some(l) => l.pair(&code, &name, &model).map_err(|e| e.name()),
            None => Err("not_started"),
        };
        code.zeroize();
        r.err().unwrap_or("").to_owned()
    });
    // SAFETY: the calling thread's env.
    unsafe { text_out(env, &answer) }
}

/// `confirmPairing()`: the person tapped that the page shows the same numbers.
///
/// # Safety
/// Called by the JVM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_confirmPairing(
    _env: *mut JNIEnv,
    _class: jclass,
) -> jboolean {
    let r = guarded(|| match &*held() {
        Some(l) if l.confirm_pairing() => "yes".into(),
        _ => String::new(),
    });
    r == "yes"
}

/// `rejectPairing()`: the person tapped that the numbers are not theirs.
///
/// # Safety
/// Called by the JVM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_rejectPairing(
    _env: *mut JNIEnv,
    _class: jclass,
) {
    let _ = guarded(|| {
        if let Some(l) = &*held() {
            l.reject_pairing();
        }
        String::new()
    });
}

/// `cancelPairing()`.
///
/// # Safety
/// Called by the JVM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_cancelPairing(
    _env: *mut JNIEnv,
    _class: jclass,
) {
    let _ = guarded(|| {
        if let Some(l) = &*held() {
            l.cancel_pairing();
        }
        String::new()
    });
}

/// `forget()`: forgets the home and removes the file.
///
/// # Safety
/// Called by the JVM, with the calling thread's `env`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_forget(
    env: *mut JNIEnv,
    _class: jclass,
) -> jstring {
    let answer = guarded(|| match &*held() {
        Some(l) => l.forget().err().unwrap_or_default(),
        None => "not_started".into(),
    });
    // SAFETY: the calling thread's env.
    unsafe { text_out(env, &answer) }
}

/// `stop()`: stops the library and wipes what it held.
///
/// # Safety
/// Called by the JVM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_github_homesm_link_LinkNative_stop(_env: *mut JNIEnv, _class: jclass) {
    let _ = guarded(|| {
        let link = held().take();
        drop(link);
        String::new()
    });
}
