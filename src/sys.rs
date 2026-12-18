#![allow(dead_code, non_snake_case)]

use std::collections::HashMap;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use crate::gpu::{gpu_bt_set_connected, gpu_get_radio_states, gpu_set_radio_state, GpuBmp, IconCache};
use crate::win32::*;

extern "C" {
    fn wic_decode_file_pbgra(path: *const u16, tw: i32, th: i32, out_px: *mut u8) -> i32;
}

static NET_OP_GEN: AtomicUsize = AtomicUsize::new(0);

// ============================================================
// CPU / RAM / Battery / Brightness / Eye Care / Audio
// ============================================================
#[repr(C)]
struct FileTime { low: u32, high: u32 }

#[repr(C)]
struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_ext_virtual: u64,
}

#[repr(C)]
struct SystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemTimes(idle: *mut FileTime, kern: *mut FileTime, user: *mut FileTime) -> Bool;
    fn GlobalMemoryStatusEx(ms: *mut MemoryStatusEx) -> Bool;
    fn GetSystemPowerStatus(sps: *mut SystemPowerStatus) -> Bool;
    fn CreateFileW(name: *const u16, acc: u32, share: u32, sec: *mut c_void, disp: u32, fl: u32, tmpl: Handle) -> Handle;
    fn DeviceIoControl(dev: Handle, code: u32, in_b: *const c_void, in_sz: u32, out_b: *mut c_void, out_sz: u32, ret: *mut u32, ov: *mut c_void) -> Bool;
}

#[link(name = "gdi32")]
extern "system" {
    fn GetDC(hwnd: Hwnd) -> Hdc;
    fn ReleaseDC(hwnd: Hwnd, dc: Hdc) -> i32;
    fn GetDeviceGammaRamp(dc: Hdc, ramp: *mut u16) -> Bool;
    fn SetDeviceGammaRamp(dc: Hdc, ramp: *const u16) -> Bool;
}

fn ft_u64(ft: &FileTime) -> u64 { ((ft.high as u64) << 32) | (ft.low as u64) }

pub fn sample_cpu(prev_i: &mut u64, prev_k: &mut u64, prev_u: &mut u64) -> u32 {
    let mut fi = FileTime { low: 0, high: 0 };
    let mut fk = FileTime { low: 0, high: 0 };
    let mut fu = FileTime { low: 0, high: 0 };
    if unsafe { GetSystemTimes(&mut fi, &mut fk, &mut fu) } != 0 {
        let i = ft_u64(&fi);
        let k = ft_u64(&fk);
        let u = ft_u64(&fu);
        let out = if *prev_k > 0 || *prev_u > 0 {
            let dk = k.saturating_sub(*prev_k);
            let du = u.saturating_sub(*prev_u);
            let di = i.saturating_sub(*prev_i);
            let tot = dk + du;
            if tot > 0 { (((tot.saturating_sub(di)) * 100) / tot).min(100) as u32 } else { 0 }
        } else {
            0
        };
        *prev_i = i; *prev_k = k; *prev_u = u;
        return out;
    }
    0
}

pub fn sample_ram() -> (u32, f32, f32) {
    let mut ms: MemoryStatusEx = unsafe { zeroed() };
    ms.dw_length = size_of::<MemoryStatusEx>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
        let tot = ms.ull_total_phys as f32 / (1024.0 * 1024.0 * 1024.0);
        let used = ms.ull_total_phys.saturating_sub(ms.ull_avail_phys) as f32 / (1024.0 * 1024.0 * 1024.0);
        return (ms.dw_memory_load, used, tot);
    }
    (0, 0.0, 8.0)
}

pub fn sample_battery() -> (bool, u32, bool, u32) {
    let mut sps: SystemPowerStatus = unsafe { zeroed() };
    if unsafe { GetSystemPowerStatus(&mut sps) } != 0 && sps.battery_flag != 128 && sps.battery_flag != 255 {
        return (true, (sps.battery_life_percent as u32).min(100), sps.ac_line_status == 1, sps.battery_life_time);
    }
    (false, 100, false, 0)
}

// Brightness via \\.\LCD IOCTL
pub fn read_brightness() -> Option<u32> {
    unsafe {
        let p = wide(r"\\.\LCD");
        let h = CreateFileW(p.as_ptr(), 0x8000_0000, 3, null_mut(), 3, 0, null_mut());
        if h.is_null() || (h as isize) == -1 { return None; }
        let mut out = [0u8; 256];
        let mut br = 0u32;
        let ok = DeviceIoControl(h, 0x0023_0498, null(), 0, out.as_mut_ptr() as *mut c_void, out.len() as u32, &mut br, null_mut());
        let _ = CloseHandle(h);
        if ok != 0 && br >= 2 { Some(out[1].min(100) as u32) } else { None }
    }
}

pub fn set_brightness(pct: u32) -> bool {
    let v = pct.min(100) as u8;
    unsafe {
        let p = wide(r"\\.\LCD");
        let h = CreateFileW(p.as_ptr(), 0x4000_0000 | 0x8000_0000, 3, null_mut(), 3, 0, null_mut());
        if h.is_null() || (h as isize) == -1 { return false; }
        let buf = [0u32, v as u32];
        let mut br = 0u32;
        let ok = DeviceIoControl(h, 0x0023_049C, buf.as_ptr() as *const c_void, 8, null_mut(), 0, &mut br, null_mut());
        let _ = CloseHandle(h);
        ok != 0
    }
}

// Audio via MMDevice COM (IMMDeviceEnumerator -> IAudioEndpointVolume)
const CLSID_MMDEV_ENUM: Guid = make_guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_IMMDEV_ENUM: Guid = make_guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const IID_IAUDIO_END_VOL: Guid = make_guid(0x5CDF2C82, 0x841E, 0x4546, [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A]);

use std::cell::Cell;

thread_local! {
    static CACHED_AUDIO_EP: Cell<usize> = const { Cell::new(0) };
}

unsafe fn acquire_audio_endpoint() -> *mut c_void {
    let mut en: *mut c_void = null_mut();
    if CoCreateInstance(&CLSID_MMDEV_ENUM, null_mut(), 23, &IID_IMMDEV_ENUM, &mut en) != 0 || en.is_null() {
        return null_mut();
    }
    let en_vt = *(en as *const *const usize);
    let get_def: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32 = std::mem::transmute(*en_vt.add(4));
    let rel_en: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*en_vt.add(2));
    let mut dev: *mut c_void = null_mut();
    let mut ep_out: *mut c_void = null_mut();
    if get_def(en, 0, 1, &mut dev) == 0 && !dev.is_null() {
        let dev_vt = *(dev as *const *const usize);
        let act: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> i32 = std::mem::transmute(*dev_vt.add(3));
        let rel_d: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*dev_vt.add(2));
        let mut ep: *mut c_void = null_mut();
        if act(dev, &IID_IAUDIO_END_VOL, 23, null_mut(), &mut ep) == 0 && !ep.is_null() {
            ep_out = ep;
        }
        rel_d(dev);
    }
    rel_en(en);
    ep_out
}

