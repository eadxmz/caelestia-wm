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

// Brightness via \\.\LCD IOCTL (3-byte DISPLAY_BRIGHTNESS) + DDC/CI dxva2.dll + WMI fallback
#[repr(C)]
struct DisplayBrightness {
    uc_display_policy: u8, // 1=AC, 2=DC, 3=Both
    uc_ac_brightness: u8,
    uc_dc_brightness: u8,
}

#[repr(C)]
struct PhysicalMonitor {
    h_phys: Handle,
    sz_desc: [u16; 128],
}

fn read_brightness_dxva2() -> Option<u32> {
    unsafe {
        let hm = LoadLibraryW(wide("dxva2.dll").as_ptr());
        if hm.is_null() { return None; }
        type FnCnt = unsafe extern "system" fn(Hmonitor, *mut u32) -> Bool;
        type FnGet = unsafe extern "system" fn(Hmonitor, u32, *mut PhysicalMonitor) -> Bool;
        type FnBri = unsafe extern "system" fn(Handle, *mut u32, *mut u32, *mut u32) -> Bool;
        type FnDst = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> Bool;
        let p_cnt = GetProcAddress(hm, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_get = GetProcAddress(hm, b"GetPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_bri = GetProcAddress(hm, b"GetMonitorBrightness\0".as_ptr());
        let p_dst = GetProcAddress(hm, b"DestroyPhysicalMonitors\0".as_ptr());
        if p_cnt.is_null() || p_get.is_null() || p_bri.is_null() || p_dst.is_null() { return None; }
        let f_cnt: FnCnt = std::mem::transmute(p_cnt);
        let f_get: FnGet = std::mem::transmute(p_get);
        let f_bri: FnBri = std::mem::transmute(p_bri);
        let f_dst: FnDst = std::mem::transmute(p_dst);

        let hmon = MonitorFromPoint(Point { x: 0, y: 0 }, 1);
        let mut cnt = 0u32;
        if f_cnt(hmon, &mut cnt) == 0 || cnt == 0 || cnt > 16 { return None; }
        let mut mons: Vec<PhysicalMonitor> = (0..cnt).map(|_| std::mem::zeroed()).collect();
        if f_get(hmon, cnt, mons.as_mut_ptr()) == 0 { return None; }
        let (mut min_b, mut cur_b, mut max_b) = (0u32, 0u32, 100u32);
        let ok = f_bri(mons[0].h_phys, &mut min_b, &mut cur_b, &mut max_b) != 0;
        let _ = f_dst(cnt, mons.as_ptr());
        if ok && max_b > min_b {
            Some((((cur_b.saturating_sub(min_b)) * 100) / (max_b - min_b)).min(100))
        } else {
            None
        }
    }
}

fn set_brightness_dxva2(pct: u32) -> bool {
    let pct = pct.min(100);
    unsafe {
        let hm = LoadLibraryW(wide("dxva2.dll").as_ptr());
        if hm.is_null() { return false; }
        type FnCnt = unsafe extern "system" fn(Hmonitor, *mut u32) -> Bool;
        type FnGet = unsafe extern "system" fn(Hmonitor, u32, *mut PhysicalMonitor) -> Bool;
        type FnBri = unsafe extern "system" fn(Handle, *mut u32, *mut u32, *mut u32) -> Bool;
        type FnSet = unsafe extern "system" fn(Handle, u32) -> Bool;
        type FnDst = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> Bool;
        let p_cnt = GetProcAddress(hm, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_get = GetProcAddress(hm, b"GetPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_bri = GetProcAddress(hm, b"GetMonitorBrightness\0".as_ptr());
        let p_set = GetProcAddress(hm, b"SetMonitorBrightness\0".as_ptr());
        let p_dst = GetProcAddress(hm, b"DestroyPhysicalMonitors\0".as_ptr());
        if p_cnt.is_null() || p_get.is_null() || p_bri.is_null() || p_set.is_null() || p_dst.is_null() { return false; }
        let f_cnt: FnCnt = std::mem::transmute(p_cnt);
        let f_get: FnGet = std::mem::transmute(p_get);
        let f_bri: FnBri = std::mem::transmute(p_bri);
        let f_set: FnSet = std::mem::transmute(p_set);
        let f_dst: FnDst = std::mem::transmute(p_dst);

        let hmon = MonitorFromPoint(Point { x: 0, y: 0 }, 1);
        let mut cnt = 0u32;
        if f_cnt(hmon, &mut cnt) == 0 || cnt == 0 || cnt > 16 { return false; }
        let mut mons: Vec<PhysicalMonitor> = (0..cnt).map(|_| std::mem::zeroed()).collect();
        if f_get(hmon, cnt, mons.as_mut_ptr()) == 0 { return false; }
        let mut any_ok = false;
        for m in &mons {
            let (mut min_b, mut cur_b, mut max_b) = (0u32, 0u32, 100u32);
            if f_bri(m.h_phys, &mut min_b, &mut cur_b, &mut max_b) != 0 && max_b >= min_b {
                let target = min_b + ((max_b - min_b) * pct) / 100;
                if f_set(m.h_phys, target) != 0 { any_ok = true; }
            }
        }
        let _ = f_dst(cnt, mons.as_ptr());
        any_ok
    }
}

pub fn read_brightness() -> Option<u32> {
    unsafe {
        let p = wide(r"\\.\LCD");
        let h = CreateFileW(p.as_ptr(), 0x8000_0000, 3, null_mut(), 3, 0, null_mut());
        if !h.is_null() && (h as isize) != -1 {
            let mut db = DisplayBrightness { uc_display_policy: 0, uc_ac_brightness: 0, uc_dc_brightness: 0 };
            let mut br = 0u32;
            let ok = DeviceIoControl(h, 0x0023_0498, null(), 0, &mut db as *mut DisplayBrightness as *mut c_void, size_of::<DisplayBrightness>() as u32, &mut br, null_mut());
            let _ = CloseHandle(h);
            if ok != 0 && br >= 3 {
                let mut sps: SystemPowerStatus = zeroed();
                let on_dc = GetSystemPowerStatus(&mut sps) != 0 && sps.ac_line_status == 0;
                let v = if on_dc { db.uc_dc_brightness } else { db.uc_ac_brightness };
                return Some((v as u32).min(100));
            }
        }
    }
    read_brightness_dxva2()
}

pub fn set_brightness(pct: u32) -> bool {
    let v = pct.min(100) as u8;
    unsafe {
        let p = wide(r"\\.\LCD");
        let h = CreateFileW(p.as_ptr(), 0x4000_0000 | 0x8000_0000, 3, null_mut(), 3, 0, null_mut());
        if !h.is_null() && (h as isize) != -1 {
            let db = DisplayBrightness { uc_display_policy: 3, uc_ac_brightness: v, uc_dc_brightness: v };
            let mut br = 0u32;
            let ok = DeviceIoControl(h, 0x0023_049C, &db as *const DisplayBrightness as *const c_void, size_of::<DisplayBrightness>() as u32, null_mut(), 0, &mut br, null_mut());
            let _ = CloseHandle(h);
            if ok != 0 {
                return true;
            }
        }
    }
    set_brightness_dxva2(pct)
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
pub struct WlanInterfaceInfo { pub guid: Guid, pub desc: [u16; 256], pub state: u32 }
#[repr(C)]
pub struct WlanInterfaceInfoList { pub num_items: u32, pub index: u32, pub items: [WlanInterfaceInfo; 1] }
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Dot11Ssid { pub len: u32, pub ssid: [u8; 32] }
#[repr(C)]
pub struct WlanConnAssoc {
    pub dot11_ssid: Dot11Ssid, pub bss_type: u32, pub bssid: [u8; 6], pub phy_type: u32, pub phy_idx: u32,
    pub signal_quality: u32, pub rx_rate: u32, pub tx_rate: u32,
}
#[repr(C)]
pub struct WlanConnAttr {
    pub state: u32, pub conn_mode: u32, pub profile: [u16; 256], pub assoc: WlanConnAssoc, pub _pad: [u32; 4],
}
#[repr(C)]
pub struct WlanAvailNet {
    pub profile: [u16; 256], pub dot11_ssid: Dot11Ssid, pub bss_type: u32, pub num_bssids: u32,
    pub connectable: Bool, pub not_conn_reason: u32, pub phy_types_num: u32, pub phy_types: [u32; 8],
    pub more_phy: Bool, pub signal_quality: u32, pub sec_enabled: Bool, pub def_auth: u32, pub def_cipher: u32, pub flags: u32, pub _r: u32,
}
#[repr(C)]
pub struct WlanAvailNetList { pub num_items: u32, pub index: u32, pub items: [WlanAvailNet; 1] }

#[repr(C)]
pub struct BluetoothDeviceSearchParams {
    pub dw_size: u32, pub ret_auth: Bool, pub ret_rem: Bool, pub ret_unk: Bool, pub ret_conn: Bool, pub issue_inq: Bool, pub timeout_mult: u8, pub h_radio: Handle,
}
#[repr(C)]
pub struct BluetoothDeviceInfo {
    pub dw_size: u32, pub addr: u64, pub dev_class: u32, pub connected: Bool, pub remembered: Bool, pub authenticated: Bool,
    pub last_seen: [u16; 8], pub last_used: [u16; 8], pub name: [u16; 248],
}

#[repr(C)]
pub struct WlanConnectionParameters {
    pub wlan_connection_mode: u32, // 0 = profile
    pub str_profile: *const u16,
    pub p_dot11_ssid: *const Dot11Ssid,
    pub p_desired_bssid_list: *const c_void,
    pub dot11_bss_type: u32, // 1 = infrastructure
    pub dw_flags: u32,
}

#[link(name = "wlanapi")]
extern "system" {
    pub fn WlanOpenHandle(ver: u32, res: *mut c_void, neg: *mut u32, ch: *mut Handle) -> u32;
    pub fn WlanCloseHandle(ch: Handle, res: *mut c_void) -> u32;
    pub fn WlanEnumInterfaces(ch: Handle, res: *mut c_void, list: *mut *mut WlanInterfaceInfoList) -> u32;
    pub fn WlanQueryInterface(ch: Handle, guid: *const Guid, op: u32, res: *mut c_void, sz: *mut u32, data: *mut *mut c_void, vt: *mut u32) -> u32;
    pub fn WlanGetAvailableNetworkList(ch: Handle, guid: *const Guid, fl: u32, res: *mut c_void, list: *mut *mut WlanAvailNetList) -> u32;
    pub fn WlanScan(ch: Handle, guid: *const Guid, ssid: *const c_void, ie: *const c_void, res: *mut c_void) -> u32;
    pub fn WlanSetProfile(ch: Handle, guid: *const Guid, flags: u32, xml: *const u16, all_user_sec: *const u16, overwrite: Bool, res: *mut c_void, reason: *mut u32) -> u32;
    pub fn WlanConnect(ch: Handle, guid: *const Guid, params: *const WlanConnectionParameters, res: *mut c_void) -> u32;
    pub fn WlanDisconnect(ch: Handle, guid: *const Guid, res: *mut c_void) -> u32;
    pub fn WlanDeleteProfile(ch: Handle, guid: *const Guid, profile_name: *const u16, res: *mut c_void) -> u32;
    pub fn WlanFreeMemory(mem: *mut c_void);
}

#[repr(C)]
pub struct BluetoothFindRadioParams {
    pub dw_size: u32,
}
#[repr(C)]
pub struct BluetoothRadioInfo {
    pub dw_size: u32,
    pub address: u64,
    pub sz_name: [u16; 248],
    pub ul_class_of_device: u32,
    pub lmp_subversion: u16,
    pub manufacturer: u16,
}

#[link(name = "bthprops")]
extern "system" {
    fn BluetoothFindFirstDevice(sp: *const BluetoothDeviceSearchParams, di: *mut BluetoothDeviceInfo) -> Handle;
    fn BluetoothFindNextDevice(hf: Handle, di: *mut BluetoothDeviceInfo) -> Bool;
    fn BluetoothFindDeviceClose(hf: Handle) -> Bool;
    fn BluetoothFindFirstRadio(p: *const BluetoothFindRadioParams, h_radio: *mut Handle) -> Handle;
    fn BluetoothFindRadioClose(hf: Handle) -> Bool;
    fn BluetoothGetRadioInfo(h_radio: Handle, info: *mut BluetoothRadioInfo) -> u32;
}

#[derive(Clone)]
pub struct NetItem {
    pub ssid: String,
    pub profile: String,
    pub signal: u32,
    pub secured: bool,
    pub connected: bool,
    pub saved: bool,
    pub auth_alg: u32,
    pub cipher_alg: u32,
}

#[derive(Clone)]
pub struct BtItem {
    pub name: String,
    pub id: String,
    pub addr: u64,
    pub connected: bool,
    pub paired: bool,
    pub is_ble: bool,
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum StatusScope {
    Wifi,
    Bt,
    Airplane,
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
    pub bt_nearby: Option<Vec<BtItem>>,
    pub status: Option<String>,
    pub status_scope: StatusScope,
}

/// Formats a Windows Classic Bluetooth AEP DeviceInformation.Id from local & remote MACs.
pub fn format_bt_aep_id(local_addr: u64, remote_addr: u64) -> String {
    if local_addr == 0 || remote_addr == 0 {
        return String::new();
    }
    let fmt = |a: u64| {
        format!(
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            (a >> 40) & 0xFF,
            (a >> 32) & 0xFF,
            (a >> 24) & 0xFF,
            (a >> 16) & 0xFF,
            (a >> 8) & 0xFF,
            a & 0xFF
        )
    };
    format!("Bluetooth#Bluetooth{}-{}", fmt(local_addr), fmt(remote_addr))
}

pub fn local_bt_radio_addr() -> u64 {
    unsafe {
        let p = BluetoothFindRadioParams { dw_size: size_of::<BluetoothFindRadioParams>() as u32 };
        let mut h_radio: Handle = null_mut();
        let hf = BluetoothFindFirstRadio(&p, &mut h_radio);
        if hf.is_null() {
            return 0;
        }
        let mut addr = 0u64;
        if !h_radio.is_null() {
            let mut ri: BluetoothRadioInfo = zeroed();
            ri.dw_size = size_of::<BluetoothRadioInfo>() as u32;
            if BluetoothGetRadioInfo(h_radio, &mut ri) == 0 {
                addr = ri.address;
            }
            let _ = CloseHandle(h_radio);
        }
        let _ = BluetoothFindRadioClose(hf);
        addr
    }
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
                        auth_alg: it.def_auth,
                        cipher_alg: it.def_cipher,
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

unsafe extern "C" fn bt_enum_collector(
    name: *const u16,
    id: *const u16,
    addr: u64,
    connected: i32,
    paired: i32,
    is_ble: i32,
    ctx: *mut c_void,
) {
    if ctx.is_null() { return; }
    let vec = &mut *(ctx as *mut Vec<BtItem>);
    let rd = |p: *const u16| -> String {
        if p.is_null() { return String::new(); }
        let mut len = 0usize;
        while *p.add(len) != 0 && len < 512 { len += 1; }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    };
    let nm = rd(name).trim().to_string();
    let dv_id = rd(id);
    if nm.is_empty() { return; }
    vec.push(BtItem {
        name: nm,
        id: dv_id,
        addr,
        connected: connected != 0,
        paired: paired != 0,
        is_ble: is_ble != 0,
    });
}

pub fn query_bt_all_internal(include_unpaired: bool) -> (Vec<BtItem>, Vec<BtItem>) {
    let mut raw: Vec<BtItem> = Vec::new();
    unsafe {
        let _ = crate::gpu::gpu_bt_query_devices(
            if include_unpaired { 1 } else { 0 },
            bt_enum_collector,
            &mut raw as *mut Vec<BtItem> as *mut c_void,
        );
    }

    let local_mac = local_bt_radio_addr();
    // Merge Win32 Classic BluetoothFindFirstDevice fallback so nothing can be missed.
    // When `include_unpaired` is true, also run a real Classic inquiry (`fIssueInquiry=1`,
    // `cTimeoutMultiplier=3` ~3.8s) because WinRT AEP DeviceWatcher alone can miss
    // discoverable Classic audio devices on Intel 7260 adapters.
    unsafe {
        let sp = BluetoothDeviceSearchParams {
            dw_size: size_of::<BluetoothDeviceSearchParams>() as u32,
            ret_auth: 1,
            ret_rem: 1,
            ret_unk: 0,
            ret_conn: 1,
            issue_inq: 0,
            timeout_mult: 0,
            h_radio: null_mut(),
        };
        let mut di: BluetoothDeviceInfo = zeroed();
        di.dw_size = size_of::<BluetoothDeviceInfo>() as u32;
        let hf = BluetoothFindFirstDevice(&sp, &mut di);
        if !hf.is_null() {
            loop {
                let end = di.name.iter().position(|&c| c == 0).unwrap_or(di.name.len());
                let name = String::from_utf16_lossy(&di.name[..end]).trim().to_string();
                if !name.is_empty() {
                    if let Some(ex) = raw.iter_mut().find(|d| d.addr != 0 && d.addr == di.addr) {
                        ex.connected = ex.connected || (di.connected != 0);
                        ex.paired = ex.paired || (di.remembered != 0) || (di.authenticated != 0);
                        if ex.id.is_empty() {
                            ex.id = format_bt_aep_id(local_mac, di.addr);
                        }
                    } else {
                        raw.push(BtItem {
                            name,
                            id: format_bt_aep_id(local_mac, di.addr),
                            addr: di.addr,
                            connected: di.connected != 0,
                            paired: (di.remembered != 0) || (di.authenticated != 0),
                            is_ble: false,
                        });
                    }
                }
                if BluetoothFindNextDevice(hf, &mut di) == 0 { break; }
            }
            let _ = BluetoothFindDeviceClose(hf);
        }
        if include_unpaired {
            let sp_inq = BluetoothDeviceSearchParams {
                dw_size: size_of::<BluetoothDeviceSearchParams>() as u32,
                ret_auth: 0,
                ret_rem: 0,
                ret_unk: 1,
                ret_conn: 0,
                issue_inq: 1,
                timeout_mult: 3, // ~3.84s real Classic inquiry
                h_radio: null_mut(),
            };
            let mut di2: BluetoothDeviceInfo = zeroed();
            di2.dw_size = size_of::<BluetoothDeviceInfo>() as u32;
            let hf2 = BluetoothFindFirstDevice(&sp_inq, &mut di2);
            if !hf2.is_null() {
                loop {
                    let end = di2.name.iter().position(|&c| c == 0).unwrap_or(di2.name.len());
                    let name = String::from_utf16_lossy(&di2.name[..end]).trim().to_string();
                    let is_paired = (di2.remembered != 0) || (di2.authenticated != 0);
                    if !name.is_empty() && !is_paired && di2.addr != 0 {
                        if let Some(ex) = raw.iter_mut().find(|d| d.addr == di2.addr) {
                            if ex.id.is_empty() {
                                ex.id = format_bt_aep_id(local_mac, di2.addr);
                            }
                        } else {
                            raw.push(BtItem {
                                name,
                                id: format_bt_aep_id(local_mac, di2.addr),
                                addr: di2.addr,
                                connected: false,
                                paired: false,
                                is_ble: false,
                            });
                        }
                    }
                    if BluetoothFindNextDevice(hf2, &mut di2) == 0 { break; }
                }
                let _ = BluetoothFindDeviceClose(hf2);
            }
        }
    }

    let mut paired_out: Vec<BtItem> = Vec::new();
    let mut nearby_out: Vec<BtItem> = Vec::new();
    for item in raw {
        let target = if item.paired { &mut paired_out } else { &mut nearby_out };
        if let Some(ex) = target.iter_mut().find(|d| (item.addr != 0 && d.addr == item.addr) || (d.addr == 0 && d.name.eq_ignore_ascii_case(&item.name))) {
            ex.connected = ex.connected || item.connected;
            if ex.id.is_empty() { ex.id = item.id; }
        } else {
            target.push(item);
        }
    }
    // Never show already-paired devices duplicated inside "Nearby Unpaired".
    nearby_out.retain(|nb| {
        !paired_out.iter().any(|p| {
            (nb.addr != 0 && p.addr == nb.addr)
                || (nb.addr == 0 && p.name.eq_ignore_ascii_case(&nb.name))
        })
    });
    paired_out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
    nearby_out.sort_by(|a, b| a.name.cmp(&b.name));
    (paired_out, nearby_out)
}

pub fn query_bt_devices() -> Vec<BtItem> {
    query_bt_all_internal(false).0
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

fn post_net_snapshot_ext(gen: usize, bt_nearby: Option<Vec<BtItem>>, status: Option<String>) {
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
        bt_nearby,
        status,
        status_scope: StatusScope::Wifi,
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

fn post_net_snapshot(gen: usize, status: Option<String>) {
    post_net_snapshot_ext(gen, None, status);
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

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            _ => o.push(ch),
        }
    }
    o
}

pub fn build_wlan_profile_xml(ssid: &str, key: &str, auth_alg: u32, cipher_alg: u32) -> String {
    let ssid_esc = xml_escape(ssid);
    let hex_ssid: String = ssid.as_bytes().iter().map(|b| format!("{:02X}", b)).collect();
    let (auth_str, enc_str, key_elem) = if auth_alg == 1 || key.is_empty() {
        ("open", "none", String::new())
    } else {
        let auth_s = match auth_alg {
            9 | 10 => "WPA3SAE",
            4 => "WPAPSK",
            _ => "WPA2PSK",
        };
        let enc_s = if cipher_alg == 2 { "TKIP" } else { "AES" };
        let key_esc = xml_escape(key);
        (
            auth_s,
            enc_s,
            format!(
                "<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>",
                key_esc
            ),
        )
    };
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{}</name><SSIDConfig><SSID><hex>{}</hex><name>{}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>{}</authentication><encryption>{}</encryption><useOneX>false</useOneX></authEncryption>{}</security></MSM></WLANProfile>",
        ssid_esc, hex_ssid, ssid_esc, auth_str, enc_str, key_elem
    )
}

fn wlan_connect_profile_native(profile_name: &str, xml_opt: Option<&str>) -> bool {
    unsafe {
        let mut neg = 0u32;
        let mut ch: Handle = null_mut();
        if WlanOpenHandle(2, null_mut(), &mut neg, &mut ch) != 0 || ch.is_null() {
            return false;
        }
        let mut ok = false;
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        if WlanEnumInterfaces(ch, null_mut(), &mut if_list) == 0 && !if_list.is_null() && (*if_list).num_items > 0 {
            let guid = (*if_list).items[0].guid;
            let mut set_ok = true;
            if let Some(xml) = xml_opt {
                let xw = wide(xml);
                let mut reason = 0u32;
                let rc = WlanSetProfile(ch, &guid, 0, xw.as_ptr(), null(), 1, null_mut(), &mut reason);
                set_ok = rc == 0;
            }
            if set_ok {
                let pw = wide(profile_name);
                let cp = WlanConnectionParameters {
                    wlan_connection_mode: 0,
                    str_profile: pw.as_ptr(),
                    p_dot11_ssid: null(),
                    p_desired_bssid_list: null(),
                    dot11_bss_type: 1,
                    dw_flags: 0,
                };
                ok = WlanConnect(ch, &guid, &cp, null_mut()) == 0;
            }
        }
        if !if_list.is_null() { WlanFreeMemory(if_list as *mut c_void); }
        let _ = WlanCloseHandle(ch, null_mut());
        ok
    }
}

pub fn spawn_wifi_connect(ssid: String, profile: String, _saved: bool) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let pname = if !profile.is_empty() { profile.as_str() } else { ssid.as_str() };
        let mut ok = wlan_connect_profile_native(pname, None);
        if !ok {
            let open_xml = build_wlan_profile_xml(&ssid, "", 1, 1);
            ok = wlan_connect_profile_native(&ssid, Some(&open_xml));
        }
        if !ok {
            ok = Command::new("netsh.exe")
                .args(["wlan", "connect", &format!("name={}", pname), &format!("ssid={}", ssid)])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
        }
        let mut connected_now = false;
        if ok {
            for _ in 0..10 {
                thread::sleep(Duration::from_millis(260));
                let (wc, cur, _, _) = query_wifi();
                if wc && cur == ssid {
                    connected_now = true;
                    break;
                }
            }
        }
        let msg = if connected_now {
            Some(String::new())
        } else if ok {
            Some(format!("Associating {}...", ssid))
        } else {
            Some(format!("Could not connect to {}", ssid))
        };
        post_net_snapshot(gen, msg);
    });
}

pub fn spawn_wifi_connect_pass(ssid: String, passphrase: String, auth_alg: u32, cipher_alg: u32) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let xml = build_wlan_profile_xml(&ssid, &passphrase, auth_alg, cipher_alg);
        let mut ok = wlan_connect_profile_native(&ssid, Some(&xml));
        if !ok && auth_alg != 7 {
            let fallback_xml = build_wlan_profile_xml(&ssid, &passphrase, 7, 4);
            ok = wlan_connect_profile_native(&ssid, Some(&fallback_xml));
        }
        let mut connected_now = false;
        if ok {
            for _ in 0..16 {
                thread::sleep(Duration::from_millis(280));
                let (wc, cur, _, _) = query_wifi();
                if wc && cur == ssid {
                    connected_now = true;
                    break;
                }
            }
        }
        let msg = if connected_now {
            Some(String::new())
        } else {
            Some(format!("Auth failed or timed out for {}", ssid))
        };
        post_net_snapshot(gen, msg);
    });
}

