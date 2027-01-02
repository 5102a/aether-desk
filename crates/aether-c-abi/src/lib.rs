//! Stable C99 ABI wrapper over `aether-mobile-ffi` for Windows (`.dll`), Linux (`.so`), and
//! macOS (`.dylib`) consumers (C, C++, C#, Unity, Unreal, Go cgo, Electron/N-API).
//!
//! All `extern "C"` entrypoints guard against unwinding across FFI via [`std::panic::catch_unwind`],
//! return heap-allocated UTF-8 strings that callers free with [`aether_string_free`], and return
//! opaque handles freed with their matching `*_destroy` / `*_disconnect` function.

use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

thread_local! {
    static IN_VIEWER_CALLBACK: Cell<bool> = const { Cell::new(false) };
}

use aether_mobile_ffi::{
    map_touch_to_remote_point, parse_pair_uri, protocol_version, sdk_version, AetherMobileCore,
    MobileDisplayInfo, MobileEncodedFrame, MobileTelemetry, MobileTunnelSession,
    MobileViewerCallback, MobileViewerConnectInfo, MobileViewerSession,
};

/// Synchronizes C callback invocations with [`aether_viewer_disconnect`] so callers can safely
/// free `user_data` immediately after `aether_viewer_disconnect` returns without use-after-free
/// or late stale callbacks from the previous connection.
struct CallbackGateState {
    closed: bool,
    active_threads: Vec<ThreadId>,
}

struct CallbackGate {
    state: Mutex<CallbackGateState>,
    cvar: Condvar,
}

impl CallbackGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(CallbackGateState {
                closed: false,
                active_threads: Vec::new(),
            }),
            cvar: Condvar::new(),
        }
    }

    fn enter(&self) -> Option<CallbackGateGuard<'_>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return None;
        }
        st.active_threads.push(std::thread::current().id());
        let prev_in_cb = IN_VIEWER_CALLBACK.with(|flag| flag.replace(true));
        Some(CallbackGateGuard {
            gate: self,
            prev_in_cb,
        })
    }

    fn close_and_drain(&self) {
        let me = std::thread::current().id();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        while st.active_threads.iter().any(|&tid| tid != me) {
            st = self.cvar.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct CallbackGateGuard<'a> {
    gate: &'a CallbackGate,
    prev_in_cb: bool,
}

impl Drop for CallbackGateGuard<'_> {
    fn drop(&mut self) {
        IN_VIEWER_CALLBACK.with(|flag| flag.set(self.prev_in_cb));
        let me = std::thread::current().id();
        let mut st = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.active_threads.iter().position(|&tid| tid == me) {
            st.active_threads.swap_remove(pos);
        }
        self.gate.cvar.notify_all();
    }
}

/// Drop a handle that may own an `Arc<tokio::runtime::Runtime>` off-thread when invoked
/// reentrantly from a C callback running on a Tokio worker thread, avoiding Tokio's
/// drop-in-async-context panic across FFI.
fn drop_runtime_safe<T: Send + 'static>(val: T) {
    if IN_VIEWER_CALLBACK.with(Cell::get) {
        let _ = std::thread::spawn(move || drop(val));
    } else {
        drop(val);
    }
}

/// Opaque handle to a shared [`AetherMobileCore`] runtime + Ed25519 identity.
pub struct AetherCoreHandle {
    inner: Arc<AetherMobileCore>,
}

/// Opaque handle to an active remote-desktop viewer session.
pub struct AetherViewerHandle {
    inner: Arc<MobileViewerSession>,
    gate: Arc<CallbackGate>,
}

/// Opaque handle to an active headless tunnel session (exec / PTY / forwards / files).
pub struct AetherTunnelHandle {
    inner: Arc<MobileTunnelSession>,
}

/// Callback table passed to [`aether_viewer_connect`]. Any function pointer may be `NULL`.
///
/// All callback strings/payload slices are valid only for the duration of the callback invocation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AetherViewerCallbacks {
    pub user_data: *mut c_void,
    pub on_connected_json:
        Option<unsafe extern "C" fn(user_data: *mut c_void, info_json: *const c_char)>,
    pub on_video_frame: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            frame_id: u64,
            display_id: u32,
            codec: *const c_char,
            is_keyframe: bool,
            timestamp_us: u64,
            payload: *const u8,
            payload_len: usize,
        ),
    >,
    pub on_telemetry_json:
        Option<unsafe extern "C" fn(user_data: *mut c_void, telemetry_json: *const c_char)>,
    pub on_clipboard_text:
        Option<unsafe extern "C" fn(user_data: *mut c_void, text: *const c_char)>,
    pub on_host_notice:
        Option<unsafe extern "C" fn(user_data: *mut c_void, level: u8, message: *const c_char)>,
    pub on_disconnected:
        Option<unsafe extern "C" fn(user_data: *mut c_void, reason: *const c_char)>,
}

// SAFETY: C host guarantees `user_data` and function pointers remain valid until `aether_viewer_disconnect`.
unsafe impl Send for AetherViewerCallbacks {}
// SAFETY: C host synchronizes access to `user_data` across callback invocations.
unsafe impl Sync for AetherViewerCallbacks {}