unsafe fn with_audio_endpoint<T, F: Fn(*mut c_void) -> Result<T, i32>>(f: F) -> Option<T> {
    let cached = CACHED_AUDIO_EP.with(|c| c.get()) as *mut c_void;
    if !cached.is_null() {
        if let Ok(v) = f(cached) {
            return Some(v);
        }
        let vt = *(cached as *const *const usize);
        let rel: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
        rel(cached);
        CACHED_AUDIO_EP.with(|c| c.set(0));
    }
    let fresh = acquire_audio_endpoint();
    if fresh.is_null() { return None; }
    CACHED_AUDIO_EP.with(|c| c.set(fresh as usize));
    f(fresh).ok()
}

pub fn read_audio() -> (u32, bool) {
    unsafe {
        with_audio_endpoint(|ep| {
            let vt = *(ep as *const *const usize);
            let get_lvl: unsafe extern "system" fn(*mut c_void, *mut f32) -> i32 = std::mem::transmute(*vt.add(9));
            let get_mute: unsafe extern "system" fn(*mut c_void, *mut Bool) -> i32 = std::mem::transmute(*vt.add(15));
            let (mut s, mut m) = (0.5f32, 0i32);
            let hr1 = get_lvl(ep, &mut s);
            let hr2 = get_mute(ep, &mut m);
            if hr1 != 0 || hr2 != 0 { return Err(if hr1 != 0 { hr1 } else { hr2 }); }
            Ok(((s.clamp(0.0, 1.0) * 100.0).round() as u32, m != 0))
        }).unwrap_or((50, false))
    }
}

pub fn set_audio_pct(pct: u32) {
    let val = (pct.min(100) as f32) / 100.0;
    unsafe {
        let _ = with_audio_endpoint(|ep| {
            let vt = *(ep as *const *const usize);
            let set_lvl: unsafe extern "system" fn(*mut c_void, f32, *const c_void) -> i32 = std::mem::transmute(*vt.add(7));
            let hr = set_lvl(ep, val, null());
            if hr == 0 { Ok(()) } else { Err(hr) }
        });
    }
}

pub fn set_audio_mute(mute: bool) {
    unsafe {
        let _ = with_audio_endpoint(|ep| {
            let vt = *(ep as *const *const usize);
            let set_m: unsafe extern "system" fn(*mut c_void, Bool, *const c_void) -> i32 = std::mem::transmute(*vt.add(14));
            let hr = set_m(ep, if mute { 1 } else { 0 }, null());
            if hr == 0 { Ok(()) } else { Err(hr) }
        });
    }
}

// Eye Care Gamma Ramp
pub fn set_eye_warm(enable: bool, saved: &mut Option<[u16; 768]>) -> bool {
    unsafe {
        let dc = GetDC(null_mut());
        if dc.is_null() { return false; }
        let ok = if enable {
            if saved.is_none() {
                let mut orig = [0u16; 768];
                if GetDeviceGammaRamp(dc, orig.as_mut_ptr()) != 0 { *saved = Some(orig); }
            }
            let base = saved.unwrap_or_else(|| {
                let mut a = [0u16; 768];
                for c in 0..3 { for i in 0..256 { a[c * 256 + i] = ((i * 257) as u32).min(65535) as u16; } }
                a
            });
            let mut warm = base;
            for i in 0..256 {
                warm[256 + i] = (warm[256 + i] as f32 * 0.84) as u16;
                warm[512 + i] = (warm[512 + i] as f32 * 0.60) as u16;
            }
            SetDeviceGammaRamp(dc, warm.as_ptr()) != 0
        } else {
            let orig = saved.unwrap_or_else(|| {
                let mut a = [0u16; 768];
                for c in 0..3 { for i in 0..256 { a[c * 256 + i] = ((i * 257) as u32).min(65535) as u16; } }
                a
            });
            SetDeviceGammaRamp(dc, orig.as_ptr()) != 0
        };
        let _ = ReleaseDC(null_mut(), dc);
        ok
    }
}

// Power Plan (zero-spawn in-process Win32 query)
pub fn is_high_perf_plan() -> bool {
    unsafe {
        let mut pg: *mut Guid = null_mut();
        if PowerGetActiveScheme(null_mut(), &mut pg) != 0 || pg.is_null() {
            return false;
        }
        let g = *pg;
        let _ = LocalFree(pg as *mut c_void);
        let eq = |a: Guid, b: Guid| a.d1 == b.d1 && a.d2 == b.d2 && a.d3 == b.d3 && a.d4 == b.d4;
        let high = make_guid(0x8c5e7fda, 0xe8bf, 0x4a96, [0x9a, 0x85, 0xa6, 0xe2, 0x3a, 0x8c, 0x63, 0x5c]);
        let ult = make_guid(0xe9a42b02, 0xd5df, 0x448d, [0xaa, 0x00, 0x03, 0xf1, 0x47, 0x49, 0xeb, 0x61]);
        eq(g, high) || eq(g, ult)
    }
}

pub fn toggle_power_plan() -> bool {
    if is_high_perf_plan() {
        spawn_hidden("powercfg.exe", &["/setactive", "381b4222-f694-41f0-9685-ff5bb260df2e"]);
        false
    } else {
        let ult = Command::new("powercfg.exe").args(["/setactive", "e9a42b02-d5df-448d-aa00-03f14749eb61"]).creation_flags(CREATE_NO_WINDOW).status().map(|s| s.success()).unwrap_or(false);
        if !ult {
            spawn_hidden("powercfg.exe", &["/setactive", "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"]);
        }
        true
    }
}

// ============================================================
// WLAN & Bluetooth
// ============================================================
#[repr(C)]
struct WlanInterfaceInfo { guid: Guid, desc: [u16; 256], state: u32 }
#[repr(C)]
struct WlanInterfaceInfoList { num_items: u32, index: u32, items: [WlanInterfaceInfo; 1] }
#[repr(C)]
struct Dot11Ssid { len: u32, ssid: [u8; 32] }
#[repr(C)]
struct WlanConnAssoc {
    dot11_ssid: Dot11Ssid, bss_type: u32, bssid: [u8; 6], phy_type: u32, phy_idx: u32,
    signal_quality: u32, rx_rate: u32, tx_rate: u32,
}
#[repr(C)]
struct WlanConnAttr {
    state: u32, conn_mode: u32, profile: [u16; 256], assoc: WlanConnAssoc, _pad: [u32; 4],
}
#[repr(C)]
struct WlanAvailNet {
    profile: [u16; 256], dot11_ssid: Dot11Ssid, bss_type: u32, num_bssids: u32,
    connectable: Bool, not_conn_reason: u32, phy_types_num: u32, phy_types: [u32; 8],
    more_phy: Bool, signal_quality: u32, sec_enabled: Bool, def_auth: u32, def_cipher: u32, flags: u32, _r: u32,
}
#[repr(C)]
struct WlanAvailNetList { num_items: u32, index: u32, items: [WlanAvailNet; 1] }

#[repr(C)]
struct BluetoothDeviceSearchParams {
    dw_size: u32, ret_auth: Bool, ret_rem: Bool, ret_unk: Bool, ret_conn: Bool, issue_inq: Bool, timeout_mult: u8, h_radio: Handle,
}
#[repr(C)]
struct BluetoothDeviceInfo {
    dw_size: u32, addr: u64, dev_class: u32, connected: Bool, remembered: Bool, authenticated: Bool,
    last_seen: [u16; 8], last_used: [u16; 8], name: [u16; 248],
}