pub fn spawn_bt_scan_nearby() {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let (wr_opt, br_opt) = query_radio_states();
        let (wc, ssid, sig, nets) = query_wifi();
        let (bts, nearby) = query_bt_all_internal(true);
        let status = if nearby.is_empty() {
            Some("No new discoverable devices nearby".to_string())
        } else {
            Some(format!("Found {} nearby device(s)", nearby.len()))
        };
        let snap = Box::new(NetBtSnapshot {
            op_gen: gen,
            wifi_radio_on: wr_opt.unwrap_or(wc || !nets.is_empty()),
            wifi_connected: wc,
            wifi_ssid: ssid,
            wifi_sig: sig,
            wifi_nets: nets,
            bt_radio_on: br_opt.unwrap_or(bts.iter().any(|d| d.connected)),
            bt_devs: bts,
            bt_nearby: Some(nearby),
            status,
            status_scope: StatusScope::Bt,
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
    });
}

pub fn spawn_bt_pair_dev(dev_id: String, name: String) {
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let w = wide(&dev_id);
        let rc = unsafe { crate::gpu::gpu_bt_pair_device(w.as_ptr()) };
        thread::sleep(Duration::from_millis(350));
        let msg = if rc == 0 {
            Some(format!("Paired with {}", name))
        } else {
            Some(format!("Pairing failed for {} (code {})", name, rc))
        };
        post_net_snapshot_ext(gen, Some(Vec::new()), msg);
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
            Some(format!("{} unavailable / BLE sleep", name))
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
    pub pid: u32,
    pub icon: Hicon,
    pub exe_path: String,
    pub title: String,
    pub hidden: bool,
    pub guid: [u8; 16],
    pub screen_x: i32,
    pub screen_y: i32,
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
    let mut guid = [0u8; 16];
    if (uflags & 0x20) != 0 && b.len() >= 960 {
        guid.copy_from_slice(&b[944..960]);
    }
    let matches_item = |it: &TrayItem| -> bool {
        if guid != [0u8; 16] && it.guid == guid { return true; }
        it.hwnd == target_hwnd && it.uid == uid
    };

    let mut changed = false;
    if nim == 2 {
        let before = items.len();
        items.retain(|it| !matches_item(it));
        changed = items.len() != before;
    } else if nim == 0 || nim == 1 || nim == 4 {
        let exe = process_image_path(target_hwnd);
        let exe_l = exe.to_ascii_lowercase();
        let tip_l = tip.trim().to_ascii_lowercase();
        let is_win_shell = exe_l.ends_with("\\explorer.exe")
            || exe_l.ends_with("\\shellexperiencehost.exe")
            || exe_l.ends_with("\\screenclippinghost.exe")
            || exe_l.ends_with("\\systemsettings.exe");
        if tip_l.starts_with("recording toolbar")
            || (is_win_shell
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
                    || tip_l.starts_with("snipping tool")))
        {
            return false;
        }
        let stem = Path::new(&exe).file_stem().and_then(|s| s.to_str()).unwrap_or("App").to_string();
        let tray_key = format!("tray:{:?}:{}", target_hwnd, uid);
        if let Some(ex) = items.iter_mut().find(|it| matches_item(it)) {
            if nim == 4 {
                if ex.version != uver { ex.version = uver; changed = true; }
            } else {
                if guid != [0u8; 16] { ex.guid = guid; }
                if (uflags & 0x01) != 0 && ucb != 0 && ex.cb_msg != ucb { ex.cb_msg = ucb; changed = true; }
                if (uflags & 0x04) != 0 {
                    let t = tip.trim().to_string();
                    if !t.is_empty() && ex.title != t { ex.title = t; changed = true; }
                }
                if (uflags & 0x08) != 0 && (dw_mask & 0x01) != 0 {
                    let nh = (dw_state & 0x01) != 0;
                    if ex.hidden != nh { ex.hidden = nh; changed = true; }
                }
                if (uflags & 0x02) != 0 && !hicon.is_null() {
                    if let Some(b) = GpuBmp::from_hicon(hicon) {
                        cache.path_cache.insert(tray_key, Some(b));
                        changed = true;
                    }
                }
                // Update cursor position and pid on every modify
                let mut pt = Point::default();
                let _ = GetCursorPos(&mut pt);
                if ex.screen_x != pt.x || ex.screen_y != pt.y {
                    ex.screen_x = pt.x;
                    ex.screen_y = pt.y;
                    changed = true;
                }
                let mut pid = 0u32;
                let _ = GetWindowThreadProcessId(target_hwnd, &mut pid);
                if ex.pid != pid {
                    ex.pid = pid;
                    changed = true;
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
            let mut pt = Point::default();
            let _ = GetCursorPos(&mut pt);
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(target_hwnd, &mut pid);
            items.push(TrayItem {
                hwnd: target_hwnd, uid, cb_msg: ucb,
                version: if nim == 0 { 0 } else { uver },
                pid,
                icon: null_mut(), exe_path: exe, title, hidden, guid,
                screen_x: pt.x, screen_y: pt.y,
            });
            changed = true;
        }
    }
    changed
}

pub fn activate_tray_item(it: &TrayItem, right_click: bool) {
    if it.hwnd.is_null() || it.cb_msg == 0 { return; }
    unsafe {
        // Release Caelestia's mouse capture first if held
        let _ = ReleaseCapture();
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(it.hwnd, &mut pid);
        if pid != 0 { let _ = AllowSetForegroundWindow(pid); }
        let mut pt = Point::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(it.hwnd);
        if it.version >= 4 {
            let xy = (((pt.y as u32) & 0xFFFF) << 16) | ((pt.x as u32) & 0xFFFF);
            let id_hi = ((it.uid as isize) & 0xFFFF) << 16;
            if right_click {
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, id_hi | 0x0204);
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, id_hi | 0x0205);
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, id_hi | 0x007B);
            } else {
                let _ = PostMessageW(it.hwnd, it.cb_msg, xy as usize, id_hi | 0x0202);
            }
        } else if right_click {
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0204);
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0205);
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x007B);
        } else {
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0201);
            let _ = PostMessageW(it.hwnd, it.cb_msg, it.uid as usize, 0x0202);
        }
    }
}

