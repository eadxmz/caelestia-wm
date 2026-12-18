#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use crate::gpu::GpuBmp;
use crate::win32::*;

extern "C" {
    fn wic_decode_winrt_stream_pbgra(ras: *mut c_void, tw: i32, th: i32, out_px: *mut u8) -> i32;
}

const IID_IASYNCINFO: Guid = make_guid(0x00000036, 0x0000, 0x0000, [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46]);
const IID_SMTC_MGR_STATICS: Guid = make_guid(0x2050C4EE, 0x11A0, 0x57DE, [0xAE, 0xD7, 0xC9, 0x7C, 0x70, 0x33, 0x82, 0x45]);

#[derive(Clone, Default)]
pub struct MediaSnapshot {
    pub active: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source_app: String,
    pub cover_ver: u64,
    pub cover_px: Vec<u8>,
}

static MEDIA_STATE: OnceLock<Mutex<MediaSnapshot>> = OnceLock::new();
static CMD_QUEUE: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();

pub fn media_lock() -> &'static Mutex<MediaSnapshot> {
    MEDIA_STATE.get_or_init(|| Mutex::new(MediaSnapshot::default()))
}

fn cmd_lock() -> &'static Mutex<Vec<u8>> {
    CMD_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn enqueue_media_cmd(cmd: u8) {
    // 1 = TogglePlayPause, 2 = Next, 3 = Prev
    if let Ok(mut q) = cmd_lock().lock() {
        q.push(cmd);
    }
}

pub fn get_media_snapshot() -> MediaSnapshot {
    media_lock().lock().map(|g| g.clone()).unwrap_or_default()
}

pub struct MediaArtCache {
    pub ver: u64,
    pub bmp: Option<GpuBmp>,
}

impl MediaArtCache {
    pub fn new() -> Self {
        Self { ver: 0, bmp: None }
    }
    pub fn sync_from(&mut self, snap: &MediaSnapshot) -> Option<&GpuBmp> {
        if snap.cover_ver == 0 || snap.cover_px.is_empty() {
            if self.ver != 0 {
                self.ver = 0;
                self.bmp = None;
            }
            return None;
        }
        if self.ver != snap.cover_ver {
            self.bmp = GpuBmp::from_pbgra(&snap.cover_px, 80, 80);
            self.ver = snap.cover_ver;
        }
        self.bmp.as_ref()
    }
}

#[inline]
unsafe fn vt(obj: *mut c_void, idx: usize) -> usize {
    let vtbl = *(obj as *const *const usize);
    *vtbl.add(idx)
}

#[inline]
unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(obj, 2));
        f(obj);
    }
}

struct CombFn {
    ro_init: extern "system" fn(u32) -> Hresult,
    ro_act: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    win_cre: extern "system" fn(*const u16, u32, *mut *mut c_void) -> Hresult,
    win_del: extern "system" fn(*mut c_void) -> Hresult,
    win_raw: extern "system" fn(*mut c_void, *mut u32) -> *const u16,
}

unsafe fn load_combase() -> Option<CombFn> {
    let m = LoadLibraryW(wide("combase.dll").as_ptr());
    if m.is_null() { return None; }
    Some(CombFn {
        ro_init: std::mem::transmute(GetProcAddress(m, b"RoInitialize\0".as_ptr())),
        ro_act: std::mem::transmute(GetProcAddress(m, b"RoGetActivationFactory\0".as_ptr())),
        win_cre: std::mem::transmute(GetProcAddress(m, b"WindowsCreateString\0".as_ptr())),
        win_del: std::mem::transmute(GetProcAddress(m, b"WindowsDeleteString\0".as_ptr())),
        win_raw: std::mem::transmute(GetProcAddress(m, b"WindowsGetStringRawBuffer\0".as_ptr())),
    })
}