struct CViewerCallbackBridge {
    cbs: AetherViewerCallbacks,
    gate: Arc<CallbackGate>,
}

fn sanitized_cstring(s: &str) -> CString {
    let clean = s.replace('\0', " ");
    CString::new(clean).unwrap_or_else(|_| CString::new("").expect("empty cstring"))
}

impl MobileViewerCallback for CViewerCallbackBridge {
    fn on_connected(&self, info: MobileViewerConnectInfo) {
        let Some(_guard) = self.gate.enter() else {
            return;
        };
        if let Some(cb) = self.cbs.on_connected_json {
            let displays: Vec<serde_json::Value> = info
                .displays
                .iter()
                .map(|d| {
                    serde_json::json!({
                        "display_id": d.display_id,
                        "name": d.name,
                        "width": d.width,
                        "height": d.height,
                        "refresh_hz": d.refresh_hz,
                        "is_primary": d.is_primary,
                        "is_virtual": d.is_virtual,
                    })
                })
                .collect();
            let payload = serde_json::json!({
                "host_name": info.host_name,
                "host_id": info.host_id,
                "host_os": info.host_os,
                "codec": info.codec,
                "bit_depth": info.bit_depth,
                "display_width": info.display_width,
                "display_height": info.display_height,
                "displays": displays,
            })
            .to_string();
            let cstr = sanitized_cstring(&payload);
            // SAFETY: `cb` and `user_data` are guarded by `self.gate` until `aether_viewer_disconnect`.
            unsafe { cb(self.cbs.user_data, cstr.as_ptr()) };
        }
    }

    fn on_video_frame(&self, frame: MobileEncodedFrame) {
        let Some(_guard) = self.gate.enter() else {
            return;
        };
        if let Some(cb) = self.cbs.on_video_frame {
            let codec = sanitized_cstring(&frame.codec);
            // SAFETY: `frame.payload` pointer & length are valid for the duration of `cb`.
            unsafe {
                cb(
                    self.cbs.user_data,
                    u64::from(frame.frame_id),
                    frame.display_id,
                    codec.as_ptr(),
                    frame.is_keyframe,
                    frame.timestamp_us,
                    frame.payload.as_ptr(),
                    frame.payload.len(),
                );
            }
        }
    }

    fn on_displays_updated(&self, _displays: Vec<MobileDisplayInfo>) {}

    fn on_telemetry(&self, telemetry: MobileTelemetry) {
        let Some(_guard) = self.gate.enter() else {
            return;
        };
        if let Some(cb) = self.cbs.on_telemetry_json {
            let payload = serde_json::json!({
                "path_mode": telemetry.path_mode,
                "delivery_mode": telemetry.delivery_mode,
                "rtt_ms": telemetry.rtt_ms,
                "fps": telemetry.fps,
                "bitrate_kbps": telemetry.bitrate_kbps,
                "packet_loss_pct": telemetry.packet_loss_pct,
                "fec_recoveries": telemetry.fec_recoveries,
            })
            .to_string();
            let cstr = sanitized_cstring(&payload);
            // SAFETY: `cb` and `user_data` are guarded by `self.gate` until `aether_viewer_disconnect`.
            unsafe { cb(self.cbs.user_data, cstr.as_ptr()) };
        }
    }

    fn on_clipboard_text(&self, text: String) {
        let Some(_guard) = self.gate.enter() else {
            return;
        };
        if let Some(cb) = self.cbs.on_clipboard_text {
            let cstr = sanitized_cstring(&text);
            // SAFETY: `cb` and `user_data` are guarded by `self.gate` until `aether_viewer_disconnect`.
            unsafe { cb(self.cbs.user_data, cstr.as_ptr()) };
        }
    }

    fn on_privacy_state(&self, _active: bool) {}

    fn on_host_notice(&self, level: u8, message: String) {
        let Some(_guard) = self.gate.enter() else {
            return;
        };
        if let Some(cb) = self.cbs.on_host_notice {
            let cstr = sanitized_cstring(&message);
            // SAFETY: `cb` and `user_data` are guarded by `self.gate` until `aether_viewer_disconnect`.
            unsafe { cb(self.cbs.user_data, level, cstr.as_ptr()) };
        }
    }

    fn on_disconnected(&self, reason: String) {
        let Some(_guard) = self.gate.enter() else {
            return;
        };
        if let Some(cb) = self.cbs.on_disconnected {
            let cstr = sanitized_cstring(&reason);
            // SAFETY: `cb` and `user_data` are guarded by `self.gate` until `aether_viewer_disconnect`.
            unsafe { cb(self.cbs.user_data, cstr.as_ptr()) };
        }
    }
}

fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: Caller passes a valid NUL-terminated C string or NULL.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn string_to_cptr(s: String) -> *mut c_char {
    let sanitized = s.replace('\0', " ");
    CString::new(sanitized)
        .map(CString::into_raw)
        .unwrap_or(ptr::null_mut())
}

fn clear_err(err_out: *mut *mut c_char) {
    if !err_out.is_null() {
        // SAFETY: Caller passed a valid writable pointer (or NULL).
        unsafe {
            *err_out = ptr::null_mut();
        }
    }
}