pub fn broadcast_taskbar_created() {
    unsafe {
        let tc = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if tc == 0 { return; }
        let _ = PostMessageW(HWND_BROADCAST, tc, 0, 0);
        // Also reach message-only tray receivers (HWND_MESSAGE = -3) such as Flutter / Cloudflare WARP / Electron!
        let h_msg_parent = (-3isize) as Hwnd;
        let mut child = FindWindowExW(h_msg_parent, null_mut(), null(), null());
        let mut hops = 0u32;
        while !child.is_null() && hops < 512 {
            if !is_caelestia_own_hwnd(child) {
                let _ = PostMessageW(child, tc, 0, 0);
            }
            child = FindWindowExW(h_msg_parent, child, null(), null());
            hops += 1;
        }
    }
}

pub fn refresh_tray_items(items: &mut Vec<TrayItem>) {
    unsafe {
        items.retain(|it| IsWindow(it.hwnd) != 0);
    }
    broadcast_taskbar_created();
}

// ============================================================
// App Indexer & Math Search
// ============================================================
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum AppCategory {
    All,
    Pinned,
    Apps,
    System,
    Tools,
}

impl AppCategory {
    pub const ALL: [AppCategory; 5] = [
        AppCategory::All,
        AppCategory::Pinned,
        AppCategory::Apps,
        AppCategory::System,
        AppCategory::Tools,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AppCategory::All => "All",
            AppCategory::Pinned => "Pinned",
            AppCategory::Apps => "Apps",
            AppCategory::System => "System",
            AppCategory::Tools => "Tools",
        }
    }

    pub fn next(self) -> AppCategory {
        match self {
            AppCategory::All => AppCategory::Pinned,
            AppCategory::Pinned => AppCategory::Apps,
            AppCategory::Apps => AppCategory::System,
            AppCategory::System => AppCategory::Tools,
            AppCategory::Tools => AppCategory::All,
        }
    }
}

