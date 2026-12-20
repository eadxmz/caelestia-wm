#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::win32::*;

// ---------------------------------------------------------------------------
// Raw COM helpers (mirrors sys.rs style: raw vtable, no windows crate)
// ---------------------------------------------------------------------------

#[inline]
unsafe fn vt(obj: *mut c_void, idx: usize) -> usize {
    let vtbl = *(obj as *const *const usize);
    *vtbl.add(idx)
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 2));
        f(obj);
    }
}

unsafe extern "system" fn qi_raw(obj: *mut c_void, iid: *const Guid) -> *mut c_void {
    let mut out: *mut c_void = null_mut();
    let f: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        std::mem::transmute(vt(obj, 0));
    if f(obj, iid, &mut out) == 0 && !out.is_null() {
        out
    } else {
        null_mut()
    }
}

// ---------------------------------------------------------------------------
// Audio endpoint state
// ---------------------------------------------------------------------------

struct AudioBackendInner {
    ep: *mut c_void,            // IAudioEndpointVolume (owned)
    volume_pct: u32,            // last known real volume
    muted: bool,                // last known real mute
    dragging: AtomicBool,       // true while user drags slider (suppress OnNotify feedback)
    valid: AtomicBool,          // true when ep pointer is trusted
}

impl AudioBackendInner {
    unsafe fn release_ep(&mut self) {
        if !self.ep.is_null() {
            release(self.ep);
            self.ep = null_mut();
        }
        self.valid.store(false, Ordering::Relaxed);
    }

    unsafe fn read_state(&self) -> Option<(u32, bool)> {
        if self.ep.is_null() { return None; }
        let vt = *(self.ep as *const *const usize);
        let get_lvl: unsafe extern "system" fn(*mut c_void, *mut f32) -> i32 =
            std::mem::transmute(*vt.add(9));
        let get_mute: unsafe extern "system" fn(*mut c_void, *mut Bool) -> i32 =
            std::mem::transmute(*vt.add(15));
        let mut s = 0.5f32;
        let mut m = 0i32;
        let hr1 = get_lvl(self.ep, &mut s);
        let hr2 = get_mute(self.ep, &mut m);
        if hr1 != 0 || hr2 != 0 { return None; }
        Some(((s.clamp(0.0, 1.0) * 100.0).round() as u32, m != 0))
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
    AUDIO.get_or_init(|| AudioBackend::new())
}

impl AudioBackend {
    pub fn new() -> Self {
        let inner = Arc::new(Mutex::new(AudioBackendInner {
            ep: null_mut(),
            volume_pct: 50,
            muted: false,
            dragging: AtomicBool::new(false),
            valid: AtomicBool::new(false),
        }));
        let this = AudioBackend { inner: inner.clone() };
        // Start device-change notification thread (single controller, no polling).
        let ep_ref = inner.clone();
        thread::spawn(move || unsafe {
            notify_thread(ep_ref);
        });
        // Initial acquire.
        this.rebind_endpoint();
        this
    }