#[link(name = "wlanapi")]
extern "system" {
    fn WlanOpenHandle(ver: u32, res: *mut c_void, neg: *mut u32, ch: *mut Handle) -> u32;
    fn WlanCloseHandle(ch: Handle, res: *mut c_void) -> u32;
    fn WlanEnumInterfaces(ch: Handle, res: *mut c_void, list: *mut *mut WlanInterfaceInfoList) -> u32;
    fn WlanQueryInterface(ch: Handle, guid: *const Guid, op: u32, res: *mut c_void, sz: *mut u32, data: *mut *mut c_void, vt: *mut u32) -> u32;
    fn WlanGetAvailableNetworkList(ch: Handle, guid: *const Guid, fl: u32, res: *mut c_void, list: *mut *mut WlanAvailNetList) -> u32;
    fn WlanScan(ch: Handle, guid: *const Guid, ssid: *const c_void, ie: *const c_void, res: *mut c_void) -> u32;
    fn WlanDisconnect(ch: Handle, guid: *const Guid, res: *mut c_void) -> u32;
    fn WlanFreeMemory(mem: *mut c_void);
}

#[link(name = "bthprops")]
extern "system" {
    fn BluetoothFindFirstDevice(sp: *const BluetoothDeviceSearchParams, di: *mut BluetoothDeviceInfo) -> Handle;
    fn BluetoothFindNextDevice(hf: Handle, di: *mut BluetoothDeviceInfo) -> Bool;
    fn BluetoothFindDeviceClose(hf: Handle) -> Bool;
}

#[derive(Clone)]
pub struct NetItem {
    pub ssid: String,
    pub profile: String,
    pub signal: u32,
    pub secured: bool,
    pub connected: bool,
    pub saved: bool,
}

#[derive(Clone)]
pub struct BtItem {
    pub name: String,
    pub addr: u64,
    pub connected: bool,
}

pub struct NetBtSnapshot {
    pub op_gen: usize,
    pub wifi_radio_on: bool,
    pub wifi_connected: bool,
    pub wifi_ssid: String,
    pub wifi_sig: u32,
    pub wifi_nets: Vec<NetItem>,
    pub bt_radio_on: bool,
    pub bt_devs: Vec<BtItem>,
    pub status: Option<String>,
}

pub fn query_radio_states() -> (Option<bool>, Option<bool>) {
    let mut w = -1i32;
    let mut b = -1i32;
    unsafe { let _ = gpu_get_radio_states(&mut w, &mut b); }
    (
        if w >= 0 { Some(w != 0) } else { None },
        if b >= 0 { Some(b != 0) } else { None },
    )
}

pub fn query_wifi() -> (bool, String, u32, Vec<NetItem>) {
    unsafe {
        let mut neg = 0u32;
        let mut ch: Handle = null_mut();
        if WlanOpenHandle(2, null_mut(), &mut neg, &mut ch) != 0 || ch.is_null() {
            return (false, String::new(), 0, Vec::new());
        }
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        let mut connected = false;
        let mut cur_ssid = String::new();
        let mut cur_sig = 0u32;
        let mut nets = Vec::new();
        if WlanEnumInterfaces(ch, null_mut(), &mut if_list) == 0 && !if_list.is_null() && (*if_list).num_items > 0 {
            let info = &(*if_list).items[0];
            let guid = info.guid;
            let mut dsz = 0u32;
            let mut p_conn: *mut c_void = null_mut();
            if WlanQueryInterface(ch, &guid, 7, null_mut(), &mut dsz, &mut p_conn, null_mut()) == 0 && !p_conn.is_null() {
                let ca = &*(p_conn as *const WlanConnAttr);
                if ca.state == 1 {
                    let sl = (ca.assoc.dot11_ssid.len as usize).min(32);
                    cur_ssid = String::from_utf8_lossy(&ca.assoc.dot11_ssid.ssid[..sl]).to_string();
                    cur_sig = ca.assoc.signal_quality.min(100);
                    connected = true;
                }
                WlanFreeMemory(p_conn);
            }
            let mut nl: *mut WlanAvailNetList = null_mut();
            if WlanGetAvailableNetworkList(ch, &guid, 2, null_mut(), &mut nl) == 0 && !nl.is_null() {
                let items = std::slice::from_raw_parts((*nl).items.as_ptr(), (*nl).num_items as usize);
                let mut seen = HashMap::<String, bool>::new();
                for it in items {
                    let sl = (it.dot11_ssid.len as usize).min(32);
                    if sl == 0 { continue; }
                    let s = String::from_utf8_lossy(&it.dot11_ssid.ssid[..sl]).to_string();
                    if seen.insert(s.clone(), true).is_some() { continue; }
                    let pend = it.profile.iter().position(|&c| c == 0).unwrap_or(it.profile.len());
                    let prof = String::from_utf16_lossy(&it.profile[..pend]).trim().to_string();
                    let saved = (it.flags & 2) != 0 || !prof.is_empty();
                    nets.push(NetItem {
                        ssid: s,
                        profile: prof,
                        signal: it.signal_quality.min(100),
                        secured: it.sec_enabled != 0,
                        connected: (it.flags & 1) != 0,
                        saved,
                    });
                }
                nets.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.saved.cmp(&a.saved)).then(b.signal.cmp(&a.signal)));
                WlanFreeMemory(nl as *mut c_void);
            }
        }
        if !if_list.is_null() { WlanFreeMemory(if_list as *mut c_void); }
        let _ = WlanCloseHandle(ch, null_mut());
        (connected, cur_ssid, cur_sig, nets)
    }
}