#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub kind: u8, // 0=app, 1=math, 2=cmd, 3=kill, 4=web
    pub category: AppCategory,
}

/// Pure classifier mapping a launcher entry to Apps / System / Tools / Pinned.
pub fn classify_app_category(name: &str, target: &str, is_pinned: bool) -> AppCategory {
    if is_pinned {
        return AppCategory::Pinned;
    }
    let nl = name.to_ascii_lowercase();
    let tl = target.to_ascii_lowercase();
    if tl == "run_dialog"
        || tl.starts_with("ms-settings:")
        || tl.ends_with("winver.exe")
        || tl.ends_with("control.exe")
        || tl.ends_with("regedit.exe")
        || tl.ends_with("taskmgr.exe")
        || tl.ends_with(".msc")
        || nl.contains("settings")
        || nl.contains("control panel")
        || nl.contains("administrative tools")
        || nl.contains("device manager")
        || nl.contains("registry editor")
        || nl.contains("task manager")
        || nl.contains("disk cleanup")
        || nl.contains("system information")
        || nl.contains("about windows")
        || nl.contains("services")
        || nl.contains("event viewer")
        || nl.contains("resource monitor")
        || nl.contains("windows defender")
        || nl.contains("windows security")
    {
        return AppCategory::System;
    }
    if tl.ends_with("cmd.exe")
        || tl.ends_with("powershell.exe")
        || tl.ends_with("pwsh.exe")
        || tl.contains("\\scoop\\shims\\")
        || nl.contains("command prompt")
        || nl.contains("powershell")
        || nl.contains("terminal")
        || nl.contains("7-zip")
        || nl.contains("git bash")
        || nl.contains("character map")
        || nl.contains("snipping tool")
        || nl.contains("calculator")
        || nl.contains("notepad")
        || nl.contains("paint")
    {
        return AppCategory::Tools;
    }
    AppCategory::Apps
}

