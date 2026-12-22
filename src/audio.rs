#![allow(dead_code, non_snake_case)]

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::win32::*;

// ---------------------------------------------------------------------------
// Raw COM helpers (mirrors sys.rs style: raw vtable, no windows crate)
// ---------------------------------------------------------------------------

const VT_LPWSTR: u16 = 31;
const ALL_ROLES: [u32; 3] = [ER_E_CONSOLE, ER_E_MULTIMEDIA, ER_E_COMMUNICATIONS];

#[inline]
unsafe fn vt(obj: *mut c_void, idx: usize) -> usize {
    let vtbl = *(obj as *const *const usize);
    *vtbl.add(idx)
}

unsafe fn add_ref(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 1));
        let _ = f(obj);
    }
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 2));
        let _ = f(obj);
    }
}

/// Ensure COM is initialized on the calling thread without fighting an existing
/// STA or MTA apartment (S_OK=0, S_FALSE=1, RPC_E_CHANGED_MODE=0x80010106 are all OK).
unsafe fn ensure_com_init() {
    let _ = CoInitializeEx(null_mut(), 2 /* COINIT_APARTMENTTHREADED */);
}

unsafe fn create_mm_enumerator() -> *mut c_void {
    ensure_com_init();
    let mut en: *mut c_void = null_mut();
    let hr = CoCreateInstance(&CLSID_MMDEV_ENUM, null_mut(), CLSCTX_ALL, &IID_IMMDEV_ENUM, &mut en);
    if hr == 0 && !en.is_null() { en } else { null_mut() }
}

unsafe fn get_device_id(dev: *mut c_void) -> Option<String> {
    if dev.is_null() { return None; }
    let get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
        std::mem::transmute(vt(dev, IMMDEV_GET_ID));
    let mut buf: *mut u16 = null_mut();
    if get_id(dev, &mut buf) == 0 && !buf.is_null() {
        let s = wide_to_string(buf);
        CoTaskMemFree(buf as *mut c_void);
        if s.is_empty() { None } else { Some(s) }
    } else {
        None
    }
}

unsafe fn get_default_render_device(en: *mut c_void, role: u32) -> *mut c_void {
    if en.is_null() { return null_mut(); }
    let get_def: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32 =
        std::mem::transmute(vt(en, 4));
    let mut dev: *mut c_void = null_mut();
    if get_def(en, EDATA_FLOW_E_RENDER as i32, role as i32, &mut dev) == 0 && !dev.is_null() {
        dev
    } else {
        null_mut()
    }
}

unsafe fn activate_endpoint_volume(dev: *mut c_void) -> *mut c_void {
    if dev.is_null() { return null_mut(); }
    let act: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(vt(dev, 3));
    let mut ep: *mut c_void = null_mut();
    if act(dev, &IID_IAUDIO_END_VOL, CLSCTX_ALL, null_mut(), &mut ep) == 0 && !ep.is_null() {
        ep
    } else {
        null_mut()
    }
}

unsafe fn read_ep_state(ep: *mut c_void) -> Option<(u32, bool)> {
    if ep.is_null() { return None; }
    let get_lvl: unsafe extern "system" fn(*mut c_void, *mut f32) -> i32 =
        std::mem::transmute(vt(ep, AEPV_GET_MASTER_VOL_SCALAR));
    let get_mute: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
        std::mem::transmute(vt(ep, AEPV_GET_MUTE));
    let mut s = 0.0f32;
    let mut m = 0i32;
    let hr1 = get_lvl(ep, &mut s);
    let hr2 = get_mute(ep, &mut m);
    if hr1 != 0 || hr2 != 0 { return None; }
    Some(((s.clamp(0.0, 1.0) * 100.0).round() as u32, m != 0))
}

unsafe fn current_default_render_id() -> Option<String> {
    let en = create_mm_enumerator();
    if en.is_null() { return None; }
    let mut dev = get_default_render_device(en, ER_E_MULTIMEDIA);
    if dev.is_null() {
        dev = get_default_render_device(en, ER_E_CONSOLE);
    }
    let id = if !dev.is_null() {
        let s = get_device_id(dev);
        release(dev);
        s
    } else {
        None
    };
    release(en);
    id
}