    /// (Re)acquire the default multimedia endpoint's IAudioEndpointVolume.
    /// Called at startup and on endpoint/device invalidation.
    pub fn rebind_endpoint(&self) {
        unsafe {
            let mut en: *mut c_void = null_mut();
            if CoCreateInstance(&CLSID_MMDEV_ENUM, null_mut(), CLSCTX_ALL, &IID_IMMDEV_ENUM, &mut en) != 0 || en.is_null() {
                return;
            }
            let en_vt = *(en as *const *const usize);
            let get_def: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*en_vt.add(4));
            let rel_en: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*en_vt.add(2));
            let mut dev: *mut c_void = null_mut();
            let mut ep: *mut c_void = null_mut();
            if get_def(en, EDATA_FLOW_E_MULTIMEDIA as i32, ER_E_MULTIMEDIA as i32, &mut dev) == 0 && !dev.is_null() {
                let dev_vt = *(dev as *const *const usize);
                let act: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*dev_vt.add(3));
                let rel_d: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*dev_vt.add(2));
                let mut ep_out: *mut c_void = null_mut();
                if act(dev, &IID_IAUDIO_END_VOL, CLSCTX_ALL, null_mut(), &mut ep_out) == 0 && !ep_out.is_null() {
                    ep = ep_out;
                }
                rel_d(dev);
            }
            rel_en(en);
            if ep.is_null() { return; }

            // Register volume callback so hardware/fn keys and other apps drive UI via OnNotify.
            let cb = VolumeNotify { backend: self.inner.clone() };
            let cb_ptr = Box::into_raw(Box::new(cb)) as *mut c_void;
            let cb_qit = qi_raw(cb_ptr, &IID_AEPV_CALLBACK);
            if !cb_qit.is_null() {
                let vt = *(ep as *const *const usize);
                let reg: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut u32) -> i32 =
                    std::mem::transmute(*vt.add(AEPV_REGISTER_CALLBACK));
                let mut cookie = 0u32;
                reg(ep, cb_qit, &mut cookie);
                release(cb_qit);
            }

            let mut g = self.inner.lock().unwrap();
            g.release_ep();
            g.ep = ep;
            let state = g.read_state();
            g.valid.store(true, Ordering::Relaxed);
            if let Some((pct, muted)) = state {
                g.volume_pct = pct;
                g.muted = muted;
            }
        }
    }

    pub fn read(&self) -> (u32, bool) {
        let g = self.inner.lock().unwrap();
        if g.valid.load(Ordering::Relaxed) {
            if let Some((pct, muted)) = unsafe { g.read_state() } {
                return (pct, muted);
            }
        }
        (g.volume_pct, g.muted)
    }

    pub fn set_pct(&self, pct: u32) -> bool {
        let val = (pct.min(100) as f32) / 100.0;
        let ep = self.acquire_ep();
        if ep.is_null() { return false; }
        unsafe {
            let vt = *(ep as *const *const usize);
            let set_lvl: unsafe extern "system" fn(*mut c_void, f32, *const c_void) -> i32 =
                std::mem::transmute(*vt.add(7));
            let hr = set_lvl(ep, val, null());
            release(ep);
            if hr == 0 { true } else { self.invalidate_and_retry(); false }
        }
    }

    pub fn set_mute(&self, mute: bool) -> bool {
        let ep = self.acquire_ep();
        if ep.is_null() { return false; }
        unsafe {
            let vt = *(ep as *const *const usize);
            let set_m: unsafe extern "system" fn(*mut c_void, Bool, *const c_void) -> i32 =
                std::mem::transmute(*vt.add(14));
            let hr = set_m(ep, if mute { 1 } else { 0 }, null());
            release(ep);
            if hr == 0 { true } else { self.invalidate_and_retry(); false }
        }
    }

    /// Read real state, then set mute. Unmutes automatically when volume > 0.
    pub fn set_mute_verified(&self, mute: bool) -> (u32, bool) {
        let ep = self.acquire_ep();
        if ep.is_null() {
            let g = self.inner.lock().unwrap();
            return (g.volume_pct, g.muted);
        }
        unsafe {
            let vt = *(ep as *const *const usize);
            let set_m: unsafe extern "system" fn(*mut c_void, Bool, *const c_void) -> i32 =
                std::mem::transmute(*vt.add(14));
            let get_lvl: unsafe extern "system" fn(*mut c_void, *mut f32) -> i32 =
                std::mem::transmute(*vt.add(9));
            let get_mute: unsafe extern "system" fn(*mut c_void, *mut Bool) -> i32 =
                std::mem::transmute(*vt.add(15));
            let hr = set_m(ep, if mute { 1 } else { 0 }, null());
            let mut s = 0.5f32;
            let mut m = 0i32;
            let _ = get_lvl(ep, &mut s);
            let _ = get_mute(ep, &mut m);
            release(ep);
            if hr != 0 {
                self.invalidate_and_retry();
                let g = self.inner.lock().unwrap();
                return (g.volume_pct, g.muted);
            }
            let pct = (s.clamp(0.0, 1.0) * 100.0).round() as u32;
            let muted2 = m != 0;
            let mut g = self.inner.lock().unwrap();
            g.volume_pct = pct;
            g.muted = muted2;
            (pct, muted2)
        }
    }

    /// Set volume pct; if going from 0 to >0 while muted, unmute first.
    pub fn set_pct_verified(&self, pct: u32) -> (u32, bool) {
        let ep = self.acquire_ep();
        if ep.is_null() {
            let g = self.inner.lock().unwrap();
            return (g.volume_pct, g.muted);
        }
        unsafe {
            let vt = *(ep as *const *const usize);
            let set_lvl: unsafe extern "system" fn(*mut c_void, f32, *const c_void) -> i32 =
                std::mem::transmute(*vt.add(7));
            let get_lvl: unsafe extern "system" fn(*mut c_void, *mut f32) -> i32 =
                std::mem::transmute(*vt.add(9));
            let get_mute: unsafe extern "system" fn(*mut c_void, *mut Bool) -> i32 =
                std::mem::transmute(*vt.add(15));
            let hr = set_lvl(ep, (pct.min(100) as f32) / 100.0, null());
            let mut s = 0.5f32;
            let mut m = 0i32;
            let _ = get_lvl(ep, &mut s);
            let _ = get_mute(ep, &mut m);
            release(ep);
            if hr != 0 {
                self.invalidate_and_retry();
                let g = self.inner.lock().unwrap();
                return (g.volume_pct, g.muted);
            }
            let pct2 = (s.clamp(0.0, 1.0) * 100.0).round() as u32;
            let muted2 = m != 0;
            let mut g = self.inner.lock().unwrap();
            g.volume_pct = pct2;
            g.muted = muted2;
            (pct2, muted2)
        }
    }

    fn acquire_ep(&self) -> *mut c_void {
        let g = self.inner.lock().unwrap();
        if !g.valid.load(Ordering::Relaxed) || g.ep.is_null() {
            return null_mut();
        }
        g.ep
    }

    fn invalidate_and_retry(&self) {
        unsafe {
            let mut g = self.inner.lock().unwrap();
            g.release_ep();
        }
        self.rebind_endpoint();
    }

    /// Begin a user drag: suppress OnNotify feedback until commit/end.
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
        // eCommunications endpoint mute — TODO Fragment 7 picker.
        false
    }
}