unsafe fn await_async_obj(op: *mut c_void) -> *mut c_void {
    if op.is_null() { return null_mut(); }
    let qi: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(op, 0));
    let mut ainfo: *mut c_void = null_mut();
    if qi(op, &IID_IASYNCINFO, &mut ainfo) != 0 || ainfo.is_null() {
        return null_mut();
    }
    let get_st: extern "system" fn(*mut c_void, *mut u32) -> Hresult = std::mem::transmute(vt(ainfo, 7));
    let mut done = false;
    for _ in 0..80 {
        let mut st = 0u32;
        if get_st(ainfo, &mut st) != 0 || st == 2 || st == 3 {
            break;
        }
        if st == 1 {
            done = true;
            break;
        }
        thread::sleep(Duration::from_millis(4));
    }
    release(ainfo);
    if !done { return null_mut(); }
    let get_res: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(op, 8));
    let mut out: *mut c_void = null_mut();
    if get_res(op, &mut out) == 0 { out } else { null_mut() }
}

unsafe fn await_async_bool(op: *mut c_void) -> bool {
    if op.is_null() { return false; }
    let qi: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(op, 0));
    let mut ainfo: *mut c_void = null_mut();
    if qi(op, &IID_IASYNCINFO, &mut ainfo) != 0 || ainfo.is_null() {
        return false;
    }
    let get_st: extern "system" fn(*mut c_void, *mut u32) -> Hresult = std::mem::transmute(vt(ainfo, 7));
    let mut done = false;
    for _ in 0..60 {
        let mut st = 0u32;
        if get_st(ainfo, &mut st) != 0 || st == 2 || st == 3 { break; }
        if st == 1 { done = true; break; }
        thread::sleep(Duration::from_millis(4));
    }
    release(ainfo);
    if !done { return false; }
    let get_res: extern "system" fn(*mut c_void, *mut u8) -> Hresult = std::mem::transmute(vt(op, 8));
    let mut b = 0u8;
    let _ = get_res(op, &mut b);
    b != 0
}

unsafe fn hstr_to_string(cb: &CombFn, hs: *mut c_void) -> String {
    if hs.is_null() { return String::new(); }
    let mut len = 0u32;
    let ptr = (cb.win_raw)(hs, &mut len);
    let s = if !ptr.is_null() && len > 0 {
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len as usize))
    } else {
        String::new()
    };
    (cb.win_del)(hs);
    s
}

unsafe fn pick_best_session(mgr: *mut c_void) -> (*mut c_void, bool) {
    // Return (session_owned, is_playing)
    let get_cur: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(mgr, 6));
    let mut cur: *mut c_void = null_mut();
    if get_cur(mgr, &mut cur) == 0 && !cur.is_null() {
        let get_pb: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(cur, 9));
        let mut pb: *mut c_void = null_mut();
        let mut playing = false;
        if get_pb(cur, &mut pb) == 0 && !pb.is_null() {
            let get_st: extern "system" fn(*mut c_void, *mut i32) -> Hresult = std::mem::transmute(vt(pb, 7));
            let mut st = 0i32;
            if get_st(pb, &mut st) == 0 { playing = st == 4; }
            release(pb);
        }
        return (cur, playing);
    }

    // Fallback: inspect GetSessions() IVectorView
    let get_all: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(mgr, 7));
    let mut vec: *mut c_void = null_mut();
    if get_all(mgr, &mut vec) != 0 || vec.is_null() {
        return (null_mut(), false);
    }
    let get_sz: extern "system" fn(*mut c_void, *mut u32) -> Hresult = std::mem::transmute(vt(vec, 7));
    let get_at: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(vec, 6));
    let mut cnt = 0u32;
    let _ = get_sz(vec, &mut cnt);
    let mut best: *mut c_void = null_mut();
    let mut best_playing = false;
    for i in 0..cnt.min(12) {
        let mut s: *mut c_void = null_mut();
        if get_at(vec, i, &mut s) == 0 && !s.is_null() {
            let get_pb: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(s, 9));
            let mut pb: *mut c_void = null_mut();
            let mut playing = false;
            let mut alive = false;
            if get_pb(s, &mut pb) == 0 && !pb.is_null() {
                let get_st: extern "system" fn(*mut c_void, *mut i32) -> Hresult = std::mem::transmute(vt(pb, 7));
                let mut st = 0i32;
                if get_st(pb, &mut st) == 0 {
                    playing = st == 4;
                    alive = st == 4 || st == 5 || st == 1 || st == 2;
                }
                release(pb);
            }
            if playing {
                release(best);
                best = s;
                best_playing = true;
                break;
            } else if alive && best.is_null() {
                best = s;
            } else {
                release(s);
            }
        }
    }
    release(vec);
    (best, best_playing)
}

