#![allow(dead_code, non_snake_case)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use crate::sys::{BtItem, NetItem, WlanAvailNetList, WlanConnAttr, WlanConnectionParameters, WlanInterfaceInfoList, WlanDeleteProfile, WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList, WlanOpenHandle, WlanQueryInterface, WlanScan, WlanSetProfile, WlanCloseHandle, WlanConnect};
use crate::win32::{wide, *};

// ---------------------------------------------------------------------------
// Wi-Fi self-healing client handle (open per-use, closed immediately)
// ---------------------------------------------------------------------------

fn wifi_open_handle() -> Option<Handle> {
    unsafe {
        let mut neg: u32 = 0;
        let mut ch: Handle = null_mut();
        if WlanOpenHandle(2, null_mut(), &mut neg, &mut ch) == 0 && !ch.is_null() {
            Some(ch)
        } else {
            None
        }
    }
}

fn wifi_close_handle(h: Handle) {
    unsafe {
        let _ = WlanCloseHandle(h, null_mut());
    }
}

pub fn wifi_refresh() -> (bool, String, u32, Vec<NetItem>) {
    let h = match wifi_open_handle() {
        Some(h) => h,
        None => return (false, String::new(), 0, Vec::new()),
    };
    let result = unsafe {
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        let mut connected = false;
        let mut cur_ssid = String::new();
        let mut cur_sig = 0u32;
        let mut nets = Vec::new();

        if WlanEnumInterfaces(h, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let n = (*if_list).num_items as usize;
            if n > 0 {
                let info = &(*if_list).items[0];
                let guid = info.guid;

                let mut dsz = 0u32;
                let mut p_conn: *mut c_void = null_mut();
                if WlanQueryInterface(h, &guid, 7, null_mut(), &mut dsz, &mut p_conn, null_mut()) == 0 && !p_conn.is_null() {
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
                if WlanGetAvailableNetworkList(h, &guid, 2, null_mut(), &mut nl) == 0 && !nl.is_null() {
                    let items = std::slice::from_raw_parts((*nl).items.as_ptr(), (*nl).num_items as usize);
                    let mut seen: HashMap<String, bool> = HashMap::new();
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
            WlanFreeMemory(if_list as *mut c_void);
        }
        (connected, cur_ssid, cur_sig, nets)
    };
    wifi_close_handle(h);
    result
}

pub fn wifi_scan() {
    let h = match wifi_open_handle() {
        Some(h) => h,
        None => return,
    };
    unsafe {
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        if WlanEnumInterfaces(h, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let n = (*if_list).num_items as usize;
            if n > 0 {
                let guid = (*if_list).items[0].guid;
                let _ = WlanScan(h, &guid, null(), null(), null_mut());
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
}

pub fn wifi_disconnect() -> bool {
    let h = match wifi_open_handle() {
        Some(h) => h,
        None => return false,
    };
    let mut ok = false;
    unsafe {
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        if WlanEnumInterfaces(h, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let n = (*if_list).num_items as usize;
            if n > 0 {
                let guid = (*if_list).items[0].guid;
                ok = WlanDisconnect(h, &guid, null_mut()) == 0;
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
    if !ok {
        ok = std::process::Command::new("netsh.exe")
            .args(["wlan", "disconnect"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    }
    ok
}

pub fn wifi_forget(ssid: &str, profile: &str) -> bool {
    let (connected, cur_ssid, _, _) = wifi_refresh();
    if connected && cur_ssid == ssid {
        if !wifi_disconnect() {
            return false;
        }
        thread::sleep(Duration::from_millis(500));
    }

    let h = match wifi_open_handle() {
        Some(h) => h,
        None => return false,
    };
    let mut ok = false;
    unsafe {
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        if WlanEnumInterfaces(h, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let n = (*if_list).num_items as usize;
            if n > 0 {
                let guid = (*if_list).items[0].guid;
                let pw = wide(profile);
                ok = WlanDeleteProfile(h, &guid, pw.as_ptr(), null_mut()) == 0;
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
    ok
}

pub fn wifi_toggle(enable: bool) -> bool {
    let ok = unsafe { crate::gpu::gpu_set_radio_state(1, if enable { 1 } else { 0 }) != 0 };
    if ok {
        thread::sleep(Duration::from_millis(550));
    }
    ok
}

pub fn wifi_connect_saved(profile: &str) -> bool {
    let h = match wifi_open_handle() {
        Some(h) => h,
        None => return false,
    };
    let mut ok = false;
    unsafe {
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        if WlanEnumInterfaces(h, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let n = (*if_list).num_items as usize;
            if n > 0 {
                let guid = (*if_list).items[0].guid;
                let pw = wide(profile);
                let cp = WlanConnectionParameters {
                    wlan_connection_mode: 0,
                    str_profile: pw.as_ptr(),
                    p_dot11_ssid: null(),
                    p_desired_bssid_list: null(),
                    dot11_bss_type: 1,
                    dw_flags: 0,
                };
                ok = WlanConnect(h, &guid, &cp, null_mut()) == 0;
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
    ok
}

pub fn wifi_connect_new(ssid: &str, passphrase: &str, auth_alg: u32, cipher_alg: u32) -> bool {
    let xml = crate::sys::build_wlan_profile_xml(ssid, passphrase, auth_alg, cipher_alg);
    let h = match wifi_open_handle() {
        Some(h) => h,
        None => return false,
    };
    let mut ok = false;
    unsafe {
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        if WlanEnumInterfaces(h, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let n = (*if_list).num_items as usize;
            if n > 0 {
                let guid = (*if_list).items[0].guid;
                let xw = wide(&xml);
                let mut reason = 0u32;
                let rc = WlanSetProfile(h, &guid, 0, xw.as_ptr(), null(), 1, null_mut(), &mut reason);
                let set_ok = rc == 0;
                if set_ok {
                    let pw = wide(ssid);
                    let cp = WlanConnectionParameters {
                        wlan_connection_mode: 0,
                        str_profile: pw.as_ptr(),
                        p_dot11_ssid: null(),
                        p_desired_bssid_list: null(),
                        dot11_bss_type: 1,
                        dw_flags: 0,
                    };
                    ok = WlanConnect(h, &guid, &cp, null_mut()) == 0;
                }
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
    if !ok && auth_alg != 7 {
        let xml2 = crate::sys::build_wlan_profile_xml(ssid, passphrase, 7, 4);
        let h2 = match wifi_open_handle() {
            Some(h) => h,
            None => return false,
        };
        unsafe {
            let mut if_list: *mut WlanInterfaceInfoList = null_mut();
            if WlanEnumInterfaces(h2, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
                let n = (*if_list).num_items as usize;
                if n > 0 {
                    let guid = (*if_list).items[0].guid;
                    let xw2 = wide(&xml2);
                    let mut reason2 = 0u32;
                    let _ = WlanSetProfile(h2, &guid, 0, xw2.as_ptr(), null(), 1, null_mut(), &mut reason2);
                }
                WlanFreeMemory(if_list as *mut c_void);
            }
        }
        wifi_close_handle(h2);
    }
    ok
}

// ---------------------------------------------------------------------------
// Bluetooth operations
// ---------------------------------------------------------------------------

pub fn bt_query_devices(include_unpaired: bool) -> (Vec<BtItem>, Vec<BtItem>) {
    crate::sys::query_bt_all_internal(include_unpaired)
}

pub fn bt_toggle(enable: bool) -> bool {
    let ok = unsafe { crate::gpu::gpu_set_radio_state(3, if enable { 1 } else { 0 }) != 0 };
    if ok {
        thread::sleep(Duration::from_millis(550));
    }
    ok
}

pub fn bt_pair(dev_id: &str) -> bool {
    let w = wide(dev_id);
    let rc = unsafe { crate::gpu::gpu_bt_pair_device(w.as_ptr()) };
    rc == 0
}

pub fn bt_forget(addr: u64) -> bool {
    unsafe { BluetoothRemoveDevice(&addr as *const u64) == 0 }
}

pub fn bt_toggle_device(addr: u64, connect: bool) -> bool {
    let rc = unsafe { crate::gpu::gpu_bt_set_connected(addr, if connect { 1 } else { 0 }) };
    rc == 0
}

// ---------------------------------------------------------------------------
// Radio state snapshot (for UI)
// ---------------------------------------------------------------------------

pub fn snapshot() -> (bool, bool, String, u32, Vec<NetItem>, Vec<BtItem>, Vec<BtItem>) {
    let (wr_opt, br_opt) = crate::sys::query_radio_states();
    let (wc, ssid, sig, nets) = wifi_refresh();
    let (bts, nearby) = bt_query_devices(true);
    (
        wr_opt.unwrap_or(wc || !nets.is_empty()),
        br_opt.unwrap_or(bts.iter().any(|d| d.connected)),
        ssid,
        sig,
        nets,
        bts,
        nearby,
    )
}

// ---------------------------------------------------------------------------
// 2-tap confirm state machine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum ForgetKind {
    Wifi { ssid: String, profile: String },
    Bt { addr: u64, name: String },
}

static RADIO_FORGET_PENDING: AtomicBool = AtomicBool::new(false);
static RADIO_FORGET_KIND: Mutex<Option<ForgetKind>> = Mutex::new(None);

pub fn forget_begin(kind: ForgetKind) {
    RADIO_FORGET_PENDING.store(true, Ordering::Relaxed);
    *RADIO_FORGET_KIND.lock().unwrap() = Some(kind);
}

pub fn forget_confirm() -> bool {
    if !RADIO_FORGET_PENDING.load(Ordering::Relaxed) {
        return false;
    }
    let kind = RADIO_FORGET_KIND.lock().unwrap().take();
    RADIO_FORGET_PENDING.store(false, Ordering::Relaxed);
    match kind {
        Some(ForgetKind::Wifi { ssid, profile }) => wifi_forget(&ssid, &profile),
        Some(ForgetKind::Bt { addr, .. }) => bt_forget(addr),
        None => false,
    }
}

pub fn forget_cancel() {
    RADIO_FORGET_PENDING.store(false, Ordering::Relaxed);
    *RADIO_FORGET_KIND.lock().unwrap() = None;
}

pub fn is_forget_pending() -> bool {
    RADIO_FORGET_PENDING.load(Ordering::Relaxed)
}