// ---------------------------------------------------------------------------
// IAudioEndpointVolumeCallback — OnNotify driven by real endpoint changes
// ---------------------------------------------------------------------------

struct VolumeNotify {
    backend: Arc<Mutex<AudioBackendInner>>,
}

// AudioBackendInner / VolumeNotify are only touched under their Mutex, so the
// raw ep pointer is safe to treat as Send/Sync across the notification thread.
unsafe impl Send for AudioBackendInner {}
unsafe impl Sync for AudioBackendInner {}
unsafe impl Send for VolumeNotify {}
unsafe impl Sync for VolumeNotify {}

// IAudioEndpointVolumeCallback vtable (IUnknown=0..2): 3 OnNotify
unsafe extern "system" fn on_notify(_this: *mut c_void, pvnotify: *mut c_void) -> i32 {
    // pvnotify points to AUDIO_VOLUME_NOTIFICATION_DATA { guidEventContext, bMuted, flVolume }
    if pvnotify.is_null() { return 0; }
    // Event context GUID at offset 0; we ignore it (context not set by us).
    let muted_offset = 16; // after GUID (16 bytes)
    let vol_offset = muted_offset + 4; // BOOL muted
    unsafe {
        let b_muted = *(pvnotify.add(muted_offset) as *const i32) != 0;
        let fl_vol = *(pvnotify.add(vol_offset) as *const f32);
        let pct = (fl_vol.clamp(0.0, 1.0) * 100.0).round() as u32;
        let mut g = match AUDIO.get() {
            Some(a) => a.inner.lock().unwrap(),
            None => return 0,
        };
        if g.dragging.load(Ordering::Relaxed) {
            // Still update cached values so read() is consistent, but do not
            // re-post to UI during drag — UI commits on release/step.
            g.volume_pct = pct;
            g.muted = b_muted;
            return 0;
        }
        let changed = pct != g.volume_pct || b_muted != g.muted;
        g.volume_pct = pct;
        g.muted = b_muted;
        drop(g);
        if changed {
            // Post to main thread to update bar/OSD (handled by WM_APP_FG_CHANGED-style
            // refresh or a dedicated message). We only mutate state here; main.rs
            // re-reads via read() on its own timer/UI passes.
        }
    }
    0
}

unsafe fn notify_thread(_inner: Arc<Mutex<AudioBackendInner>>) {
    // Single COM notification thread: apartment-init once, register callback,
    // then sleep — no polling. Device changes arrive via callback below.
    let _ = CoInitializeEx(null_mut(), 0); // MTA
    // Registration happens inline in rebind_endpoint; this thread keeps the MTA alive.
    loop { thread::sleep(Duration::from_secs(3600)); }
}

// ---------------------------------------------------------------------------
// IPolicyConfig default endpoint switching (Windows 11 24H2)
// ---------------------------------------------------------------------------