fn write_err(err_out: *mut *mut c_char, msg: impl Into<String>) {
    if !err_out.is_null() {
        // SAFETY: Caller passed a valid writable pointer (or NULL).
        unsafe {
            *err_out = string_to_cptr(msg.into());
        }
    }
}

/// Free any heap-allocated string returned by an `aether_*` C ABI function.
///
/// # Safety
/// `ptr` must be `NULL` or a pointer returned by an `aether_*` function in this library.
#[no_mangle]
pub unsafe extern "C" fn aether_string_free(ptr: *mut c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !ptr.is_null() {
            // SAFETY: `ptr` was allocated by `CString::into_raw` in this library.
            unsafe {
                let _ = CString::from_raw(ptr);
            }
        }
    }));
}

/// Return the protocol version compiled into this library.
#[no_mangle]
pub extern "C" fn aether_protocol_version() -> u16 {
    catch_unwind(protocol_version).unwrap_or(0)
}

/// Return a newly allocated UTF-8 string containing the SDK version (free via [`aether_string_free`]).
#[no_mangle]
pub extern "C" fn aether_sdk_version() -> *mut c_char {
    catch_unwind(|| string_to_cptr(sdk_version())).unwrap_or(ptr::null_mut())
}

/// Map a local viewport coordinate `(touch_x, touch_y)` to clamped `[0.0, 1.0]` remote screen
/// coordinates accounting for aspect-ratio letterboxing.
///
/// # Safety
/// `out_x` and `out_y` must be `NULL` or valid writable pointers.
#[no_mangle]
pub unsafe extern "C" fn aether_map_viewport_point(
    touch_x: f32,
    touch_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    video_w: f32,
    video_h: f32,
    out_x: *mut f32,
    out_y: *mut f32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let pt =
            map_touch_to_remote_point(touch_x, touch_y, viewport_w, viewport_h, video_w, video_h);
        if !out_x.is_null() {
            // SAFETY: Caller provided valid writable output pointers.
            unsafe { *out_x = pt.x };
        }
        if !out_y.is_null() {
            // SAFETY: Caller provided valid writable output pointers.
            unsafe { *out_y = pt.y };
        }
    }));
}

/// Parse an `aether://connect?...`, `aether://pair?...`, or share URL into a JSON object string,
/// or `NULL` if invalid. Free non-null result via [`aether_string_free`].
///
/// # Safety
/// `uri` must be `NULL` or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn aether_parse_pair_uri_json(uri: *const c_char) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let raw = cstr_to_string(uri);
        let Some(inv) = parse_pair_uri(raw) else {
            return ptr::null_mut();
        };
        let body = serde_json::json!({
            "endpoint_id": inv.endpoint_id,
            "device_name": inv.device_name,
            "relay_url": inv.relay_url,
            "relay_token": inv.relay_token,
            "direct_addr": inv.direct_addr,
            "mac_address": inv.mac_address,
            "assist_code": inv.assist_code,
            "os_hint": inv.os_hint,
            "auto_connect": inv.auto_connect,
        })
        .to_string();
        string_to_cptr(body)
    }))
    .unwrap_or(ptr::null_mut())
}

/// Create a new [`AetherCoreHandle`] persisting its Ed25519 identity inside `data_dir`.
///
/// # Safety
/// String parameters must be `NULL` or valid NUL-terminated C strings; `err_out` must be `NULL` or writable.
#[no_mangle]
pub unsafe extern "C" fn aether_core_create(
    data_dir: *const c_char,
    device_name: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut AetherCoreHandle {
    clear_err(err_out);
    catch_unwind(AssertUnwindSafe(|| {
        let dir = cstr_to_string(data_dir);
        let name = cstr_to_string(device_name);
        match AetherMobileCore::new(dir, name) {
            Ok(inner) => Box::into_raw(Box::new(AetherCoreHandle { inner })),
            Err(e) => {
                write_err(err_out, e.to_string());
                ptr::null_mut()
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_err(err_out, "panic inside aether_core_create");
        ptr::null_mut()
    })
}

/// Destroy an [`AetherCoreHandle`] previously returned by [`aether_core_create`].
///
/// # Safety
/// `core` must be `NULL` or a live handle returned by [`aether_core_create`].
#[no_mangle]
pub unsafe extern "C" fn aether_core_destroy(core: *mut AetherCoreHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !core.is_null() {
            // SAFETY: `core` was allocated via `Box::into_raw` in `aether_core_create`.
            let handle = unsafe { Box::from_raw(core) };
            drop_runtime_safe(handle);
        }
    }));
}

/// Return the local Ed25519 EndpointId string (free via [`aether_string_free`]).
///
/// # Safety
/// `core` must be `NULL` or a live handle returned by [`aether_core_create`].
#[no_mangle]
pub unsafe extern "C" fn aether_core_local_endpoint_id(
    core: *const AetherCoreHandle,
) -> *mut c_char {
    if core.is_null() {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid non-null handle.
        let handle = unsafe { &*core };
        string_to_cptr(handle.inner.local_endpoint_id())
    }))
    .unwrap_or(ptr::null_mut())
}