/// Pure helper: deduplicate endpoint IDs across the 3 ERole slots preserving order.
pub fn dedup_endpoint_ids(ids: &[Option<String>]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for opt in ids {
        if let Some(id) = opt {
            if !id.is_empty() && seen.insert(id.to_ascii_lowercase()) {
                out.push(id.clone());
            }
        }
    }
    out
}

/// Pure helper: detect when a connected Bluetooth audio device matches a
/// non-default active render endpoint.
pub fn bt_connected_but_not_default_from_lists(
    output_devices: &[(String, String, bool)],
    connected_bt_names: &[String],
) -> bool {
    if output_devices.is_empty() || connected_bt_names.is_empty() {
        return false;
    }
    let default_name = output_devices
        .iter()
        .find(|(_, _, is_def)| *is_def)
        .map(|(_, name, _)| name.to_ascii_lowercase())
        .unwrap_or_default();

    for bt_name in connected_bt_names {
        let bt_low = bt_name.trim().to_ascii_lowercase();
        if bt_low.is_empty() { continue; }
        // Already routing to this BT device
        if !default_name.is_empty() && (default_name.contains(&bt_low) || bt_low.contains(&default_name)) {
            continue;
        }
        // Exists as an active non-default playback endpoint
        if output_devices.iter().any(|(_, name, is_def)| {
            if *is_def { return false; }
            let nlow = name.to_ascii_lowercase();
            !nlow.is_empty() && (nlow.contains(&bt_low) || bt_low.contains(&nlow))
        }) {
            return true;
        }
    }
    false
}

/// Pure helper: pick a newly connected active output endpoint to auto-switch to
/// when a sound device arrives.
/// - Returns `None` if no new endpoint ID appeared (respects user's manual choice).
/// - Prefers stereo A2DP `Headphones` over `Hands-Free` / `Headset` mono when both
///   endpoints activate together for a Bluetooth headset.
pub fn pick_newly_connected_output(
    prev_ids_lower: &HashSet<String>,
    current: &[(String, String, bool)],
) -> Option<String> {
    let mut candidates: Vec<&(String, String, bool)> = current
        .iter()
        .filter(|(id, _, _)| !id.is_empty() && !prev_ids_lower.contains(&id.to_ascii_lowercase()))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|(_, name, _)| {
        let low = name.to_ascii_lowercase();
        let is_hands_free = low.contains("hands-free") || low.contains("ag audio");
        let is_headphones = low.contains("headphones");
        let is_headset = low.contains("headset");
        if is_headphones && !is_hands_free {
            0u8
        } else if !is_hands_free && !is_headset {
            1u8
        } else if is_headset && !is_hands_free {
            2u8
        } else {
            3u8
        }
    });
    Some(candidates[0].0.clone())
}

/// Pure fallback picker: if active outputs exist and none is currently default
/// (e.g. Bluetooth dropped mid-stream), prefer built-in Speakers so audio never
/// stalls silently on a dead endpoint.
pub fn fallback_output_when_missing(active: &[(String, String, bool)]) -> Option<String> {
    if active.is_empty() || active.iter().any(|(_, _, is_def)| *is_def) {
        return None;
    }
    active
        .iter()
        .find(|(_, n, _)| n.to_ascii_lowercase().contains("speaker"))
        .or_else(|| active.first())
        .map(|(id, _, _)| id.clone())
}

/// Pure helper: return addresses of connected classic BT audio devices whose
/// endpoint exists in Windows as `NOTPRESENT`/`UNPLUGGED` while missing from the
/// active playback list (so Refresh / recovery can cycle A2DP cleanly).
pub fn bt_connected_missing_active_endpoint(
    active_outputs: &[(String, String, bool)],
    all_outputs: &[(String, String, bool)],
    connected_bt: &[(String, u64, bool)], // (name, addr, is_ble)
) -> Vec<u64> {
    let mut stuck = Vec::new();
    for (bt_name, addr, is_ble) in connected_bt {
        if *is_ble || *addr == 0 {
            continue;
        }
        let bt_low = bt_name.trim().to_ascii_lowercase();
        if bt_low.is_empty() {
            continue;
        }
        let has_active = active_outputs.iter().any(|(_, n, _)| n.to_ascii_lowercase().contains(&bt_low));
        if has_active {
            continue;
        }
        let has_inactive = all_outputs.iter().any(|(_, n, _)| n.to_ascii_lowercase().contains(&bt_low));
        if has_inactive {
            stuck.push(*addr);
        }
    }
    stuck
}