pub fn query_bt_devices() -> Vec<BtItem> {
    let mut out = Vec::new();
    unsafe {
        let sp = BluetoothDeviceSearchParams {
            dw_size: size_of::<BluetoothDeviceSearchParams>() as u32,
            ret_auth: 1, ret_rem: 1, ret_unk: 0, ret_conn: 1, issue_inq: 0, timeout_mult: 0, h_radio: null_mut(),
        };
        let mut di: BluetoothDeviceInfo = zeroed();
        di.dw_size = size_of::<BluetoothDeviceInfo>() as u32;
        let hf = BluetoothFindFirstDevice(&sp, &mut di);
        if hf.is_null() { return out; }
        loop {
            let end = di.name.iter().position(|&c| c == 0).unwrap_or(di.name.len());
            let name = String::from_utf16_lossy(&di.name[..end]);
            if !name.is_empty() {
                out.push(BtItem { name, addr: di.addr, connected: di.connected != 0 });
            }
            if BluetoothFindNextDevice(hf, &mut di) == 0 { break; }
        }
        let _ = BluetoothFindDeviceClose(hf);
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
    out
}

fn wlan_scan_sync() {
    unsafe {
        let mut neg = 0u32;
        let mut ch: Handle = null_mut();
        if WlanOpenHandle(2, null_mut(), &mut neg, &mut ch) == 0 && !ch.is_null() {
            let mut if_list: *mut WlanInterfaceInfoList = null_mut();
            if WlanEnumInterfaces(ch, null_mut(), &mut if_list) == 0 && !if_list.is_null() && (*if_list).num_items > 0 {
                let guid = (*if_list).items[0].guid;
                let _ = WlanScan(ch, &guid, null(), null(), null_mut());
            }
            if !if_list.is_null() { WlanFreeMemory(if_list as *mut c_void); }
            let _ = WlanCloseHandle(ch, null_mut());
        }
    }
}

fn wlan_disconnect_sync() -> bool {
    let mut ok = false;
    unsafe {
        let mut neg = 0u32;
        let mut ch: Handle = null_mut();
        if WlanOpenHandle(2, null_mut(), &mut neg, &mut ch) == 0 && !ch.is_null() {
            let mut if_list: *mut WlanInterfaceInfoList = null_mut();
            if WlanEnumInterfaces(ch, null_mut(), &mut if_list) == 0 && !if_list.is_null() && (*if_list).num_items > 0 {
                let guid = (*if_list).items[0].guid;
                ok = WlanDisconnect(ch, &guid, null_mut()) == 0;
            }
            if !if_list.is_null() { WlanFreeMemory(if_list as *mut c_void); }
            let _ = WlanCloseHandle(ch, null_mut());
        }
    }
    if !ok {
        ok = Command::new("netsh.exe")
            .args(["wlan", "disconnect"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    }
    ok
}

fn post_net_snapshot(gen: usize, status: Option<String>) {
    let (wr_opt, br_opt) = query_radio_states();
    let (wc, ssid, sig, nets) = query_wifi();
    let bts = query_bt_devices();
    let snap = Box::new(NetBtSnapshot {
        op_gen: gen,
        wifi_radio_on: wr_opt.unwrap_or(wc || !nets.is_empty()),
        wifi_connected: wc,
        wifi_ssid: ssid,
        wifi_sig: sig,
        wifi_nets: nets,
        bt_radio_on: br_opt.unwrap_or(bts.iter().any(|d| d.connected)),
        bt_devs: bts,
        status,
    });
    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if !mh.is_null() {
        let ptr = Box::into_raw(snap);
        unsafe {
            if PostMessageW(mh, WM_APP_NET_READY, 0, ptr as Lparam) == 0 {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

pub fn spawn_net_bt_refresh(scan_wifi: bool, status: Option<String>) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        if scan_wifi {
            wlan_scan_sync();
            thread::sleep(Duration::from_millis(650));
        }
        post_net_snapshot(gen, status);
    });
}

pub fn spawn_toggle_radio(kind: i32, enable: bool) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let ok = unsafe { gpu_set_radio_state(kind, if enable { 1 } else { 0 }) != 0 };
        thread::sleep(Duration::from_millis(if enable { 550 } else { 280 }));
        let msg = if ok { Some(String::new()) } else { Some("Radio toggle denied — check Settings".to_string()) };
        post_net_snapshot(gen, msg);
    });
}

pub fn spawn_wifi_disconnect() {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let ok = wlan_disconnect_sync();
        thread::sleep(Duration::from_millis(320));
        let msg = if ok { Some(String::new()) } else { Some("Could not disconnect Wi-Fi".to_string()) };
        post_net_snapshot(gen, msg);
    });
}

pub fn spawn_wifi_connect(ssid: String, profile: String, _saved: bool) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let pname = if !profile.is_empty() { profile.as_str() } else { ssid.as_str() };
        let ok = Command::new("netsh.exe")
            .args(["wlan", "connect", &format!("name={}", pname), &format!("ssid={}", ssid)])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        let mut connected_now = false;
        if ok {
            for _ in 0..8 {
                thread::sleep(Duration::from_millis(260));
                let (wc, cur, _, _) = query_wifi();
                if wc && cur == ssid {
                    connected_now = true;
                    break;
                }
            }
        }
        let msg = if connected_now || ok {
            Some(String::new())
        } else {
            Some(format!("Failed to join {} (check Settings)", ssid))
        };
        post_net_snapshot(gen, msg);
    });
}

pub fn spawn_bt_toggle_dev(addr: u64, name: String, connect: bool) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let rc = unsafe { gpu_bt_set_connected(addr, if connect { 1 } else { 0 }) };
        thread::sleep(Duration::from_millis(450));
        let bts = query_bt_devices();
        let is_conn = bts.iter().find(|d| d.addr == addr).map(|d| d.connected).unwrap_or(false);
        let msg = if rc != 0 {
            Some(format!("{} unavailable — open Settings", name))
        } else if connect && !is_conn {
            Some(format!("{} sleeping/out of range", name))
        } else {
            Some(String::new())
        };
        post_net_snapshot(gen, msg);
    });
}

// ============================================================
// System Tray (Shell_TrayWnd WM_COPYDATA Proxy)
// ============================================================
#[derive(Clone)]
pub struct TrayItem {
    pub hwnd: Hwnd,
    pub uid: u32,
    pub cb_msg: u32,
    pub version: u32,
    pub icon: Hicon,
    pub exe_path: String,
    pub title: String,
    pub hidden: bool,
}

fn utf16le_z(bytes: &[u8]) -> String {
    let mut v = Vec::with_capacity(bytes.len() / 2);
    for ch in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([ch[0], ch[1]]);
        if u == 0 { break; }
        v.push(u);
    }
    String::from_utf16_lossy(&v)
}

pub unsafe fn handle_tray_copydata(items: &mut Vec<TrayItem>, cache: &mut IconCache, l_param: Lparam) -> bool {
    if l_param == 0 { return false; }
    let cds = &*(l_param as *const CopyDataStruct);
    if cds.dw_data != 1 || cds.cb_data < 816 || cds.lp_data.is_null() { return false; }
    let b = std::slice::from_raw_parts(cds.lp_data as *const u8, cds.cb_data as usize);
    let sig = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    if sig != 0x3475_3423 { return false; }
    let nim = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let target_hwnd = u32::from_le_bytes([b[12], b[13], b[14], b[15]]) as usize as Hwnd;
    let uid = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
    let uflags = u32::from_le_bytes([b[20], b[21], b[22], b[23]]);
    let ucb = u32::from_le_bytes([b[24], b[25], b[26], b[27]]);
    let hicon = u32::from_le_bytes([b[28], b[29], b[30], b[31]]) as usize as Hicon;
    let tip = utf16le_z(&b[32..288]);
    let dw_state = u32::from_le_bytes([b[288], b[289], b[290], b[291]]);
    let dw_mask = u32::from_le_bytes([b[292], b[293], b[294], b[295]]);
    let uver = u32::from_le_bytes([b[808], b[809], b[810], b[811]]);

    let old_cnt = items.len();
    if nim == 2 {
        items.retain(|it| !(it.hwnd == target_hwnd && it.uid == uid));
    } else if nim == 0 || nim == 1 || nim == 4 {
        let exe = process_image_path(target_hwnd);
        let exe_l = exe.to_ascii_lowercase();
        let tip_l = tip.trim().to_ascii_lowercase();
        if (exe_l.ends_with("\\explorer.exe") || exe_l.ends_with("\\shellexperiencehost.exe"))
            && (ucb == 0
                || tip_l.is_empty()
                || tip_l.starts_with("battery status")
                || tip_l.starts_with("speakers")
                || tip_l.starts_with("headphones")
                || tip_l.starts_with("no speakers")
                || tip_l.starts_with("microphone")
                || tip_l.starts_with("network")
                || tip_l.contains("internet access")
                || tip_l.starts_with("not connected")
                || tip_l.starts_with("wi-fi")
                || tip_l.starts_with("recording toolbar"))
        {
            return false;
        }
        let stem = Path::new(&exe).file_stem().and_then(|s| s.to_str()).unwrap_or("App").to_string();
        let tray_key = format!("tray:{:?}:{}", target_hwnd, uid);
        if let Some(ex) = items.iter_mut().find(|it| it.hwnd == target_hwnd && it.uid == uid) {
            if nim == 4 {
                ex.version = uver;
            } else {
                if (uflags & 0x01) != 0 && ucb != 0 { ex.cb_msg = ucb; }
                if (uflags & 0x04) != 0 {
                    let t = tip.trim().to_string();
                    if !t.is_empty() { ex.title = t; }
                }
                if (uflags & 0x08) != 0 && (dw_mask & 0x01) != 0 {
                    ex.hidden = (dw_state & 0x01) != 0;
                }
                if (uflags & 0x02) != 0 && !hicon.is_null() {
                    if let Some(b) = GpuBmp::from_hicon(hicon) {
                        cache.path_cache.insert(tray_key, Some(b));
                    }
                }
            }
        } else if nim != 4 {
            let title = if tip.trim().is_empty() { stem } else { tip.trim().to_string() };
            let hidden = (uflags & 0x08) != 0 && (dw_mask & 0x01) != 0 && (dw_state & 0x01) != 0;
            if !hicon.is_null() {
                if let Some(b) = GpuBmp::from_hicon(hicon) {
                    cache.path_cache.insert(tray_key, Some(b));
                }
            }
            items.push(TrayItem {
                hwnd: target_hwnd, uid, cb_msg: ucb,
                version: if nim == 0 { 0 } else { uver },
                icon: null_mut(), exe_path: exe, title, hidden,
            });
        }
    }
    items.len() != old_cnt || true
}