/// Probe a remote Host over lightweight tunnel ping, returning a JSON snapshot string.
///
/// # Safety
/// `core` must be `NULL` or a live handle; string parameters must be `NULL` or valid NUL-terminated C strings.
#[no_mangle]
pub unsafe extern "C" fn aether_core_probe_host_json(
    core: *const AetherCoreHandle,
    host_id: *const c_char,
    direct_addr: *const c_char,
    relay_url: *const c_char,
    relay_token: *const c_char,
) -> *mut c_char {
    if core.is_null() {
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid non-null handle.
        let handle = unsafe { &*core };
        let res = handle.inner.probe_host(
            cstr_to_string(host_id),
            cstr_to_string(direct_addr),
            cstr_to_string(relay_url),
            cstr_to_string(relay_token),
        );
        let body = serde_json::json!({
            "online": res.online,
            "device_name": res.device_name,
            "os": res.os,
            "rtt_ms": res.rtt_ms,
            "path_mode": res.path_mode,
            "privacy_active": res.privacy_active,
            "error": res.error,
        })
        .to_string();
        string_to_cptr(body)
    }))
    .unwrap_or(ptr::null_mut())
}

/// Open a live remote-desktop viewer session. Pass comma-separated URLs in `relay_url` for
/// priority primary + backup relay failover when supported by the runtime.
///
/// # Safety
/// `core` must be `NULL` or a live handle; string parameters must be `NULL` or valid NUL-terminated
/// C strings; `callbacks` pointers must stay valid until [`aether_viewer_disconnect`].
// reason: C ABI mirrors flat primitive parameters for easy P/Invoke, ctypes, and C++ interop
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_connect(
    core: *const AetherCoreHandle,
    host_id: *const c_char,
    direct_addr: *const c_char,
    relay_url: *const c_char,
    relay_token: *const c_char,
    quality_preset: *const c_char,
    target_fps: u16,
    view_only: bool,
    callbacks: AetherViewerCallbacks,
    err_out: *mut *mut c_char,
) -> *mut AetherViewerHandle {
    clear_err(err_out);
    if core.is_null() {
        write_err(err_out, "core handle is null");
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid non-null core handle.
        let handle = unsafe { &*core };
        let gate = Arc::new(CallbackGate::new());
        let bridge: Box<dyn MobileViewerCallback> = Box::new(CViewerCallbackBridge {
            cbs: callbacks,
            gate: Arc::clone(&gate),
        });
        match handle.inner.connect_viewer(
            cstr_to_string(host_id),
            cstr_to_string(direct_addr),
            cstr_to_string(relay_url),
            cstr_to_string(relay_token),
            cstr_to_string(quality_preset),
            target_fps,
            view_only,
            bridge,
        ) {
            Ok(inner) => Box::into_raw(Box::new(AetherViewerHandle { inner, gate })),
            Err(e) => {
                gate.close_and_drain();
                write_err(err_out, e.to_string());
                ptr::null_mut()
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_err(err_out, "panic inside aether_viewer_connect");
        ptr::null_mut()
    })
}

/// # Safety
/// `viewer` must be `NULL` or a live handle returned by [`aether_viewer_connect`].
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_send_pointer_move(
    viewer: *const AetherViewerHandle,
    display_id: u32,
    x: f32,
    y: f32,
    dx: i16,
    dy: i16,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*viewer };
        handle.inner.send_pointer_move(display_id, x, y, dx, dy);
    }));
}

/// # Safety
/// `viewer` must be `NULL` or a live handle; `button` must be `NULL` or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_send_mouse_button(
    viewer: *const AetherViewerHandle,
    display_id: u32,
    x: f32,
    y: f32,
    button: *const c_char,
    pressed: bool,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*viewer };
        handle
            .inner
            .send_mouse_button(display_id, x, y, cstr_to_string(button), pressed);
    }));
}

/// # Safety
/// `viewer` must be `NULL` or a live handle returned by [`aether_viewer_connect`].
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_send_mouse_wheel(
    viewer: *const AetherViewerHandle,
    display_id: u32,
    x: f32,
    y: f32,
    delta_x: f32,
    delta_y: f32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*viewer };
        handle
            .inner
            .send_mouse_wheel(display_id, x, y, delta_x, delta_y);
    }));
}

/// # Safety
/// `viewer` must be `NULL` or a live handle returned by [`aether_viewer_connect`].
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_send_key(
    viewer: *const AetherViewerHandle,
    hid_usage: u16,
    pressed: bool,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*viewer };
        handle.inner.send_key(hid_usage, pressed);
    }));
}

/// # Safety
/// `viewer` must be `NULL` or a live handle returned by [`aether_viewer_connect`].
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_select_display(
    viewer: *const AetherViewerHandle,
    display_id: u32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*viewer };
        handle.inner.select_display(display_id);
    }));
}

/// # Safety
/// `viewer` must be `NULL` or a live handle returned by [`aether_viewer_connect`].
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_request_keyframe(
    viewer: *const AetherViewerHandle,
    display_id: u32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*viewer };
        handle.inner.request_keyframe(display_id);
    }));
}