/// Lightweight helper for Control Center UI: returns true if a connected
/// Bluetooth device has an active playback endpoint that is NOT currently default.
pub fn is_bt_connected_but_not_default() -> bool {
    let devs = list_output_devices();
    let (_, _, _, _, _, bt_devs, _) = crate::radios::snapshot();
    let connected: Vec<String> = bt_devs
        .into_iter()
        .filter(|d| d.connected)
        .map(|d| d.name)
        .collect();
    bt_connected_but_not_default_from_lists(&devs, &connected)
}

/// Pure helper: returns true only when an external audio notification changed
/// the volume percentage or mute state (prevents double-OSD on self writes).
#[inline]
pub fn should_emit_external_volume_ui(old_pct: u32, old_muted: bool, new_pct: u32, new_muted: bool) -> bool {
    old_pct != new_pct || old_muted != new_muted
}

// ---------------------------------------------------------------------------
// Proper #[repr(C)] COM IAudioEndpointVolumeCallback (deadlock- & crash-safe)
// ---------------------------------------------------------------------------

const IID_IUNKNOWN: Guid = make_guid(0x00000000, 0x0000, 0x0000, [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46]);
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;

#[repr(C)]
struct AepvCallbackVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    on_notify: unsafe extern "system" fn(*mut c_void, *const c_void) -> i32,
}

#[repr(C)]
struct AepvCallback {
    vtbl: *const AepvCallbackVtbl,
    refs: AtomicU32,
}

#[inline]
unsafe fn guid_eq(a: *const Guid, b: &Guid) -> bool {
    if a.is_null() { return false; }
    let ba = std::slice::from_raw_parts(a as *const u8, std::mem::size_of::<Guid>());
    let bb = std::slice::from_raw_parts(b as *const Guid as *const u8, std::mem::size_of::<Guid>());
    ba == bb
}

unsafe extern "system" fn aepv_cb_qi(this: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() { return E_POINTER; }
    if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_AEPV_CALLBACK) {
        *ppv = this;
        aepv_cb_add_ref(this);
        0
    } else {
        *ppv = null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn aepv_cb_add_ref(this: *mut c_void) -> u32 {
    (*(this as *const AepvCallback)).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn aepv_cb_release(this: *mut c_void) -> u32 {
    let cb = this as *mut AepvCallback;
    let prev = (*cb).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(cb));
    }
    prev - 1
}

unsafe extern "system" fn aepv_cb_on_notify(_this: *mut c_void, _p_notify: *const c_void) -> i32 {
    // Lock-free: wake the UI thread to read the verified endpoint state.
    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if !mh.is_null() {
        let _ = PostMessageW(mh, WM_APP_VOLUME_CHANGED, 0, 0);
    }
    0
}

static AEPV_CB_VTBL: AepvCallbackVtbl = AepvCallbackVtbl {
    query_interface: aepv_cb_qi,
    add_ref: aepv_cb_add_ref,
    release: aepv_cb_release,
    on_notify: aepv_cb_on_notify,
};