/// Pure deduplicator: collapses entries with identical normalized display name
/// OR canonical target path/AUMID, preferring earlier (primary exe/shortcut) entries.
pub fn dedup_app_entries(entries: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut seen_names = std::collections::HashSet::<String>::new();
    let mut seen_targets = std::collections::HashSet::<String>::new();
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let name_key: String = e.name.trim().to_ascii_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
        let name_key = name_key.split_whitespace().collect::<Vec<_>>().join(" ");
        let target_key = e.target.trim().to_ascii_lowercase();
        if name_key.is_empty() || target_key.is_empty() { continue; }
        if seen_targets.contains(&target_key) || seen_names.contains(&name_key) {
            continue;
        }
        seen_names.insert(name_key);
        seen_targets.insert(target_key);
        out.push(e);
    }
    out
}

/// Pure helper: return the sorted bucket letter (`'#'` or `'A'..='Z'`) for an app name.
pub fn entry_bucket_letter(name: &str) -> char {
    match name.trim().chars().next() {
        Some(ch) if ch.is_ascii_alphabetic() => ch.to_ascii_uppercase(),
        _ => '#',
    }
}

/// Pure helper: sorted list of distinct bucket letters present in `apps`.
pub fn available_letters(apps: &[AppEntry]) -> Vec<char> {
    let mut seen = std::collections::BTreeSet::<char>::new();
    for a in apps {
        seen.insert(entry_bucket_letter(&a.name));
    }
    seen.into_iter().collect()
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
    unsafe { let _ = AllowSetForegroundWindow(ASFW_ANY); }
    if let Some(hwnd) = find_existing_exe_hwnd("\\rustyfiles.exe") {
        bring_hwnd_to_front(hwnd);
        return;
    }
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
    let mut add = |name: &str, target: &str, pinned: bool| {
        let clean = name.trim();
        let target_clean = target.trim();
        if !clean.is_empty() && !target_clean.is_empty() {
            let category = classify_app_category(clean, target_clean, pinned);
            items.push(AppEntry { name: clean.to_string(), target: target_clean.to_string(), kind: 0, category });
        }
    };

    add("Alacritty", r"C:\Program Files\Alacritty\alacritty.exe", true);
    add("Files", &resolve_files_app(), true);
    add("Zen Browser", r"C:\Program Files\Zen Browser\zen.exe", true);

    let mut found = Vec::new();
    found.push(("Run".to_string(), "RUN_DIALOG".to_string()));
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
    for (n, t) in found { add(&n, &t, false); }

    if let Ok(raw) = fs::read_to_string(apps_cache_path()) {
        for line in raw.lines() {
            let clean_line = line.trim_start_matches('\u{FEFF}').trim();
            if let Some((nm, aid)) = clean_line.split_once('\t') {
                let nl = nm.to_ascii_lowercase();
                if !nl.contains("uninstall") && !nl.contains("readme") && !nl.ends_with(" help") {
                    add(nm.trim(), &format!("shell:AppsFolder\\{}", aid.trim()), false);
                }
            }
        }
    }
    let mut items = dedup_app_entries(items);
    let pin_cnt = items.iter().take_while(|e| e.category == AppCategory::Pinned).count();
    if items.len() > pin_cnt {
        items[pin_cnt..].sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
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
    filter_and_sort_search(apps, query, AppCategory::All, false, None)
}

pub fn filter_and_sort_search(
    apps: &[AppEntry],
    query: &str,
    category: AppCategory,
    sort_az: bool,
    letter: Option<char>,
) -> Vec<AppEntry> {
    let q = query.trim();
    if let Some(expr) = q.strip_prefix('=') {
        let e = expr.trim();
        let res = if e.is_empty() { "Type math like =25*4+12".to_string() }
        else if let Some(v) = eval_math(e) {
            if (v - v.round()).abs() < 1e-9 { format!("= {}", v.round() as i64) } else { format!("= {:.4}", v) }
        } else { "Invalid expression".to_string() };
        return vec![AppEntry { name: res, target: e.to_string(), kind: 1, category: AppCategory::Tools }];
    }
    if let Some(cmd) = q.strip_prefix('>') {
        let cstr = cmd.trim();
        return vec![AppEntry { name: format!("Run in Terminal: {}", if cstr.is_empty() { "..." } else { cstr }), target: cstr.to_string(), kind: 2, category: AppCategory::Tools }];
    }
    if let Some(k) = q.strip_prefix('!') {
        let kstr = k.trim();
        return vec![AppEntry { name: format!("Kill Process: {}", if kstr.is_empty() { "<name>.exe" } else { kstr }), target: kstr.to_string(), kind: 3, category: AppCategory::System }];
    }
    if let Some(w) = q.strip_prefix('?') {
        let wstr = w.trim();
        return vec![AppEntry { name: format!("Search Web: {}", if wstr.is_empty() { "..." } else { wstr }), target: wstr.to_string(), kind: 4, category: AppCategory::Apps }];
    }

    let ql = q.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for app in apps {
        if category != AppCategory::All && app.category != category {
            continue;
        }
        if let Some(ch) = letter {
            if entry_bucket_letter(&app.name) != ch {
                continue;
            }
        }
        if ql.is_empty() {
            prefix.push(app.clone());
        } else {
            let nl = app.name.to_ascii_lowercase();
            if nl.starts_with(&ql) { prefix.push(app.clone()); }
            else if nl.contains(&ql) { contains.push(app.clone()); }
        }
    }
    if sort_az {
        prefix.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        contains.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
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
    let wp = wide(&path.to_string_lossy());
    let _ = crate::gpu::set_desktop_wallpaper(&wp);
}

pub fn trigger_sync_theme() {
    sync_theme_for_path(None);
}

// Palette cache keyed by (canonical_path, file_size, mtime) to avoid
// re-running matugen on unchanged wallpapers.
static PALETTE_CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<(String, u64, u64), PaletteCacheEntry>>> = std::sync::OnceLock::new();

#[derive(Clone)]
struct PaletteCacheEntry {
    primary: String,
    on_primary: String,
    primary_container: String,
    secondary: String,
    tertiary: String,
    muted: String,
    fg: String,
}

fn palette_cache_get(key: &(String, u64, u64)) -> Option<PaletteCacheEntry> {
    if let Ok(cache) = PALETTE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new())).lock() {
        cache.get(key).cloned()
    } else {
        None
    }
}