/// # Safety
/// `viewer` must be `NULL` or a live handle returned by [`aether_viewer_connect`] and not freed yet.
#[no_mangle]
pub unsafe extern "C" fn aether_viewer_disconnect(viewer: *mut AetherViewerHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if viewer.is_null() {
            return;
        }
        // SAFETY: `viewer` was allocated via `Box::into_raw` in `aether_viewer_connect`.
        let handle = unsafe { Box::from_raw(viewer) };
        handle.gate.close_and_drain();
        handle.inner.disconnect();
        drop_runtime_safe(handle);
    }));
}

/// Open a multiplexed headless tunnel session (exec / PTY / forwards / files).
///
/// # Safety
/// `core` must be `NULL` or a live handle; string parameters must be `NULL` or valid NUL-terminated C strings.
#[no_mangle]
pub unsafe extern "C" fn aether_tunnel_connect(
    core: *const AetherCoreHandle,
    host_id: *const c_char,
    direct_addr: *const c_char,
    relay_url: *const c_char,
    relay_token: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut AetherTunnelHandle {
    clear_err(err_out);
    if core.is_null() {
        write_err(err_out, "core handle is null");
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid non-null core handle.
        let handle = unsafe { &*core };
        match handle.inner.connect_tunnel(
            cstr_to_string(host_id),
            cstr_to_string(direct_addr),
            cstr_to_string(relay_url),
            cstr_to_string(relay_token),
        ) {
            Ok(inner) => Box::into_raw(Box::new(AetherTunnelHandle { inner })),
            Err(e) => {
                write_err(err_out, e.to_string());
                ptr::null_mut()
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_err(err_out, "panic inside aether_tunnel_connect");
        ptr::null_mut()
    })
}

/// Execute a one-shot remote command on the connected tunnel, returning stdout/stderr or `NULL` on error.
///
/// # Safety
/// `tunnel` must be `NULL` or a live handle; `command` must be `NULL` or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn aether_tunnel_run_exec(
    tunnel: *const AetherTunnelHandle,
    command: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut c_char {
    clear_err(err_out);
    if tunnel.is_null() {
        write_err(err_out, "tunnel handle is null");
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*tunnel };
        match handle.inner.run_exec(cstr_to_string(command), None) {
            Ok(output) => string_to_cptr(output),
            Err(e) => {
                write_err(err_out, e.to_string());
                ptr::null_mut()
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_err(err_out, "panic inside aether_tunnel_run_exec");
        ptr::null_mut()
    })
}

/// List a remote directory over the connected tunnel, returning JSON or `NULL` on error.
///
/// # Safety
/// `tunnel` must be `NULL` or a live handle; `path` must be `NULL` or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn aether_tunnel_fs_list_json(
    tunnel: *const AetherTunnelHandle,
    path: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut c_char {
    clear_err(err_out);
    if tunnel.is_null() {
        write_err(err_out, "tunnel handle is null");
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*tunnel };
        match handle.inner.fs_list(cstr_to_string(path)) {
            Ok(res) => {
                let entries: Vec<serde_json::Value> = res
                    .entries
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "name": e.name,
                            "path": e.path,
                            "is_dir": e.is_dir,
                            "size_bytes": e.size_bytes,
                            "modified_unix_secs": e.modified_unix_secs,
                        })
                    })
                    .collect();
                let body = serde_json::json!({
                    "resolved_path": res.resolved_path,
                    "parent_path": res.parent_path,
                    "entries": entries,
                })
                .to_string();
                string_to_cptr(body)
            }
            Err(e) => {
                write_err(err_out, e.to_string());
                ptr::null_mut()
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_err(err_out, "panic inside aether_tunnel_fs_list_json");
        ptr::null_mut()
    })
}

/// Query recent remote audit entries over the connected tunnel, returning a JSON array or `NULL` on error.
///
/// # Safety
/// `tunnel` must be `NULL` or a live handle.
#[no_mangle]
pub unsafe extern "C" fn aether_tunnel_query_audit_json(
    tunnel: *const AetherTunnelHandle,
    limit: u32,
    err_out: *mut *mut c_char,
) -> *mut c_char {
    clear_err(err_out);
    if tunnel.is_null() {
        write_err(err_out, "tunnel handle is null");
        return ptr::null_mut();
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes a valid handle.
        let handle = unsafe { &*tunnel };
        match handle.inner.query_audit_raw(limit) {
            Ok(entries) => {
                let body: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "timestamp_unix_ms": e.timestamp_unix_ms,
                            "peer_id": e.peer_id,
                            "action": e.action,
                            "detail": e.detail,
                            "allowed": e.allowed,
                        })
                    })
                    .collect();
                string_to_cptr(serde_json::Value::Array(body).to_string())
            }
            Err(e) => {
                write_err(err_out, e.to_string());
                ptr::null_mut()
            }
        }
    }))
    .unwrap_or_else(|_| {
        write_err(err_out, "panic inside aether_tunnel_query_audit_json");
        ptr::null_mut()
    })
}

