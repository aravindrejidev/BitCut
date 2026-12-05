//! JNI boundary for BitCut.
//!
//! Design rules:
//!  * Files cross the boundary as raw file descriptors (Android SAF gives us a
//!    `ParcelFileDescriptor`; Kotlin calls `detachFd()` and Rust takes ownership).
//!  * Every call returns a JSON string `{"ok":true,...}` / `{"ok":false,"code":..,"error":..}`
//!    or a plain number, so Kotlin needs no error-handling logic of its own.
//!  * Panics never unwind into the JVM.
//!  * A source file is opened once (`open`) and can be cut many times (batch / queue).

use bitcut_core::json::{self, Obj};
use bitcut_core::{time, Control, CutParams, Error, Session, Snap};
use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use std::collections::HashMap;
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

struct Slot {
    session: Mutex<Session<File>>,
    cancel: AtomicBool,
}

static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);

fn table() -> MutexGuard<'static, HashMap<i64, Arc<Slot>>> {
    static T: OnceLock<Mutex<HashMap<i64, Arc<Slot>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

fn slot(handle: i64) -> Option<Arc<Slot>> {
    table().get(&handle).cloned()
}

fn guard<F: FnOnce() -> String>(f: F) -> String {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| json::error("internal", "Internal engine error"))
}

fn err_json(e: &Error) -> String {
    json::error(e.code(), &e.to_string())
}

fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn from_jstring(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(|j| j.into()).unwrap_or_default()
}

/// Free bytes on the file system that holds `f` (None when unknown).
fn free_space(f: &File) -> Option<u64> {
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstatvfs(f.as_raw_fd(), &mut st) };
    if rc != 0 {
        return None;
    }
    let free = (st.f_bavail as u64).saturating_mul(st.f_frsize as u64);
    if free == 0 {
        None // some sandboxed providers report 0; do not block the user on a bogus number
    } else {
        Some(free)
    }
}

// ------------------------------------------------------------------ session

/// `open(fd)` -> `{"ok":true,"handle":N,"info":{...}}`. Takes ownership of `fd`.
#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_open<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, fd: jint) -> jstring {
    let out = guard(|| {
        if fd < 0 {
            return json::error("invalid_arg", "Invalid file handle");
        }
        let file = unsafe { File::from_raw_fd(fd) };
        match Session::open(file) {
            Ok(s) => {
                let info = s.info().to_json();
                let h = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
                table().insert(h, Arc::new(Slot { session: Mutex::new(s), cancel: AtomicBool::new(false) }));
                Obj::new().bool("ok", true).int("handle", h).raw("info", &info).end()
            }
            Err(e) => err_json(&e),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_close<'l>(_env: JNIEnv<'l>, _c: JClass<'l>, handle: jlong) {
    let _ = catch_unwind(|| {
        if let Some(s) = table().remove(&handle) {
            s.cancel.store(true, Ordering::Relaxed);
        }
    });
}

#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_cancel<'l>(_env: JNIEnv<'l>, _c: JClass<'l>, handle: jlong) {
    let _ = catch_unwind(|| {
        if let Some(s) = slot(handle) {
            s.cancel.store(true, Ordering::Relaxed);
        }
    });
}

/// Keyframe lookup. `mode`: 0 at-or-before, 1 nearest, 2 at-or-after, 3 previous, 4 next. -1 = none.
#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_keyframe<'l>(
    _env: JNIEnv<'l>,
    _c: JClass<'l>,
    handle: jlong,
    ms: jlong,
    mode: jint,
) -> jlong {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(s) = slot(handle) else { return -1 };
        let mut sess = s.session.lock().unwrap_or_else(|e| e.into_inner());
        match sess.keyframe(ms.max(0) as u64, mode) {
            Ok(Some(v)) => v as jlong,
            _ => -1,
        }
    }))
    .unwrap_or(-1)
}

/// Cuts `[start_ms, end_ms]` into `out_fd` (takes ownership). `listener.onProgress(done, total)` is
/// called (throttled) from this thread. Returns a JSON result.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_bitcut_app_Native_cut<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    handle: jlong,
    out_fd: jint,
    start_ms: jlong,
    end_ms: jlong,
    snap: jint,
    include_subs: jboolean,
    listener: JObject<'l>,
) -> jstring {
    // Take ownership of the output first so it is closed on every path.
    let out_file = if out_fd >= 0 { Some(unsafe { File::from_raw_fd(out_fd) }) } else { None };
    let out = guard(|| {
        let Some(mut out) = out_file else { return json::error("invalid_arg", "Invalid output file handle") };
        let Some(s) = slot(handle) else { return json::error("invalid_arg", "The source file is no longer open") };
        if start_ms < 0 || end_ms < 0 {
            return json::error("invalid_arg", "Negative time");
        }
        s.cancel.store(false, Ordering::Relaxed);
        let mut sess = s.session.lock().unwrap_or_else(|e| e.into_inner());

        let params = CutParams {
            start_ms: start_ms as u64,
            end_ms: end_ms as u64,
            snap: Snap::from_i32(snap),
            include_subs: include_subs != 0,
        };

        // Storage check before writing a single byte.
        let need = sess.estimate_bytes(params.start_ms, params.end_ms);
        if let Some(free) = free_space(&out) {
            if need > free {
                return err_json(&Error::NoSpace { need, free });
            }
        }

        let has_listener = !listener.as_raw().is_null();
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut progress = |done: u64, total: u64| {
            if !has_listener {
                return;
            }
            let now = Instant::now();
            if done < total && now.duration_since(last) < Duration::from_millis(120) {
                return;
            }
            last = now;
            let _ = env.call_method(
                &listener,
                "onProgress",
                "(JJ)V",
                &[JValue::Long(done as i64), JValue::Long(total as i64)],
            );
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
        };
        let mut ctl = Control { cancel: &s.cancel, progress: &mut progress };
        match sess.cut(&mut out, &params, &mut ctl) {
            Ok(rep) => rep.to_json(),
            Err(e) => {
                // never leave a half-written clip behind
                let _ = out.set_len(0);
                err_json(&e)
            }
        }
    });
    to_jstring(&mut env, &out)
}

// ------------------------------------------------------------------ helpers (all logic stays in Rust)

/// "1:02:03.5" -> milliseconds, or -1 when the text is not a valid time.
#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_parseTime<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, s: JString<'l>) -> jlong {
    let text = from_jstring(&mut env, &s);
    time::parse_ms(&text).map_or(-1, |v| v as jlong)
}

#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_formatTime<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, ms: jlong) -> jstring {
    to_jstring(&mut env, &time::format_ms(ms.max(0) as u64))
}

#[no_mangle]
pub extern "system" fn Java_com_bitcut_app_Native_clipName<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    source: JString<'l>,
    start_ms: jlong,
    end_ms: jlong,
    ext: JString<'l>,
) -> jstring {
    let src = from_jstring(&mut env, &source);
    let ext = from_jstring(&mut env, &ext);
    let name = time::clip_name(&src, start_ms.max(0) as u64, end_ms.max(0) as u64, &ext);
    to_jstring(&mut env, &name)
}