fn friendly_app_name(aumid: &str) -> String {
    let low = aumid.to_ascii_lowercase();
    if low.contains("spotify") { "Spotify".to_string() }
    else if low.contains("zen") || low.starts_with("f0dc299d") { "Zen Browser".to_string() }
    else if low.contains("chrome") { "Chrome".to_string() }
    else if low.contains("msedge") { "Edge".to_string() }
    else if low.contains("firefox") { "Firefox".to_string() }
    else if low.contains("vlc") { "VLC".to_string() }
    else if low.contains("metrolist") { "Metrolist".to_string() }
    else {
        let base = aumid.split('!').next().unwrap_or(aumid).trim_end_matches(".exe");
        if base.len() >= 12 && base.chars().all(|c| c.is_ascii_hexdigit()) {
            "Media Player".to_string()
        } else {
            base.to_string()
        }
    }
}

pub fn spawn_smtc_thread() {
    thread::spawn(|| unsafe {
        let _ = CoInitializeEx(null_mut(), 0); // MTA for thread
        let Some(cb) = load_combase() else { return; };
        let _ = (cb.ro_init)(1); // RO_INIT_MULTITHREADED

        let cname = wide("Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager");
        let mut hstr: *mut c_void = null_mut();
        (cb.win_cre)(cname.as_ptr(), (cname.len() - 1) as u32, &mut hstr);
        let mut statics: *mut c_void = null_mut();
        let hr = (cb.ro_act)(hstr, &IID_SMTC_MGR_STATICS, &mut statics);
        (cb.win_del)(hstr);
        if hr != 0 || statics.is_null() { return; }

        let req_async: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(statics, 6));
        let mut op: *mut c_void = null_mut();
        let _ = req_async(statics, &mut op);
        release(statics);
        let mgr = await_async_obj(op);
        release(op);
        if mgr.is_null() { return; }

        let mut last_key = String::new();
        let mut last_playing = false;
        let mut last_active = false;
        let mut cover_ver = 0u64;
        let mut cached_cover: Vec<u8> = Vec::new();
        let mut ticks_since_cover = 0u32;

        loop {
            let mut cmds = Vec::new();
            if let Ok(mut q) = cmd_lock().lock() {
                if !q.is_empty() {
                    cmds.append(&mut *q);
                }
            }

            let (sess, is_playing) = pick_best_session(mgr);
            if !sess.is_null() {
                for cmd in cmds {
                    let slot = match cmd {
                        1 => 20, // TryTogglePlayPauseAsync
                        2 => 16, // TrySkipNextAsync
                        3 => 17, // TrySkipPreviousAsync
                        _ => 20,
                    };
                    let fn_ptr: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(sess, slot));
                    let mut cop: *mut c_void = null_mut();
                    if fn_ptr(sess, &mut cop) == 0 && !cop.is_null() {
                        let _ = await_async_bool(cop);
                        release(cop);
                    }
                }

                // Read AUMID
                let get_id: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(sess, 6));
                let mut h_id: *mut c_void = null_mut();
                let _ = get_id(sess, &mut h_id);
                let aumid = hstr_to_string(&cb, h_id);
                let app_name = friendly_app_name(&aumid);

                // Read MediaProperties
                let try_mp: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(sess, 7));
                let mut mp_op: *mut c_void = null_mut();
                let _ = try_mp(sess, &mut mp_op);
                let mp = await_async_obj(mp_op);
                release(mp_op);

                let mut title = String::new();
                let mut artist = String::new();
                let mut album = String::new();
                let mut thumb_ref: *mut c_void = null_mut();

                if !mp.is_null() {
                    let gt: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(mp, 6));
                    let ga: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(mp, 9));
                    let gal: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(mp, 10));
                    let gth: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(mp, 15));
                    let (mut ht, mut ha, mut hal) = (null_mut(), null_mut(), null_mut());
                    if gt(mp, &mut ht) == 0 { title = hstr_to_string(&cb, ht); }
                    if ga(mp, &mut ha) == 0 { artist = hstr_to_string(&cb, ha); }
                    if gal(mp, &mut hal) == 0 { album = hstr_to_string(&cb, hal); }
                    let _ = gth(mp, &mut thumb_ref);
                    release(mp);
                }

                let active = !title.trim().is_empty() || is_playing;
                let key = format!("{}|{}|{}", app_name, title.trim(), artist.trim());
                let key_changed = key != last_key;
                if key_changed {
                    ticks_since_cover = 0;
                    cached_cover.clear();
                } else {
                    ticks_since_cover = ticks_since_cover.saturating_add(1);
                }

                // Fetch thumbnail when track changes OR retry briefly if thumbnail arrived a beat later (Chromium/Zen!)
                let need_thumb = !thumb_ref.is_null() && (key_changed || (cached_cover.is_empty() && ticks_since_cover < 5));
                if need_thumb {
                    let open_read: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(vt(thumb_ref, 6));
                    let mut st_op: *mut c_void = null_mut();
                    if open_read(thumb_ref, &mut st_op) == 0 && !st_op.is_null() {
                        let stm = await_async_obj(st_op);
                        release(st_op);
                        if !stm.is_null() {
                            let mut buf = vec![0u8; 80 * 80 * 4];
                            if wic_decode_winrt_stream_pbgra(stm, 80, 80, buf.as_mut_ptr()) != 0 {
                                cached_cover = buf;
                                cover_ver = cover_ver.wrapping_add(1).max(1);
                            }
                            release(stm);
                        }
                    }
                }
                release(thumb_ref);

                if key_changed || is_playing != last_playing || active != last_active || need_thumb {
                    last_key = key;
                    last_playing = is_playing;
                    last_active = active;
                    if let Ok(mut ms) = media_lock().lock() {
                        ms.active = active;
                        ms.playing = is_playing;
                        ms.title = title;
                        ms.artist = artist;
                        ms.album = album;
                        ms.source_app = app_name;
                        ms.cover_ver = if cached_cover.is_empty() { 0 } else { cover_ver };
                        ms.cover_px = cached_cover.clone();
                    }
                    let mw = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                    if !mw.is_null() {
                        let _ = PostMessageW(mw, WM_APP_SMTC_UPDATED, 0, 0);
                    }
                }
                release(sess);
            } else {
                for cmd in cmds {
                    // Fallback media VK if SMTC has no session yet
                    extern "system" { fn keybd_event(vk: u8, sc: u8, fl: u32, ex: usize); }
                    let vk: u8 = match cmd { 2 => 0xB0, 3 => 0xB1, _ => 0xB3 };
                    keybd_event(vk, 0, 0, 0);
                    keybd_event(vk, 0, 2, 0);
                }
                if last_active || last_playing {
                    last_key.clear();
                    last_playing = false;
                    last_active = false;
                    cached_cover.clear();
                    if let Ok(mut ms) = media_lock().lock() {
                        *ms = MediaSnapshot::default();
                    }
                    let mw = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                    if !mw.is_null() {
                        let _ = PostMessageW(mw, WM_APP_SMTC_UPDATED, 0, 0);
                    }
                }
            }

            thread::sleep(Duration::from_millis(if is_playing { 650 } else { 1100 }));
        }
    });
}