pub fn activate_tray_item(it: &TrayItem, right_click: bool) {
    if it.hwnd.is_null() || it.cb_msg == 0 { return; }
    unsafe {
        let mut pt = Point::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(it.hwnd);
        if it.version >= 4 {
            let xy = (((pt.y as u32) & 0xFFFF) << 16) | ((pt.x as u32) & 0xFFFF);
            if right_click {
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, (((it.uid as isize) & 0xFFFF) << 16) | 0x0204);
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, (((it.uid as isize) & 0xFFFF) << 16) | 0x0205);
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, (((it.uid as isize) & 0xFFFF) << 16) | 0x007B);
            } else {
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, (((it.uid as isize) & 0xFFFF) << 16) | 0x0201);
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, (((it.uid as isize) & 0xFFFF) << 16) | 0x0202);
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, (((it.uid as isize) & 0xFFFF) << 16) | 0x0400);
            }
        } else if right_click {
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0204);
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0205);
        } else {
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0201);
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0202);
        }
    }
}

pub fn refresh_tray_items(items: &mut Vec<TrayItem>) {
    unsafe {
        items.retain(|it| IsWindow(it.hwnd) != 0);
        let tc = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if tc != 0 {
            let _ = PostMessageW(HWND_BROADCAST, tc, 0, 0);
        }
    }
}

// ============================================================
// App Indexer & Math Search
// ============================================================
#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub kind: u8, // 0=app, 1=math, 2=cmd, 3=kill, 4=web
}

fn apps_cache_path() -> PathBuf {
    let lad = env::var("LOCALAPPDATA").unwrap_or_else(|_| env::temp_dir().to_string_lossy().to_string());
    PathBuf::from(lad).join("caelestia-apps-cache.txt")
}

pub fn resolve_files_app() -> String {
    if let Ok(lad) = env::var("LOCALAPPDATA") {
        let rf = PathBuf::from(lad).join(r"rustyfiles\current\rustyfiles.exe");
        if rf.exists() {
            return rf.to_string_lossy().to_string();
        }
    }
    r"C:\Windows\explorer.exe".to_string()
}

pub fn open_files_app() {
    shell_open(&resolve_files_app());
}

pub fn open_browser_app() {
    let lad = env::var("LOCALAPPDATA").unwrap_or_default();
    let candidates = [
        PathBuf::from(r"C:\Program Files\Zen Browser\zen.exe"),
        PathBuf::from(&lad).join(r"Programs\Zen Browser\zen.exe"),
        PathBuf::from(r"C:\Program Files\Mozilla Firefox\firefox.exe"),
        PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
    ];
    for c in candidates {
        if c.exists() {
            shell_open(&c.to_string_lossy());
            return;
        }
    }
    shell_open("https://");
}

pub fn spawn_apps_cache_refresh() {
    thread::spawn(|| {
        let cache = apps_cache_path();
        if let Ok(meta) = fs::metadata(&cache) {
            let fresh = meta.modified()
                .ok()
                .and_then(|m| m.elapsed().ok())
                .map(|e| e.as_secs() < 86_400)
                .unwrap_or(false);
            if meta.len() > 200 && fresh {
                return;
            }
        }
        // Delay PowerShell StartApps COM scan after logon so desktop startup CPU stays low
        thread::sleep(std::time::Duration::from_secs(20));
        let tmp = cache.with_extension("tmp");
        let ps_cmd = format!(
            "Get-StartApps | Sort-Object Name | ForEach-Object {{ \"$($_.Name)`t$($_.AppID)\" }} | Set-Content -LiteralPath '{}' -Encoding UTF8",
            tmp.to_string_lossy().replace('\'', "''")
        );
        let ok = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok && tmp.exists() {
            let _ = fs::rename(&tmp, &cache);
            let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
            if !mh.is_null() {
                unsafe { let _ = PostMessageW(mh, WM_APP_APPS_READY, 0, 0); }
            }
        }
    });
}