fn palette_cache_put(key: (String, u64, u64), entry: PaletteCacheEntry) {
    if let Ok(mut m) = PALETTE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new())).lock() {
        m.insert(key, entry);
    }
}

fn write_thumb_bmp_for_matugen(bgra_224x136: &[u8], out_path: &Path) -> bool {
    const W: usize = 224;
    const H: usize = 136;
    if bgra_224x136.len() != W * H * 4 {
        return false;
    }
    let row_bytes = W * 3; // 672, already a multiple of 4
    let img_bytes = row_bytes * H;
    let file_size = 54 + img_bytes;
    let mut bmp = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(W as i32).to_le_bytes());
    bmp.extend_from_slice(&(H as i32).to_le_bytes()); // bottom-up
    bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
    bmp.extend_from_slice(&24u16.to_le_bytes()); // 24bpp BGR
    bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    bmp.extend_from_slice(&(img_bytes as u32).to_le_bytes());
    bmp.extend_from_slice(&0i32.to_le_bytes());
    bmp.extend_from_slice(&0i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..H).rev() {
        let src_row = &bgra_224x136[y * W * 4..(y + 1) * W * 4];
        for px in src_row.chunks_exact(4) {
            bmp.push(px[0]);
            bmp.push(px[1]);
            bmp.push(px[2]);
        }
    }
    fs::write(out_path, bmp).is_ok()
}