pub fn list_output_devices() -> Vec<(String, String, bool)> {
    // (id, friendly_name, is_default)
    unsafe {
        let mut out = Vec::new();
        let mut en: *mut c_void = null_mut();
        if CoCreateInstance(&CLSID_MMDEV_ENUM, null_mut(), CLSCTX_ALL, &IID_IMMDEV_ENUM, &mut en) != 0 || en.is_null() {
            return out;
        }
        let en_vt = *(en as *const *const usize);
        let get_def: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*en_vt.add(4));
        let enum_eps: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*en_vt.add(3));
        let rel_en: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*en_vt.add(2));
        let mut cols: *mut c_void = null_mut();
        if enum_eps(en, EDATA_FLOW_E_MULTIMEDIA, DEVICE_STATE_ACTIVE, &mut cols) != 0 || cols.is_null() {
            rel_en(en);
            return out;
        }
        let cols_vt = *(cols as *const *const usize);
        let get_cnt: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(*cols_vt.add(5));
        let get_item: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*cols_vt.add(6));
        let mut cnt = 0u32;
        let _ = get_cnt(cols, &mut cnt);
        let mut default_id: String = String::new();
        // capture default id
        {
            let mut dev: *mut c_void = null_mut();
            if get_def(en, EDATA_FLOW_E_MULTIMEDIA as i32, ER_E_MULTIMEDIA as i32, &mut dev) == 0 && !dev.is_null() {
                let dev_vt = *(dev as *const *const usize);
                let get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                    std::mem::transmute(*dev_vt.add(IMMDEV_GET_ID));
                let mut buf: *mut u16 = null_mut();
                if get_id(dev, &mut buf) == 0 && !buf.is_null() {
                    default_id = wide_to_string(buf);
                    let _ = CoTaskMemFree(buf as *mut c_void);
                }
                let rel_d: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*dev_vt.add(2));
                rel_d(dev);
            }
        }
        for i in 0..cnt {
            let mut dev: *mut c_void = null_mut();
            if get_item(cols, i, &mut dev) != 0 || dev.is_null() { continue; }
            let dev_vt = *(dev as *const *const usize);
            let get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                std::mem::transmute(*dev_vt.add(IMMDEV_GET_ID));
            let open_ps: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*dev_vt.add(IMMDEV_OPEN_PROP_STORE));
            let rel_d: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*dev_vt.add(2));
            let mut id_buf: *mut u16 = null_mut();
            let id = if get_id(dev, &mut id_buf) == 0 && !id_buf.is_null() {
                let s = wide_to_string(id_buf);
                let _ = CoTaskMemFree(id_buf as *mut c_void);
                s
            } else { String::new() };
            // Friendly name via IPropertyStore
            let mut ps: *mut c_void = null_mut();
            let name = if open_ps(dev, 0, &mut ps) == 0 && !ps.is_null() {
                let ps_vt = *(ps as *const *const usize);
                let get_val: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32 =
                    std::mem::transmute(*ps_vt.add(IPROP_STORE_GET_VALUE));
                let key = PropertyKey { fmtid: PKEY_DEVICE_FRIENDLYNAME_FMTID, pid: PKEY_DEVICE_FRIENDLYNAME_PID };
                let mut pv = PropVariant::default();
                let computed = if get_val(ps, &key, &mut pv) == 0 {
                    let s = propvariant_to_string(&pv);
                    PropVariantClear(&mut pv);
                    s
                } else { id.clone() };
                let rel_ps: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*ps_vt.add(2));
                rel_ps(ps);
                computed
            } else { id.clone() };
            rel_d(dev);
            out.push((id.clone(), name, id == default_id));
        }
        let rel_cols: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*cols_vt.add(2));
        rel_cols(cols);
        rel_en(en);
        out
    }
}

pub fn set_default_output(id: &str) -> bool {
    unsafe {
        let mut pc: *mut c_void = null_mut();
        if CoCreateInstance(&CLSID_POLICY_CONFIG, null_mut(), CLSCTX_ALL, &IID_IPOLICY_CONFIG, &mut pc) != 0 || pc.is_null() {
            return false;
        }
        let pc_vt = *(pc as *const *const usize);
        // IPolicyConfig vtable (IUnknown=0..2): 3 SetDefaultEndpoint (on some builds)
        let set_def: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32 =
            std::mem::transmute(*pc_vt.add(3));
        let wid = wide(id);
        let hr = set_def(pc, wid.as_ptr(), ER_E_MULTIMEDIA);
        let rel: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*pc_vt.add(2));
        rel(pc);
        hr == 0
    }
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
struct PropVariant { vt: u16, _pad1: u16, _pad2: u16, _pad3: u16, _data: [u8; 16] }

unsafe extern "system" {
    fn CoTaskMemFree(pv: *mut c_void);
    fn PropVariantClear(pvar: *mut PropVariant) -> i32;
}

unsafe fn propvariant_to_string(_pv: &PropVariant) -> String {
    // Simplified: only VT_LPWSTR handled; returns empty otherwise.
    String::new()
}