fn create_aepv_callback() -> *mut c_void {
    Box::into_raw(Box::new(AepvCallback {
        vtbl: &AEPV_CB_VTBL,
        refs: AtomicU32::new(1),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Audio endpoint state
// ---------------------------------------------------------------------------

struct AudioBackendInner {
    ep: *mut c_void,       // IAudioEndpointVolume (owned, refcount >= 1)
    cb: *mut c_void,       // IAudioEndpointVolumeCallback (owned ref, unregistered on release)
    ep_id: Option<String>, // cached IMMDevice::GetId for stale detection
    volume_pct: u32,       // last known real volume
    muted: bool,           // last known real mute
    dragging: AtomicBool,
    valid: AtomicBool,
}

unsafe impl Send for AudioBackendInner {}
unsafe impl Sync for AudioBackendInner {}

impl AudioBackendInner {
    unsafe fn release_ep(&mut self) {
        if !self.ep.is_null() && !self.cb.is_null() {
            let unreg: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                std::mem::transmute(vt(self.ep, AEPV_UNREGISTER_CALLBACK));
            let _ = unreg(self.ep, self.cb);
            aepv_cb_release(self.cb);
            self.cb = null_mut();
        } else if !self.cb.is_null() {
            aepv_cb_release(self.cb);
            self.cb = null_mut();
        }
        if !self.ep.is_null() {
            release(self.ep);
            self.ep = null_mut();
        }
        self.ep_id = None;
        self.valid.store(false, Ordering::Relaxed);
    }
}

impl Drop for AudioBackendInner {
    fn drop(&mut self) {
        unsafe { self.release_ep(); }
    }
}

pub struct AudioBackend {
    inner: Arc<Mutex<AudioBackendInner>>,
}

static AUDIO: OnceLock<AudioBackend> = OnceLock::new();

pub fn audio_backend() -> &'static AudioBackend {
    AUDIO.get_or_init(AudioBackend::new)
}

impl AudioBackend {
    pub fn new() -> Self {
        let inner = Arc::new(Mutex::new(AudioBackendInner {
            ep: null_mut(),
            cb: null_mut(),
            ep_id: None,
            volume_pct: 50,
            muted: false,
            dragging: AtomicBool::new(false),
            valid: AtomicBool::new(false),
        }));
        let this = AudioBackend { inner };
        this.rebind_endpoint();
        this
    }

    /// (Re)acquire the default eRender endpoint's IAudioEndpointVolume and
    /// register a proper COM vtable IAudioEndpointVolumeCallback so Bluetooth
    /// headphone (AVRCP) and external mixer volume changes notify immediately.
    pub fn rebind_endpoint(&self) {
        unsafe {
            let en = create_mm_enumerator();
            if en.is_null() {
                let mut g = self.inner.lock().unwrap();
                g.release_ep();
                return;
            }
            let mut dev = get_default_render_device(en, ER_E_MULTIMEDIA);
            if dev.is_null() {
                dev = get_default_render_device(en, ER_E_CONSOLE);
            }
            let (ep, ep_id) = if !dev.is_null() {
                let id = get_device_id(dev);
                let ep_out = activate_endpoint_volume(dev);
                release(dev);
                (ep_out, id)
            } else {
                (null_mut(), None)
            };
            release(en);

            let mut g = self.inner.lock().unwrap();
            g.release_ep();
            if ep.is_null() {
                return;
            }
            g.ep = ep;
            g.ep_id = ep_id;
            if let Some((pct, muted)) = read_ep_state(ep) {
                g.volume_pct = pct;
                g.muted = muted;
                g.valid.store(true, Ordering::Relaxed);
                let cb = create_aepv_callback();
                let reg: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                    std::mem::transmute(vt(ep, AEPV_REGISTER_CALLBACK));
                if reg(ep, cb) == 0 {
                    g.cb = cb;
                } else {
                    aepv_cb_release(cb);
                }
            } else {
                g.release_ep();
            }
        }
    }

    /// Ensure cached endpoint matches the current default eRender endpoint.
    /// Rebinds automatically when headphones/BT connect or disconnect.
    fn ensure_current_endpoint(&self) {
        let cur_id = unsafe { current_default_render_id() };
        let needs_rebind = {
            let g = self.inner.lock().unwrap();
            !g.valid.load(Ordering::Relaxed)
                || g.ep.is_null()
                || match (&g.ep_id, &cur_id) {
                    (Some(a), Some(b)) => !a.eq_ignore_ascii_case(b),
                    (None, Some(_)) => true,
                    (Some(_), None) => true,
                    (None, None) => false,
                }
        };
        if needs_rebind {
            self.rebind_endpoint();
        }
    }

    /// Returns an AddRef'd IAudioEndpointVolume pointer that the caller MUST release().
    fn acquire_ep(&self) -> *mut c_void {
        let g = self.inner.lock().unwrap();
        if !g.valid.load(Ordering::Relaxed) || g.ep.is_null() {
            return null_mut();
        }
        unsafe { add_ref(g.ep); }
        g.ep
    }

    pub fn read(&self) -> (u32, bool) {
        let ep = self.acquire_ep();
        if !ep.is_null() {
            let res = unsafe {
                let r = read_ep_state(ep);
                release(ep);
                r
            };
            if let Some((pct, muted)) = res {
                let mut g = self.inner.lock().unwrap();
                g.volume_pct = pct;
                g.muted = muted;
                return (pct, muted);
            }
            // Endpoint went stale (e.g., device unplugged) — rebind once and retry.
            self.rebind_endpoint();
            let ep2 = self.acquire_ep();
            if !ep2.is_null() {
                let res2 = unsafe {
                    let r = read_ep_state(ep2);
                    release(ep2);
                    r
                };
                if let Some((pct, muted)) = res2 {
                    let mut g = self.inner.lock().unwrap();
                    g.volume_pct = pct;
                    g.muted = muted;
                    return (pct, muted);
                }
            }
        }
        let g = self.inner.lock().unwrap();
        (g.volume_pct, g.muted)
    }

    pub fn set_pct(&self, pct: u32) -> bool {
        self.ensure_current_endpoint();
        let val = (pct.min(100) as f32) / 100.0;
        let ep = self.acquire_ep();
        if ep.is_null() { return false; }
        unsafe {
            let set_lvl: unsafe extern "system" fn(*mut c_void, f32, *const c_void) -> i32 =
                std::mem::transmute(vt(ep, AEPV_SET_MASTER_VOL_SCALAR));
            let hr = set_lvl(ep, val, null());
            release(ep);
            if hr == 0 {
                true
            } else {
                self.invalidate_and_retry();
                false
            }
        }
    }

    pub fn set_mute(&self, mute: bool) -> bool {
        let (_, m) = self.set_mute_verified(mute);
        m == mute
    }

    /// Apply mute across every distinct active eRender default endpoint across
    /// all 3 roles (eConsole=0, eMultimedia=1, eCommunications=2), deduplicated
    /// by IMMDevice::GetId, then read back the verified GetMute() / scalar level.
    pub fn set_mute_verified(&self, mute: bool) -> (u32, bool) {
        self.ensure_current_endpoint();
        unsafe {
            let en = create_mm_enumerator();
            let b_mute: i32 = if mute { 1 } else { 0 };
            let mut role_ids: [Option<String>; 3] = [None, None, None];
            let mut role_eps: Vec<(String, *mut c_void)> = Vec::new();
            let mut primary_ep: *mut c_void = null_mut();

            if !en.is_null() {
                // Collect active eRender default endpoints for all 3 roles.
                let mut raw_pairs: Vec<(u32, Option<String>, *mut c_void)> = Vec::with_capacity(3);
                for (i, &role) in ALL_ROLES.iter().enumerate() {
                    let dev = get_default_render_device(en, role);
                    if !dev.is_null() {
                        let id = get_device_id(dev);
                        let ep = activate_endpoint_volume(dev);
                        release(dev);
                        role_ids[i] = id.clone();
                        raw_pairs.push((role, id, ep));
                    }
                }
                release(en);

                let unique_ids = dedup_endpoint_ids(&role_ids);
                for uid in &unique_ids {
                    if let Some((_, _, ep)) = raw_pairs.iter_mut().find(|(_, id, ep)| {
                        !ep.is_null() && id.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(uid))
                    }) {
                        let taken = *ep;
                        *ep = null_mut();
                        role_eps.push((uid.clone(), taken));
                    }
                }
                // Release any duplicate endpoint pointers we didn't keep.
                for (_, _, ep) in raw_pairs {
                    if !ep.is_null() { release(ep); }
                }
            }

            let mut any_ok = false;
            for (id, ep) in &role_eps {
                let set_m: unsafe extern "system" fn(*mut c_void, i32, *const c_void) -> i32 =
                    std::mem::transmute(vt(*ep, AEPV_SET_MUTE));
                let hr = set_m(*ep, b_mute, null());
                if hr == 0 {
                    any_ok = true;
                }
                if primary_ep.is_null() && role_ids[ER_E_MULTIMEDIA as usize].as_deref().is_some_and(|s| s.eq_ignore_ascii_case(id)) {
                    primary_ep = *ep;
                }
            }
            if primary_ep.is_null() {
                if let Some((_, ep)) = role_eps.first() {
                    primary_ep = *ep;
                }
            }

            let verified = if !primary_ep.is_null() {
                read_ep_state(primary_ep)
            } else {
                None
            };

            for (_, ep) in role_eps {
                release(ep);
            }

            if let Some((pct, muted2)) = verified {
                let mut g = self.inner.lock().unwrap();
                g.volume_pct = pct;
                g.muted = muted2;
                return (pct, muted2);
            }

            if !any_ok {
                self.invalidate_and_retry();
            }
            let g = self.inner.lock().unwrap();
            (g.volume_pct, g.muted)
        }
    }

    /// Set master volume scalar on the active default eRender endpoint and read
    /// back verified (pct, muted) state. Automatically rebinds if stale.
    pub fn set_pct_verified(&self, pct: u32) -> (u32, bool) {
        self.ensure_current_endpoint();
        let ep = self.acquire_ep();
        if ep.is_null() {
            let g = self.inner.lock().unwrap();
            return (g.volume_pct, g.muted);
        }
        unsafe {
            let set_lvl: unsafe extern "system" fn(*mut c_void, f32, *const c_void) -> i32 =
                std::mem::transmute(vt(ep, AEPV_SET_MASTER_VOL_SCALAR));
            let hr = set_lvl(ep, (pct.min(100) as f32) / 100.0, null());
            let verified = read_ep_state(ep);
            release(ep);
            if hr != 0 {
                self.invalidate_and_retry();
                let g = self.inner.lock().unwrap();
                return (g.volume_pct, g.muted);
            }
            if let Some((pct2, muted2)) = verified {
                let mut g = self.inner.lock().unwrap();
                g.volume_pct = pct2;
                g.muted = muted2;
                return (pct2, muted2);
            }
            let g = self.inner.lock().unwrap();
            (g.volume_pct, g.muted)
        }
    }

    fn invalidate_and_retry(&self) {
        unsafe {
            let mut g = self.inner.lock().unwrap();
            g.release_ep();
        }
        self.rebind_endpoint();
    }

    pub fn begin_drag(&self) {
        self.inner.lock().unwrap().dragging.store(true, Ordering::Relaxed);
    }

    pub fn end_drag(&self) {
        self.inner.lock().unwrap().dragging.store(false, Ordering::Relaxed);
    }

    pub fn is_dragging(&self) -> bool {
        self.inner.lock().unwrap().dragging.load(Ordering::Relaxed)
    }

    pub fn set_mic_mute(&self, _mute: bool) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Active playback (eRender) enumeration & IPolicyConfig default switching
// ---------------------------------------------------------------------------

pub fn list_output_devices_by_state(state_mask: u32) -> Vec<(String, String, bool)> {
    // Returns (id, friendly_name, is_default) for eRender endpoints matching `state_mask`.
    unsafe {
        let mut out = Vec::new();
        let en = create_mm_enumerator();
        if en.is_null() {
            return out;
        }
        let enum_eps: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(vt(en, 3));
        let mut cols: *mut c_void = null_mut();
        if enum_eps(en, EDATA_FLOW_E_RENDER, state_mask, &mut cols) != 0 || cols.is_null() {
            release(en);
            return out;
        }

        let default_id = {
            let mut dev = get_default_render_device(en, ER_E_MULTIMEDIA);
            if dev.is_null() {
                dev = get_default_render_device(en, ER_E_CONSOLE);
            }
            let id = if !dev.is_null() {
                let s = get_device_id(dev).unwrap_or_default();
                release(dev);
                s
            } else {
                String::new()
            };
            id
        };

        let get_cnt: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(vt(cols, IMMDEV_COLL_GET_COUNT));
        let get_item: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(vt(cols, IMMDEV_COLL_ITEM));
        let mut cnt = 0u32;
        if get_cnt(cols, &mut cnt) == 0 {
            for i in 0..cnt {
                let mut dev: *mut c_void = null_mut();
                if get_item(cols, i, &mut dev) != 0 || dev.is_null() { continue; }
                let id = get_device_id(dev).unwrap_or_default();
                let open_ps: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                    std::mem::transmute(vt(dev, IMMDEV_OPEN_PROP_STORE));
                let mut ps: *mut c_void = null_mut();
                let name = if open_ps(dev, 0 /* STGM_READ */, &mut ps) == 0 && !ps.is_null() {
                    let get_val: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32 =
                        std::mem::transmute(vt(ps, IPROP_STORE_GET_VALUE));
                    let key = PropertyKey { fmtid: PKEY_DEVICE_FRIENDLYNAME_FMTID, pid: PKEY_DEVICE_FRIENDLYNAME_PID };
                    let mut pv = PropVariant::default();
                    let computed = if get_val(ps, &key, &mut pv) == 0 {
                        let s = propvariant_to_string(&pv);
                        let _ = PropVariantClear(&mut pv);
                        if s.is_empty() { id.clone() } else { s }
                    } else {
                        id.clone()
                    };
                    release(ps);
                    computed
                } else {
                    id.clone()
                };
                release(dev);
                let is_def = !default_id.is_empty() && id.eq_ignore_ascii_case(&default_id);
                out.push((id, name, is_def));
            }
        }
        release(cols);
        release(en);
        out
    }
}

pub fn list_output_devices() -> Vec<(String, String, bool)> {
    list_output_devices_by_state(DEVICE_STATE_ACTIVE)
}

/// Switch the default playback endpoint across ALL THREE roles
/// (eConsole=0, eMultimedia=1, eCommunications=2) via IPolicyConfig slot 13,
/// then immediately rebind the cached audio endpoint.
pub fn set_default_output(id: &str) -> bool {
    if id.is_empty() { return false; }
    let ok = unsafe {
        ensure_com_init();
        let mut pc: *mut c_void = null_mut();
        if CoCreateInstance(&CLSID_POLICY_CONFIG, null_mut(), CLSCTX_ALL, &IID_IPOLICY_CONFIG, &mut pc) != 0 || pc.is_null() {
            return false;
        }
        let set_def: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32 =
            std::mem::transmute(vt(pc, IPOLICY_CONFIG_SET_DEFAULT_ENDPOINT));
        let wid = wide(id);
        let mut any_ok = false;
        for role in ALL_ROLES {
            if set_def(pc, wid.as_ptr(), role) == 0 {
                any_ok = true;
            }
        }
        release(pc);
        any_ok
    };
    if ok {
        audio_backend().rebind_endpoint();
    }
    ok
}

unsafe fn wide_to_string(buf: *const u16) -> String {
    if buf.is_null() { return String::new(); }
    let mut len = 0usize;
    while *buf.add(len) != 0 { len += 1; }
    String::from_utf16_lossy(std::slice::from_raw_parts(buf, len))
}

#[repr(C)]
struct PropertyKey { fmtid: Guid, pid: u32 }

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PropVariant {
    vt: u16,
    _pad1: u16,
    _pad2: u16,
    _pad3: u16,
    data: [u8; 16],
}

unsafe extern "system" {
    fn CoTaskMemFree(pv: *mut c_void);
    fn PropVariantClear(pvar: *mut PropVariant) -> i32;
}

unsafe fn propvariant_to_string(pv: &PropVariant) -> String {
    if pv.vt != VT_LPWSTR {
        return String::new();
    }
    let ptr = usize::from_ne_bytes([
        pv.data[0], pv.data[1], pv.data[2], pv.data[3],
        pv.data[4], pv.data[5], pv.data[6], pv.data[7],
    ]) as *const u16;
    wide_to_string(ptr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_endpoint_ids_across_roles() {
        // All 3 roles point to the same device -> 1 entry
        let same = [
            Some("{0.0.0.00000000}.{AAA}".to_string()),
            Some("{0.0.0.00000000}.{aaa}".to_string()),
            Some("{0.0.0.00000000}.{AAA}".to_string()),
        ];
        assert_eq!(dedup_endpoint_ids(&same).len(), 1);

        // Speakers on eConsole, Headphones on eMultimedia, BT HFP on eCommunications -> 3 entries
        let distinct = [
            Some("speakers".to_string()),
            Some("headphones".to_string()),
            Some("bt-hfp".to_string()),
        ];
        assert_eq!(
            dedup_endpoint_ids(&distinct),
            vec!["speakers".to_string(), "headphones".to_string(), "bt-hfp".to_string()]
        );

        // Empty / None entries ignored
        let mixed = [None, Some("".to_string()), Some("ep1".to_string()), Some("ep1".to_string())];
        assert_eq!(dedup_endpoint_ids(&mixed), vec!["ep1".to_string()]);
    }

    #[test]
    fn auto_switch_and_stuck_bt_endpoint_tests() {
        let mut prev = HashSet::new();
        prev.insert("spk".to_string());

        // No new device -> must NOT override user's manual choice (Speakers)
        let same = vec![
            ("spk".to_string(), "Speakers / Headphones (Realtek)".to_string(), true),
        ];
        assert_eq!(pick_newly_connected_output(&prev, &same), None);

        // Both Hands-Free and stereo Headphones appear together -> prefer stereo Headphones!
        let arrived = vec![
            ("spk".to_string(), "Speakers / Headphones (Realtek)".to_string(), true),
            ("hfp".to_string(), "Headset (JBL TUNE510BT Hands-Free)".to_string(), false),
            ("a2dp".to_string(), "Headphones (JBL TUNE510BT)".to_string(), false),
        ];
        assert_eq!(pick_newly_connected_output(&prev, &arrived), Some("a2dp".to_string()));

        // Stuck BT endpoint (NOTPRESENT in all_outputs, missing in active_outputs)
        let all = vec![
            ("spk".to_string(), "Speakers / Headphones (Realtek)".to_string(), true),
            ("a2dp".to_string(), "Headphones (JBL TUNE510BT)".to_string(), false),
        ];
        let bt = vec![
            ("JBL TUNE510BT".to_string(), 0xE461F42C1E55u64, false),
            ("Toad One".to_string(), 0xD7E0413759AAu64, true), // BLE mouse ignored
        ];
        assert_eq!(bt_connected_missing_active_endpoint(&same, &all, &bt), vec![0xE461F42C1E55u64]);
        assert!(bt_connected_missing_active_endpoint(&arrived, &all, &bt).is_empty());

        // Fallback output when no endpoint is marked default
        let no_def = vec![
            ("hfp".to_string(), "Headset (Hands-Free)".to_string(), false),
            ("spk".to_string(), "Speakers / Headphones (Realtek)".to_string(), false),
        ];
        assert_eq!(fallback_output_when_missing(&no_def), Some("spk".to_string()));
        assert_eq!(fallback_output_when_missing(&same), None);
    }

    #[test]
    fn bt_connected_but_not_default_detection() {
        let devs = vec![
            ("id1".to_string(), "Speakers (Realtek(R) Audio)".to_string(), true),
            ("id2".to_string(), "Headphones (WH-1000XM4)".to_string(), false),
        ];
        // BT connected but speakers are default -> true
        assert!(bt_connected_but_not_default_from_lists(&devs, &["WH-1000XM4".to_string()]));
        // No BT connected -> false
        assert!(!bt_connected_but_not_default_from_lists(&devs, &[]));
        // BT device is default -> false
        let devs_bt_def = vec![
            ("id1".to_string(), "Speakers (Realtek(R) Audio)".to_string(), false),
            ("id2".to_string(), "Headphones (WH-1000XM4)".to_string(), true),
        ];
        assert!(!bt_connected_but_not_default_from_lists(&devs_bt_def, &["WH-1000XM4".to_string()]));
    }

    #[test]
    fn external_volume_ui_and_com_callback_vtable_tests() {
        assert!(!should_emit_external_volume_ui(50, false, 50, false));
        assert!(should_emit_external_volume_ui(50, false, 54, false));
        assert!(should_emit_external_volume_ui(50, false, 50, true));

        // Verify QueryInterface / AddRef / Release contract on our COM callback.
        unsafe {
            let cb = create_aepv_callback();
            let mut out: *mut c_void = null_mut();
            assert_eq!(aepv_cb_qi(cb, &IID_IUNKNOWN, &mut out), 0);
            assert_eq!(out, cb);
            assert_eq!(aepv_cb_release(out), 1);

            out = null_mut();
            assert_eq!(aepv_cb_qi(cb, &IID_AEPV_CALLBACK, &mut out), 0);
            assert_eq!(out, cb);
            assert_eq!(aepv_cb_release(out), 1);

            out = null_mut();
            assert_eq!(aepv_cb_qi(cb, &IID_IMMDEV_ENUM, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            assert_eq!(aepv_cb_release(cb), 0);
        }
    }
}