static PALETTE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MATUGEN_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Applies a resolved Material You palette to ALL shell + terminal config files
/// (palette JSON, Alacritty TOML, alacritty-init.cmd, fastfetch config.jsonc).
/// Shared by both cache-hit and fresh matugen paths so returning to a previously
/// used wallpaper ALWAYS updates Alacritty colors cleanly.
fn apply_palette_to_files(entry: &PaletteCacheEntry) {
    let pal_json = format!(
        "{{\n  \"primary\": \"{}\",\n  \"onPrimary\": \"{}\",\n  \"secondary\": \"{}\",\n  \"tertiary\": \"{}\",\n  \"muted\": \"{}\",\n  \"fg\": \"{}\"\n}}\n",
        entry.primary, entry.on_primary, entry.secondary, entry.tertiary, entry.muted, entry.fg
    );
    let _ = fs::write(config_dir().join("caelestia-palette.json"), pal_json);

    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if !mh.is_null() {
        unsafe { let _ = PostMessageW(mh, WM_APP_SYNC_THEME, 0, 0); }
    }

    // Update Alacritty fast-CMD prompt colors (preserve CRLF)
    let cmd_init = config_dir().join("alacritty-init.cmd");
    if let Ok(txt) = fs::read_to_string(&cmd_init) {
        let (pr, pg, pb) = hex_rgb_tuple(&entry.primary);
        let (sr, sg, sb) = hex_rgb_tuple(&entry.secondary);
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
    let up = env::var("USERPROFILE").unwrap_or_default();
    let appdata = env::var("APPDATA").unwrap_or_else(|_| format!(r"{}\AppData\Roaming", up));
    let ala_path = PathBuf::from(&appdata).join(r"alacritty\alacritty.toml");
    if let Ok(mut ala) = fs::read_to_string(&ala_path) {
        ala = replace_toml_kv_in_section(&ala, "[colors.primary]", "foreground", &entry.fg);
        ala = replace_toml_kv_in_section(&ala, "[colors.cursor]", "cursor", &entry.primary);
        ala = replace_toml_kv_in_section(&ala, "[colors.selection]", "background", &entry.primary_container);
        ala = replace_toml_kv_in_section(&ala, "[colors.normal]", "blue", &entry.primary);
        ala = replace_toml_kv_in_section(&ala, "[colors.normal]", "magenta", &entry.tertiary);
        ala = replace_toml_kv_in_section(&ala, "[colors.bright]", "blue", &entry.primary);
        ala = replace_toml_kv_in_section(&ala, "[colors.bright]", "magenta", &entry.tertiary);
        ala = replace_toml_kv_in_section(&ala, "[colors.bright]", "cyan", &entry.secondary);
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
            nl = replace_line_hex(&nl, "1", &entry.muted);
            nl = replace_line_hex(&nl, "2", &entry.primary);
            nl = replace_line_hex(&nl, "3", &entry.tertiary);
            nl = replace_line_hex(&nl, "keys", &entry.primary);
            nl = replace_line_hex(&nl, "title", &entry.tertiary);
            nl = replace_line_hex(&nl, "separator", &entry.muted);
            nl = replace_line_hex(&nl, "user", &entry.primary);
            nl = replace_line_hex(&nl, "at", &entry.secondary);
            nl = replace_line_hex(&nl, "host", &entry.tertiary);
            out_ff.push_str(&nl);
            out_ff.push('\n');
        }
        let _ = fs::write(&ff_path, out_ff);
    }
}