/// # Safety
/// `tunnel` must be `NULL` or a live handle returned by [`aether_tunnel_connect`] and not freed yet.
#[no_mangle]
pub unsafe extern "C" fn aether_tunnel_disconnect(tunnel: *mut AetherTunnelHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if tunnel.is_null() {
            return;
        }
        // SAFETY: `tunnel` was allocated via `Box::into_raw` in `aether_tunnel_connect`.
        let handle = unsafe { Box::from_raw(tunnel) };
        handle.inner.disconnect();
        drop_runtime_safe(handle);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_abi_core_identity_version_and_invite_roundtrip() {
        assert!(aether_protocol_version() >= 1);

        let ver_ptr = aether_sdk_version();
        assert!(!ver_ptr.is_null());
        let ver = cstr_to_string(ver_ptr);
        unsafe { aether_string_free(ver_ptr) };
        assert!(!ver.is_empty());

        let mut nx = -1.0f32;
        let mut ny = -1.0f32;
        unsafe {
            aether_map_viewport_point(
                960.0, 540.0, 1920.0, 1080.0, 1920.0, 1080.0, &mut nx, &mut ny,
            );
        }
        assert!((nx - 0.5).abs() < 0.01);
        assert!((ny - 0.5).abs() < 0.01);

        let uri = CString::new(
            "aether://connect?id=2aa03c1148292f7d871a7e962138e24ffe91de450293f4a31d3258437608a98a&name=Studio&relay=https%3A%2F%2Frelay.example.com",
        )
        .unwrap();
        let parsed_ptr = unsafe { aether_parse_pair_uri_json(uri.as_ptr()) };
        assert!(!parsed_ptr.is_null());
        let parsed_json: serde_json::Value =
            serde_json::from_str(&cstr_to_string(parsed_ptr)).expect("valid json");
        unsafe { aether_string_free(parsed_ptr) };
        assert_eq!(parsed_json["device_name"], "Studio");
        assert_eq!(parsed_json["relay_url"], "https://relay.example.com");

        let dir = std::env::temp_dir().join(format!("aether-c-abi-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c_dir = CString::new(dir.to_string_lossy().as_ref()).unwrap();
        let c_name = CString::new("C-ABI-Test").unwrap();
        let mut err_ptr: *mut c_char = ptr::null_mut();
        let core = unsafe { aether_core_create(c_dir.as_ptr(), c_name.as_ptr(), &mut err_ptr) };
        assert!(err_ptr.is_null());
        assert!(!core.is_null());

        let id_ptr = unsafe { aether_core_local_endpoint_id(core) };
        assert!(!id_ptr.is_null());
        let id = cstr_to_string(id_ptr);
        unsafe { aether_string_free(id_ptr) };
        assert_eq!(id.len(), 64);

        unsafe { aether_core_destroy(core) };
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c_abi_live_loopback_quic_probe_tunnel_and_viewer_frame_roundtrip() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        use aether_core::config::HostConfig;
        use aether_core::negotiation::HostMediaCapabilities;
        use aether_core::session::host_perform_handshake;
        use aether_core::tunnel::{serve_tunnel_connection, TunnelHostContext};
        use aether_protocol::media::{BitDepth, ChromaSubsampling, VideoCodec, VideoDeliveryMode};
        use aether_protocol::tunnel::TunnelCapabilities;
        use aether_transport::fec::FecFrameDescriptor;
        use aether_transport::iroh_backend::AetherEndpoint;
        use aether_transport::session::TransportConfig;

        let dir = std::env::temp_dir().join(format!("aether-c-abi-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c_dir = CString::new(dir.to_string_lossy().as_ref()).unwrap();
        let c_name = CString::new("C-ABI-Viewer").unwrap();
        let mut err_ptr: *mut c_char = ptr::null_mut();
        let core = unsafe { aether_core_create(c_dir.as_ptr(), c_name.as_ptr(), &mut err_ptr) };
        assert!(err_ptr.is_null());
        assert!(!core.is_null());
        let viewer_id_ptr = unsafe { aether_core_local_endpoint_id(core) };
        let viewer_id = cstr_to_string(viewer_id_ptr);
        unsafe { aether_string_free(viewer_id_ptr) };

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio rt");

        // Spin up a real local loopback Host accepting both tunnel & desktop sessions.
        let mut host_transport = TransportConfig::loopback();
        host_transport.allowed_peer_ids = vec![viewer_id.clone()];
        let host_cfg = HostConfig {
            device_name: "Loopback-Test-Host".to_string(),
            transport: host_transport.clone(),
            prevent_sleep: false,
            enable_virtual_display: false,
            tunnel_capabilities: TunnelCapabilities::default(),
        };
        let host_ep = rt
            .block_on(AetherEndpoint::bind(host_transport, None))
            .expect("bind loopback host");
        let host_id = host_ep.endpoint_id().to_string();
        let direct_addr = host_ep
            .endpoint_addr()
            .ip_addrs()
            .next()
            .expect("loopback socket addr")
            .to_string();

        let fake_annex_b: Vec<u8> = vec![
            0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x1E, 0, 0, 0, 1, 0x65, 0x88, 0xAA, 0xBB,
        ];
        let expected_payload = fake_annex_b.clone();
        let host_ep_bg = host_ep.clone();
        let viewer_id_for_acl = viewer_id.clone();
        let host_task = rt.spawn(async move {
            let mut acl = aether_core::peer_acl::PeerAcl::default();
            acl.insert(
                &viewer_id_for_acl.to_ascii_lowercase(),
                aether_protocol::tunnel::PeerPermissions::default(),
                None,
            );
            let tunnel_ctx = TunnelHostContext::new(
                host_cfg.device_name.clone(),
                Arc::new(std::sync::RwLock::new(TunnelCapabilities::default())),
                None,
            )
            .with_peer_acl(Arc::new(std::sync::RwLock::new(acl)));
            let caps = HostMediaCapabilities {
                supported_codecs: vec![VideoCodec::H264],
                supported_chroma: vec![ChromaSubsampling::Yuv420],
                supported_bit_depths: vec![BitDepth::Bit8],
                supports_still_rgb_refinement: false,
            };
            let displays = vec![aether_protocol::control::DisplayDescriptor {
                display_id: 0,
                name: "Loopback Display".to_string(),
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                scale_factor_milli: 1000,
                is_primary: true,
                is_virtual: false,
            }];

            while let Ok(conn) = host_ep_bg.accept_authorized().await {
                if conn.is_tunnel() {
                    let ctx = tunnel_ctx.clone();
                    tokio::spawn(async move {
                        serve_tunnel_connection(conn, ctx).await;
                    });
                    continue;
                }
                let h_cfg = host_cfg.clone();
                let h_caps = caps.clone();
                let h_disps = displays.clone();
                let frame_bytes = fake_annex_b.clone();
                tokio::spawn(async move {
                    if let Ok(sess) =
                        host_perform_handshake(&conn, &h_cfg, &h_caps, h_disps, None).await
                    {
                        let (_tx, _rx) = sess.control.split();
                        let mut sender = conn.video_sender();
                        let desc = FecFrameDescriptor {
                            frame_id: 1,
                            display_id: 0,
                            codec: VideoCodec::H264,
                            chroma: ChromaSubsampling::Yuv420,
                            bit_depth: BitDepth::Bit8,
                            is_keyframe: true,
                            timestamp_us: 12345,
                        };
                        let _ = sender
                            .send_frame(
                                VideoDeliveryMode::RelayCancellableStream,
                                desc,
                                500,
                                &frame_bytes,
                                0.0,
                            )
                            .await;
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                });
            }
        });

        let c_host = CString::new(host_id.as_str()).unwrap();
        let c_direct = CString::new(direct_addr.as_str()).unwrap();
        let c_empty = CString::new("").unwrap();

        // 1. Live Probe over QUIC loopback
        let probe_ptr = unsafe {
            aether_core_probe_host_json(
                core,
                c_host.as_ptr(),
                c_direct.as_ptr(),
                c_empty.as_ptr(),
                c_empty.as_ptr(),
            )
        };
        assert!(!probe_ptr.is_null());
        let probe: serde_json::Value =
            serde_json::from_str(&cstr_to_string(probe_ptr)).expect("probe json");
        unsafe { aether_string_free(probe_ptr) };
        assert_eq!(probe["online"], true, "probe response: {probe}");
        assert_eq!(probe["device_name"], "Loopback-Test-Host");

        // 2. Live Tunnel fs_list over QUIC loopback
        let mut tun_err: *mut c_char = ptr::null_mut();
        let tunnel = unsafe {
            aether_tunnel_connect(
                core,
                c_host.as_ptr(),
                c_direct.as_ptr(),
                c_empty.as_ptr(),
                c_empty.as_ptr(),
                &mut tun_err,
            )
        };
        assert!(tun_err.is_null());
        assert!(!tunnel.is_null());
        let fs_ptr = unsafe { aether_tunnel_fs_list_json(tunnel, c_empty.as_ptr(), &mut tun_err) };
        assert!(tun_err.is_null());
        assert!(!fs_ptr.is_null());
        let fs_json: serde_json::Value =
            serde_json::from_str(&cstr_to_string(fs_ptr)).expect("fs json");
        unsafe { aether_string_free(fs_ptr) };
        assert!(!fs_json["resolved_path"].as_str().unwrap_or("").is_empty());
        let audit_ptr = unsafe { aether_tunnel_query_audit_json(tunnel, 10, &mut tun_err) };
        assert!(tun_err.is_null());
        assert!(!audit_ptr.is_null());
        let audit_json: serde_json::Value =
            serde_json::from_str(&cstr_to_string(audit_ptr)).expect("audit json");
        unsafe { aether_string_free(audit_ptr) };
        assert!(audit_json.is_array(), "audit response: {audit_json}");
        unsafe { aether_tunnel_disconnect(tunnel) };

        // 3. Live Viewer Connect + Video Frame Delivery + Input Calls over QUIC loopback
        struct CallbackState {
            connected: AtomicBool,
            frame_count: AtomicUsize,
            disconnected_count: AtomicUsize,
            last_payload: Mutex<Vec<u8>>,
        }
        let cb_state = Box::new(CallbackState {
            connected: AtomicBool::new(false),
            frame_count: AtomicUsize::new(0),
            disconnected_count: AtomicUsize::new(0),
            last_payload: Mutex::new(Vec::new()),
        });
        let cb_ptr = Box::into_raw(cb_state);

        unsafe extern "C" fn on_conn(ud: *mut c_void, info_json: *const c_char) {
            let st = unsafe { &*(ud as *const CallbackState) };
            let s = cstr_to_string(info_json);
            if s.contains("Loopback-Test-Host") {
                st.connected.store(true, Ordering::SeqCst);
            }
        }
        unsafe extern "C" fn on_disc(ud: *mut c_void, _reason: *const c_char) {
            let st = unsafe { &*(ud as *const CallbackState) };
            st.disconnected_count.fetch_add(1, Ordering::SeqCst);
        }
        unsafe extern "C" fn on_frame(
            ud: *mut c_void,
            _frame_id: u64,
            _display_id: u32,
            _codec: *const c_char,
            is_keyframe: bool,
            _ts: u64,
            payload: *const u8,
            payload_len: usize,
        ) {
            let st = unsafe { &*(ud as *const CallbackState) };
            if is_keyframe && !payload.is_null() && payload_len > 0 {
                let bytes = unsafe { std::slice::from_raw_parts(payload, payload_len) }.to_vec();
                if let Ok(mut g) = st.last_payload.lock() {
                    *g = bytes;
                }
                st.frame_count.fetch_add(1, Ordering::SeqCst);
            }
        }

        let callbacks = AetherViewerCallbacks {
            user_data: cb_ptr as *mut c_void,
            on_connected_json: Some(on_conn),
            on_video_frame: Some(on_frame),
            on_telemetry_json: None,
            on_clipboard_text: None,
            on_host_notice: None,
            on_disconnected: Some(on_disc),
        };
        let c_preset = CString::new("smooth").unwrap();
        let previous_error = string_to_cptr("stale".to_string());
        let mut stale_err = previous_error;
        let viewer = unsafe {
            aether_viewer_connect(
                core,
                c_host.as_ptr(),
                c_direct.as_ptr(),
                c_empty.as_ptr(),
                c_empty.as_ptr(),
                c_preset.as_ptr(),
                60,
                false,
                callbacks,
                &mut stale_err,
            )
        };
        unsafe { aether_string_free(previous_error) };
        assert!(
            stale_err.is_null(),
            "err_out must be cleared to NULL on success"
        );
        assert!(!viewer.is_null());

        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            let st = unsafe { &*cb_ptr };
            if st.connected.load(Ordering::SeqCst) && st.frame_count.load(Ordering::SeqCst) >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let st = unsafe { &*cb_ptr };
        assert!(
            st.connected.load(Ordering::SeqCst),
            "viewer C callback on_connected_json never fired"
        );
        assert!(
            st.frame_count.load(Ordering::SeqCst) >= 1,
            "viewer C callback on_video_frame never fired"
        );
        assert_eq!(
            st.last_payload.lock().unwrap().as_slice(),
            expected_payload.as_slice()
        );

        // Exercise pointer + keyboard C ABI calls on the live connection, then disconnect and
        // IMMEDIATELY free `cb_ptr` (verifying `CallbackGate` prevents post-disconnect UAF).
        unsafe {
            aether_viewer_send_pointer_move(viewer, 0, 0.5, 0.5, 4, -2);
            aether_viewer_send_key(viewer, 0x04, true);
            aether_viewer_send_key(viewer, 0x04, false);
            aether_viewer_disconnect(viewer);
            let freed = Box::from_raw(cb_ptr);
            assert_eq!(
                freed.disconnected_count.load(Ordering::SeqCst),
                0,
                "on_disconnected must not fire after explicit aether_viewer_disconnect"
            );
        }
        std::thread::sleep(Duration::from_millis(120));

        host_task.abort();
        rt.block_on(host_ep.close());
        drop(rt);
        unsafe {
            aether_core_destroy(core);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c_abi_callback_gate_suppresses_late_callbacks_and_sanitizes_interior_nuls() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let gate = Arc::new(CallbackGate::new());
        let seen = Box::into_raw(Box::new((AtomicUsize::new(0), Mutex::new(String::new()))));

        unsafe extern "C" fn on_clip(ud: *mut c_void, text: *const c_char) {
            let (count, last) = unsafe { &*(ud as *const (AtomicUsize, Mutex<String>)) };
            count.fetch_add(1, Ordering::SeqCst);
            *last.lock().unwrap() = cstr_to_string(text);
        }

        let bridge = CViewerCallbackBridge {
            cbs: AetherViewerCallbacks {
                user_data: seen as *mut c_void,
                on_connected_json: None,
                on_video_frame: None,
                on_telemetry_json: None,
                on_clipboard_text: Some(on_clip),
                on_host_notice: None,
                on_disconnected: None,
            },
            gate: Arc::clone(&gate),
        };

        // Interior NUL bytes must be sanitized instead of silently dropping the callback.
        bridge.on_clipboard_text("hello\0world".to_string());
        {
            let (count, last) = unsafe { &*seen };
            assert_eq!(count.load(Ordering::SeqCst), 1);
            assert_eq!(*last.lock().unwrap(), "hello world");
        }

        // Closing the gate must suppress all subsequent stale callbacks.
        gate.close_and_drain();
        bridge.on_clipboard_text("stale after disconnect".to_string());
        unsafe {
            let boxed = Box::from_raw(seen);
            assert_eq!(boxed.0.load(Ordering::SeqCst), 1);
        }
    }
}