pub fn index_apps() -> Vec<AppEntry> {
    let mut items = Vec::new();
    let mut seen = HashMap::<String, bool>::new();
    let mut add = |name: &str, target: &str| {
        let clean = name.trim();
        let key = clean.to_ascii_lowercase();
        if !key.is_empty() && !target.trim().is_empty() && !seen.contains_key(&key) {
            seen.insert(key, true);
            items.push(AppEntry { name: clean.to_string(), target: target.trim().to_string(), kind: 0 });
        }
    };

    add("Alacritty Terminal", r"C:\Program Files\Alacritty\alacritty.exe");
    add("Files (RustyFiles)", &resolve_files_app());
    add("Zen Browser", r"C:\Program Files\Zen Browser\zen.exe");
    let core_len = 3usize;

    let mut found = Vec::new();
    found.push(("Run Dialog".to_string(), r"explorer.exe shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}".to_string()));
    found.push(("About Windows (winver)".to_string(), r"C:\Windows\System32\winver.exe".to_string()));
    found.push(("Command Prompt (cmd)".to_string(), r"C:\Windows\System32\cmd.exe".to_string()));
    found.push(("Control Panel".to_string(), r"C:\Windows\System32\control.exe".to_string()));
    found.push(("Device Manager".to_string(), r"C:\Windows\System32\devmgmt.msc".to_string()));
    found.push(("Services".to_string(), r"C:\Windows\System32\services.msc".to_string()));
    found.push(("Registry Editor".to_string(), r"C:\Windows\regedit.exe".to_string()));
    found.push(("Task Manager".to_string(), r"C:\Windows\System32\Taskmgr.exe".to_string()));
    found.push(("Windows Settings".to_string(), "ms-settings:".to_string()));
    found.push(("Display Settings".to_string(), "ms-settings:display".to_string()));
    found.push(("Wi-Fi Settings".to_string(), "ms-settings:network-wifi".to_string()));
    found.push(("Bluetooth Settings".to_string(), "ms-settings:bluetooth".to_string()));
    found.push(("Power & Battery".to_string(), "ms-settings:powersleep".to_string()));

    let mut dirs = Vec::new();
    if let Ok(pd) = env::var("ProgramData") {
        dirs.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = env::var("APPDATA") {
        dirs.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    fn walk_lnk(dir: &Path, depth: u8, out: &mut Vec<(String, String)>) {
        if depth > 4 { return; }
        if let Ok(rd) = fs::read_dir(dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() { walk_lnk(&p, depth + 1, out); }
                else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                    if ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url") {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            let low = stem.to_ascii_lowercase();
                            if !low.contains("uninstall") && !low.contains("help") && !low.contains("readme") && !low.contains("website") {
                                out.push((stem.to_string(), p.to_string_lossy().to_string()));
                            }
                        }
                    }
                }
            }
        }
    }
    for d in dirs { walk_lnk(&d, 0, &mut found); }

    if let Ok(lad) = env::var("LOCALAPPDATA") {
        let progs = PathBuf::from(&lad).join("Programs");
        if let Ok(rd) = fs::read_dir(&progs) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    if let Ok(sub) = fs::read_dir(&p) {
                        for se in sub.flatten() {
                            let sp = se.path();
                            if sp.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false) {
                                if let Some(stem) = sp.file_stem().and_then(|s| s.to_str()) {
                                    let sl = stem.to_ascii_lowercase();
                                    if !sl.contains("unins") && !sl.contains("update") && !sl.contains("setup") && !sl.contains("crash") {
                                        found.push((stem.to_string(), sp.to_string_lossy().to_string()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if let Ok(up) = env::var("USERPROFILE") {
        let shims = PathBuf::from(up).join(r"scoop\shims");
        if let Ok(rd) = fs::read_dir(&shims) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("exe")).unwrap_or(false) {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        found.push((stem.to_string(), p.to_string_lossy().to_string()));
                    }
                }
            }
        }
    }
    for (n, t) in found { add(&n, &t); }

    if let Ok(raw) = fs::read_to_string(apps_cache_path()) {
        for line in raw.lines() {
            let clean_line = line.trim_start_matches('\u{FEFF}').trim();
            if let Some((nm, aid)) = clean_line.split_once('\t') {
                let nl = nm.to_ascii_lowercase();
                if !nl.contains("uninstall") && !nl.contains("readme") && !nl.ends_with(" help") {
                    add(nm.trim(), &format!("shell:AppsFolder\\{}", aid.trim()));
                }
            }
        }
    }
    if items.len() > core_len {
        items[core_len..].sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    }
    items
}

pub fn eval_math(expr: &str) -> Option<f64> {
    struct Ep<'a> { s: &'a [u8], i: usize }
    impl<'a> Ep<'a> {
        fn ws(&mut self) { while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() { self.i += 1; } }
        fn expr(&mut self) -> Option<f64> {
            let mut v = self.term()?;
            loop {
                self.ws();
                if self.i < self.s.len() && self.s[self.i] == b'+' { self.i += 1; v += self.term()?; }
                else if self.i < self.s.len() && self.s[self.i] == b'-' { self.i += 1; v -= self.term()?; }
                else { break; }
            }
            Some(v)
        }
        fn term(&mut self) -> Option<f64> {
            let mut v = self.pow()?;
            loop {
                self.ws();
                if self.i < self.s.len() && self.s[self.i] == b'*' { self.i += 1; v *= self.pow()?; }
                else if self.i < self.s.len() && self.s[self.i] == b'/' {
                    self.i += 1;
                    let d = self.pow()?;
                    if d == 0.0 { return None; }
                    v /= d;
                } else if self.i < self.s.len() && self.s[self.i] == b'%' { self.i += 1; v %= self.pow()?; }
                else { break; }
            }
            Some(v)
        }
        fn pow(&mut self) -> Option<f64> {
            let b = self.factor()?;
            self.ws();
            if self.i < self.s.len() && self.s[self.i] == b'^' { self.i += 1; Some(b.powf(self.pow()?)) } else { Some(b) }
        }
        fn factor(&mut self) -> Option<f64> {
            self.ws();
            if self.i >= self.s.len() { return None; }
            if self.s[self.i] == b'(' {
                self.i += 1;
                let v = self.expr()?;
                self.ws();
                if self.i < self.s.len() && self.s[self.i] == b')' { self.i += 1; }
                return Some(v);
            }
            let start = self.i;
            if matches!(self.s[self.i], b'-' | b'+') { self.i += 1; }
            let mut dot = false;
            let mut digits = 0;
            while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || (!dot && self.s[self.i] == b'.')) {
                if self.s[self.i] == b'.' { dot = true; } else { digits += 1; }
                self.i += 1;
            }
            if digits == 0 { return None; }
            std::str::from_utf8(&self.s[start..self.i]).ok()?.parse::<f64>().ok()
        }
    }
    let mut ep = Ep { s: expr.as_bytes(), i: 0 };
    let v = ep.expr()?;
    ep.ws();
    if ep.i == ep.s.len() && v.is_finite() { Some(v) } else { None }
}

pub fn filtered_search(apps: &[AppEntry], query: &str) -> Vec<AppEntry> {
    let q = query.trim();
    if let Some(expr) = q.strip_prefix('=') {
        let e = expr.trim();
        let res = if e.is_empty() { "Type math like =25*4+12".to_string() }
        else if let Some(v) = eval_math(e) {
            if (v - v.round()).abs() < 1e-9 { format!("= {}", v.round() as i64) } else { format!("= {:.4}", v) }
        } else { "Invalid expression".to_string() };
        return vec![AppEntry { name: res, target: e.to_string(), kind: 1 }];
    }
    if let Some(cmd) = q.strip_prefix('>') {
        let cstr = cmd.trim();
        return vec![AppEntry { name: format!("Run in Terminal: {}", if cstr.is_empty() { "..." } else { cstr }), target: cstr.to_string(), kind: 2 }];
    }
    if let Some(k) = q.strip_prefix('!') {
        let kstr = k.trim();
        return vec![AppEntry { name: format!("Kill Process: {}", if kstr.is_empty() { "<name>.exe" } else { kstr }), target: kstr.to_string(), kind: 3 }];
    }
    if let Some(w) = q.strip_prefix('?') {
        let wstr = w.trim();
        return vec![AppEntry { name: format!("Search Web: {}", if wstr.is_empty() { "..." } else { wstr }), target: wstr.to_string(), kind: 4 }];
    }

    let ql = q.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for app in apps {
        if ql.is_empty() {
            prefix.push(app.clone());
        } else {
            let nl = app.name.to_ascii_lowercase();
            if nl.starts_with(&ql) { prefix.push(app.clone()); }
            else if nl.contains(&ql) { contains.push(app.clone()); }
        }
    }
    prefix.extend(contains);
    prefix
}