pub fn sync_theme_for_path(hint: Option<PathBuf>) {
    let my_gen = PALETTE_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    thread::spawn(move || {
        let Some(wp_path) = resolve_wallpaper_path(hint) else { return; };
        let Ok(metadata) = fs::metadata(&wp_path) else { return; };
        let key = (
            wp_path.to_string_lossy().to_string(),
            metadata.len(),
            metadata.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
        );
        // Check cache first — ALWAYS apply to Alacritty/CMD/Fastfetch too, not just palette JSON!
        if let Some(cached) = palette_cache_get(&key) {
            if PALETTE_GEN.load(Ordering::Acquire) == my_gen {
                apply_palette_to_files(&cached);
            }
            return;
        }
        let up = env::var("USERPROFILE").unwrap_or_default();
        let cargo_matugen = PathBuf::from(&up).join(r".cargo\bin\matugen.exe");
        let matugen = if cargo_matugen.exists() { cargo_matugen } else { PathBuf::from("matugen.exe") };
        // Sample palette from a tiny 224x136 BMP thumbnail with a unique temp filename per invocation.
        let seq = MATUGEN_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_bmp = env::temp_dir().join(format!("caelestia_matugen_{}_{}.bmp", std::process::id(), seq));
        let cache_bgra = wall_cache_dir().join(format!("{}_224.bgra", wall_cache_key(&wp_path)));
        let thumb_bytes = fs::read(&cache_bgra)
            .ok()
            .filter(|b| b.len() == 224 * 136 * 4)
            .or_else(|| decode_wall_thumb_bytes(&wp_path));
        let use_bmp = thumb_bytes
            .as_deref()
            .map(|b| write_thumb_bmp_for_matugen(b, &tmp_bmp))
            .unwrap_or(false);
        let input_path = if use_bmp {
            tmp_bmp.to_string_lossy().to_string()
        } else {
            wp_path.to_string_lossy().to_string()
        };

        let out = Command::new(&matugen)
            .args(["image", &input_path, "-j", "hex", "--source-color-index", "0", "--quiet", "--dry-run"])
            .creation_flags(0x0800_0000)
            .output();
        if use_bmp {
            let _ = fs::remove_file(&tmp_bmp);
        }
        let Ok(out) = out else { return; };
        if !out.status.success() { return; }
        let raw = String::from_utf8_lossy(&out.stdout);

        let entry = PaletteCacheEntry {
            primary: extract_matugen_hex(&raw, "primary", "#cba6f7"),
            on_primary: extract_matugen_hex(&raw, "on_primary", "#181825"),
            primary_container: extract_matugen_hex(&raw, "primary_container", "#334479"),
            secondary: extract_matugen_hex(&raw, "secondary", "#b4befe"),
            tertiary: extract_matugen_hex(&raw, "tertiary", "#f5c2e7"),
            muted: extract_matugen_hex(&raw, "outline_variant", "#45475a"),
            fg: extract_matugen_hex(&raw, "on_surface", "#cdd6f4"),
        };
        palette_cache_put(key, entry.clone());
        // Drop stale matugen finishes if a newer wallpaper pick superseded us.
        if PALETTE_GEN.load(Ordering::Acquire) == my_gen {
            apply_palette_to_files(&entry);
        }
    });
}

pub fn apply_wallpaper(path: &Path) {
    set_desktop_wallpaper_only(path);
    sync_theme_for_path(Some(path.to_path_buf()));
}

// ========================================================================
// Unit tests for XML escaping
// ========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_tests() {
        // No special chars -> unchanged
        assert_eq!(xml_escape("hello world"), "hello world");

        // Ampersand
        assert_eq!(xml_escape("a & b"), "a &amp; b");

        // Less than
        assert_eq!(xml_escape("a < b"), "a &lt; b");

        // Greater than
        assert_eq!(xml_escape("a > b"), "a &gt; b");

        // Double quote
        assert_eq!(xml_escape("a \" b"), "a &quot; b");

        // Single quote
        assert_eq!(xml_escape("a ' b"), "a &apos; b");

        // All special chars
        assert_eq!(xml_escape("&<>'\""), "&amp;&lt;&gt;&apos;&quot;");

        // Empty string
        assert_eq!(xml_escape(""), "");
    }

    #[test]
    fn build_wlan_profile_xml_tests() {
        // Open network (auth_alg == 1)
        let xml = build_wlan_profile_xml("MyNet", "", 1, 1);
        assert!(xml.contains("MyNet"));
        assert!(xml.contains("<authentication>open</authentication>"));
        assert!(xml.contains("<encryption>none</encryption>"));
        assert!(!xml.contains("keyMaterial"));

        // WPA2-PSK with key
        let xml = build_wlan_profile_xml("MyNet", "mypassword", 4, 4);
        assert!(xml.contains("MyNet"));
        assert!(xml.contains("<authentication>WPAPSK</authentication>"));
        assert!(xml.contains("<encryption>AES</encryption>"));
        assert!(xml.contains("mypassword"));

        // WPA3-SAE
        let xml = build_wlan_profile_xml("MyNet", "mypassword", 9, 4);
        assert!(xml.contains("<authentication>WPA3SAE</authentication>"));

        // SSID with special chars (XML escaping)
        let xml = build_wlan_profile_xml("My&Net<>\",'", "pass", 4, 4);
        assert!(xml.contains("&amp;"));
        assert!(xml.contains("&lt;"));
        assert!(xml.contains("&gt;"));
        assert!(xml.contains("&quot;"));
        assert!(xml.contains("&apos;"));
    }

    #[test]
    fn launcher_dedup_category_and_sort_tests() {
        let raw = vec![
            AppEntry { name: "Alacritty".into(), target: r"C:\Program Files\Alacritty\alacritty.exe".into(), kind: 0, category: AppCategory::Pinned },
            AppEntry { name: "Alacritty".into(), target: r"shell:AppsFolder\Alacritty".into(), kind: 0, category: AppCategory::Apps },
            AppEntry { name: "7-Zip File Manager".into(), target: r"C:\Program Files\7-Zip\7zFM.exe".into(), kind: 0, category: classify_app_category("7-Zip File Manager", r"C:\Program Files\7-Zip\7zFM.exe", false) },
            AppEntry { name: "7-Zip File Manager".into(), target: r"C:\ProgramData\7-Zip.lnk".into(), kind: 0, category: AppCategory::Apps },
            AppEntry { name: "About Windows (winver)".into(), target: r"C:\Windows\System32\winver.exe".into(), kind: 0, category: classify_app_category("About Windows (winver)", r"C:\Windows\System32\winver.exe", false) },
            AppEntry { name: "Zen Browser".into(), target: r"C:\Program Files\Zen Browser\zen.exe".into(), kind: 0, category: classify_app_category("Zen Browser", r"C:\Program Files\Zen Browser\zen.exe", false) },
        ];
        let deduped = dedup_app_entries(raw);
        assert_eq!(deduped.len(), 4);
        assert_eq!(classify_app_category("About Windows (winver)", r"C:\Windows\System32\winver.exe", false), AppCategory::System);
        assert_eq!(classify_app_category("7-Zip File Manager", r"C:\Program Files\7-Zip\7zFM.exe", false), AppCategory::Tools);
        assert_eq!(classify_app_category("Zen Browser", r"C:\Program Files\Zen Browser\zen.exe", false), AppCategory::Apps);

        let sys_only = filter_and_sort_search(&deduped, "", AppCategory::System, false, None);
        assert_eq!(sys_only.len(), 1);
        assert_eq!(sys_only[0].name, "About Windows (winver)");

        let letter_z = filter_and_sort_search(&deduped, "", AppCategory::All, true, Some('Z'));
        assert_eq!(letter_z.len(), 1);
        assert_eq!(letter_z[0].name, "Zen Browser");

        // Math prefix bypasses category/letter filter
        let math = filter_and_sort_search(&deduped, "=2+3", AppCategory::System, true, Some('Z'));
        assert_eq!(math[0].name, "= 5");

        let letters = available_letters(&deduped);
        assert_eq!(letters, vec!['#', 'A', 'Z']);
    }
}