pub fn execute_search_item(item: &AppEntry) {
    match item.kind {
        0 => {
            if item.target.starts_with("shell:") { spawn_hidden("explorer.exe", &[&item.target]); }
            else if let Some(arg) = item.target.strip_prefix("explorer.exe ") { spawn_hidden("explorer.exe", &[arg]); }
            else { shell_open(&item.target); }
        }
        2 if !item.target.is_empty() => {
            spawn_hidden(r"C:\Program Files\Alacritty\alacritty.exe", &["-e", "cmd.exe", "/K", &item.target]);
        }
        3 if !item.target.is_empty() => {
            let img = if item.target.to_ascii_lowercase().ends_with(".exe") { item.target.clone() } else { format!("{}.exe", item.target) };
            spawn_hidden("taskkill.exe", &["/IM", &img, "/F"]);
        }
        4 if !item.target.is_empty() => {
            shell_open(&format!("https://www.google.com/search?q={}", item.target.replace(' ', "+")));
        }
        _ => {}
    }
}

// ============================================================
// Wallpapers Scanner & Async WIC PBGRA Loader
// ============================================================
pub fn scan_wallpapers() -> Vec<PathBuf> {
    let up = env::var("USERPROFILE").unwrap_or_default();
    let mut out = Vec::new();
    for dir in [PathBuf::from(&up).join(r"Pictures\Wallpapers"), PathBuf::from(r"C:\Windows\Web\Wallpaper")] {
        if let Ok(rd) = fs::read_dir(dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                        let e = ext.to_ascii_lowercase();
                        if matches!(e.as_str(), "jpg" | "jpeg" | "png" | "bmp") { out.push(p); }
                    }
                } else if p.is_dir() && out.len() < 24 {
                    if let Ok(sub) = fs::read_dir(p) {
                        for se in sub.flatten() {
                            let sp = se.path();
                            if let Some(ext) = sp.extension().and_then(|e| e.to_str()) {
                                let e = ext.to_ascii_lowercase();
                                if matches!(e.as_str(), "jpg" | "jpeg" | "png" | "bmp") { out.push(sp); }
                            }
                        }
                    }
                }
            }
        }
        if out.len() >= 20 { break; }
    }
    out.sort();
    out.truncate(20);
    out
}

pub fn wall_cache_dir() -> PathBuf {
    let lad = env::var("LOCALAPPDATA").unwrap_or_else(|_| env::temp_dir().to_string_lossy().to_string());
    PathBuf::from(lad).join("caelestia-wallthumbs")
}

pub fn wall_cache_key(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("img");
    let sz = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    format!("{}_{}", stem.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "_"), sz)
}

pub fn decode_wall_thumb_bytes(path: &Path) -> Option<Vec<u8>> {
    let wp = wide(&path.to_string_lossy());
    let mut pix = vec![0u8; 224 * 136 * 4];
    let ok = unsafe { wic_decode_file_pbgra(wp.as_ptr(), 224, 136, pix.as_mut_ptr()) };
    if ok != 0 { Some(pix) } else { None }
}

fn extract_matugen_hex(raw: &str, token: &str, default: &str) -> String {
    let pat = format!("\"{}\"", token);
    let mut pos = 0;
    while let Some(idx) = raw[pos..].find(&pat) {
        let after = &raw[pos + idx + pat.len()..];
        let trimmed = after.trim_start();
        if let Some(after_col) = trimmed.strip_prefix(':') {
            let vtrim = after_col.trim_start();
            if let Some(s) = vtrim.strip_prefix('"') {
                if let Some(end) = s.find('"') {
                    let hex = &s[..end];
                    if hex.starts_with('#') && hex.len() >= 7 && hex[1..7].chars().all(|c| c.is_ascii_hexdigit()) {
                        let prefix = &raw[..pos + idx];
                        if prefix.rfind("\"dark\"").unwrap_or(0) > prefix.rfind("\"light\"").unwrap_or(0) || prefix.rfind("\"dark\"").is_some() && prefix.rfind("\"light\"").is_none() {
                            return hex[..7].to_string();
                        }
                    }
                }
            } else if vtrim.starts_with('{') {
                let mut depth = 0i32;
                let mut end_idx = vtrim.len().min(600);
                for (bi, ch) in vtrim.char_indices().take(600) {
                    if ch == '{' { depth += 1; }
                    else if ch == '}' { depth -= 1; if depth == 0 { end_idx = bi + 1; break; } }
                }
                let block = &vtrim[..end_idx];
                if let Some(di) = block.find("\"dark\"") {
                    let d_slice = &block[di..];
                    if let Some(hi) = d_slice.find('#') {
                        let cand = &d_slice[hi..];
                        if cand.len() >= 7 && cand[1..7].chars().all(|c| c.is_ascii_hexdigit()) {
                            return cand[..7].to_string();
                        }
                    }
                }
            }
        }
        pos += idx + pat.len();
    }
    default.to_string()
}

fn hex_rgb_tuple(hex: &str) -> (u8, u8, u8) {
    let clean = hex.trim_start_matches('#');
    if clean.len() >= 6 {
        let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(203);
        let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(166);
        let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(247);
        return (r, g, b);
    }
    (203, 166, 247)
}

fn replace_toml_kv_in_section(txt: &str, section: &str, key: &str, new_val: &str) -> String {
    let Some(si) = txt.find(section) else { return txt.to_string(); };
    let sec_start = si + section.len();
    let sec_end = txt[sec_start..].find("\n[").map(|i| sec_start + i).unwrap_or(txt.len());
    let sec = &txt[sec_start..sec_end];
    let mut out_sec = String::with_capacity(sec.len() + 16);
    for line in sec.split_inclusive('\n') {
        let tr = line.trim_start();
        if tr.starts_with(key) && tr[key.len()..].trim_start().starts_with('=') {
            if let Some(q1) = line.find('"') {
                if let Some(q2) = line[q1 + 1..].find('"') {
                    out_sec.push_str(&line[..q1 + 1]);
                    out_sec.push_str(new_val);
                    out_sec.push_str(&line[q1 + 1 + q2..]);
                    continue;
                }
            }
        }
        out_sec.push_str(line);
    }
    let mut res = String::with_capacity(txt.len() + 16);
    res.push_str(&txt[..sec_start]);
    res.push_str(&out_sec);
    res.push_str(&txt[sec_end..]);
    res
}

pub fn resolve_wallpaper_path(hint: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = hint {
        if p.exists() { return Some(p); }
    }
    let mut buf = [0u16; 300];
    let ok = unsafe { SystemParametersInfoW(0x0073 /* SPI_GETDESKWALLPAPER */, buf.len() as u32, buf.as_mut_ptr() as *mut c_void, 0) };
    if ok != 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
        if len > 0 {
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            if p.exists() { return Some(p); }
        }
    }
    let appdata = env::var("APPDATA").unwrap_or_default();
    let tc = PathBuf::from(appdata).join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
    if tc.exists() { Some(tc) } else { None }
}

pub fn decode_wall_screen_bytes(path: &Path, tw: i32, th: i32) -> Option<Vec<u8>> {
    let wp = wide(&path.to_string_lossy());
    let mut pix = vec![0u8; (tw * th * 4) as usize];
    let ok = unsafe { wic_decode_file_pbgra(wp.as_ptr(), tw, th, pix.as_mut_ptr()) };
    if ok != 0 { Some(pix) } else { None }
}

pub fn set_desktop_wallpaper_only(path: &Path) {
    let mut wp = wide(&path.to_string_lossy());
    unsafe {
        let _ = SystemParametersInfoW(0x0014 /* SPI_SETDESKWALLPAPER */, 0, wp.as_mut_ptr() as *mut c_void, 3);
    }
}

pub fn trigger_sync_theme() {
    sync_theme_for_path(None);
}

pub fn sync_theme_for_path(hint: Option<PathBuf>) {
    thread::spawn(move || {
        let Some(wp_path) = resolve_wallpaper_path(hint) else { return; };
        let up = env::var("USERPROFILE").unwrap_or_default();
        let cargo_matugen = PathBuf::from(&up).join(r".cargo\bin\matugen.exe");
        let matugen = if cargo_matugen.exists() { cargo_matugen } else { PathBuf::from("matugen.exe") };
        let wp_str = wp_path.to_string_lossy().to_string();

        let out = Command::new(&matugen)
            .args(["image", &wp_str, "-j", "hex", "--source-color-index", "0", "--quiet", "--dry-run"])
            .creation_flags(0x0800_0000)
            .output();
        let Ok(out) = out else { return; };
        if !out.status.success() { return; }
        let raw = String::from_utf8_lossy(&out.stdout);

        let primary = extract_matugen_hex(&raw, "primary", "#cba6f7");
        let on_primary = extract_matugen_hex(&raw, "on_primary", "#181825");
        let primary_cont = extract_matugen_hex(&raw, "primary_container", "#334479");
        let secondary = extract_matugen_hex(&raw, "secondary", "#b4befe");
        let tertiary = extract_matugen_hex(&raw, "tertiary", "#f5c2e7");
        let muted = extract_matugen_hex(&raw, "outline_variant", "#45475a");
        let fg = extract_matugen_hex(&raw, "on_surface", "#cdd6f4");

        let pal_json = format!(
            "{{\n  \"primary\": \"{}\",\n  \"onPrimary\": \"{}\",\n  \"secondary\": \"{}\",\n  \"tertiary\": \"{}\",\n  \"muted\": \"{}\",\n  \"fg\": \"{}\"\n}}\n",
            primary, on_primary, secondary, tertiary, muted, fg
        );
        let _ = fs::write(config_dir().join("caelestia-palette.json"), pal_json);

        // Immediately notify Caelestia UI + WM border to redraw with the new Material You palette
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            unsafe { let _ = PostMessageW(mh, WM_APP_SYNC_THEME, 0, 0); }
        }

        // Update Alacritty fast-CMD prompt colors (preserve CRLF)
        let cmd_init = config_dir().join("alacritty-init.cmd");
        if let Ok(txt) = fs::read_to_string(&cmd_init) {
            let (pr, pg, pb) = hex_rgb_tuple(&primary);
            let (sr, sg, sb) = hex_rgb_tuple(&secondary);
            let new_prompt = format!(
                "prompt $E[38;2;127;132;156m\u{256D}\u{2500} $E[38;2;{pr};{pg};{pb}m%USERNAME% $E[38;2;{sr};{sg};{sb}m$P $E[38;2;127;132;156m[$T$H$H$H$H$H$H]$_$E[38;2;127;132;156m\u{2570}\u{2500}$E[38;2;{pr};{pg};{pb}m\u{276F}$E[0m "
            );
            let mut lines_out = Vec::new();
            for line in txt.lines() {
                if line.trim_start().starts_with("prompt ") {
                    lines_out.push(new_prompt.clone());
                } else {
                    lines_out.push(line.to_string());
                }
            }
            let _ = fs::write(&cmd_init, lines_out.join("\r\n") + "\r\n");
        }

        // Update Alacritty TOML colors (live hot-reload)
        let appdata = env::var("APPDATA").unwrap_or_else(|_| format!(r"{}\AppData\Roaming", up));
        let ala_path = PathBuf::from(&appdata).join(r"alacritty\alacritty.toml");
        if let Ok(mut ala) = fs::read_to_string(&ala_path) {
            ala = replace_toml_kv_in_section(&ala, "[colors.primary]", "foreground", &fg);
            ala = replace_toml_kv_in_section(&ala, "[colors.cursor]", "cursor", &primary);
            ala = replace_toml_kv_in_section(&ala, "[colors.selection]", "background", &primary_cont);
            ala = replace_toml_kv_in_section(&ala, "[colors.normal]", "blue", &primary);
            ala = replace_toml_kv_in_section(&ala, "[colors.normal]", "magenta", &tertiary);
            ala = replace_toml_kv_in_section(&ala, "[colors.bright]", "blue", &primary);
            ala = replace_toml_kv_in_section(&ala, "[colors.bright]", "magenta", &tertiary);
            ala = replace_toml_kv_in_section(&ala, "[colors.bright]", "cyan", &secondary);
            let _ = fs::write(&ala_path, ala);
        }

        // Update Fastfetch hex accents without disturbing structure
        let ff_path = config_dir().join(r"fastfetch\config.jsonc");
        if let Ok(ff_raw) = fs::read_to_string(&ff_path) {
            let mut out_ff = String::with_capacity(ff_raw.len() + 32);
            for line in ff_raw.lines() {
                let mut nl = line.to_string();
                let replace_line_hex = |s: &str, key: &str, val: &str| -> String {
                    let kpat = format!("\"{}\"", key);
                    if s.contains(&kpat) {
                        if let Some(hi) = s.find('#') {
                            if s.len() >= hi + 7 && s[hi + 1..hi + 7].chars().all(|c| c.is_ascii_hexdigit()) {
                                let mut r = String::with_capacity(s.len());
                                r.push_str(&s[..hi]);
                                r.push_str(val);
                                r.push_str(&s[hi + 7..]);
                                return r;
                            }
                        }
                    }
                    s.to_string()
                };
                nl = replace_line_hex(&nl, "1", &muted);
                nl = replace_line_hex(&nl, "2", &primary);
                nl = replace_line_hex(&nl, "3", &tertiary);
                nl = replace_line_hex(&nl, "keys", &primary);
                nl = replace_line_hex(&nl, "title", &tertiary);
                nl = replace_line_hex(&nl, "separator", &muted);
                nl = replace_line_hex(&nl, "user", &primary);
                nl = replace_line_hex(&nl, "at", &secondary);
                nl = replace_line_hex(&nl, "host", &tertiary);
                out_ff.push_str(&nl);
                out_ff.push('\n');
            }
            let _ = fs::write(&ff_path, out_ff);
        }
    });
}

pub fn apply_wallpaper(path: &Path) {
    let mut wp = wide(&path.to_string_lossy());
    unsafe {
        let _ = SystemParametersInfoW(0x0014 /* SPI_SETDESKWALLPAPER */, 0, wp.as_mut_ptr() as *mut c_void, 3);
    }
    sync_theme_for_path(Some(path.to_path_buf()));
}
