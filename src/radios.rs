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
    let prof = if profile.trim().is_empty() { ssid.trim() } else { profile.trim() };
    if prof.is_empty() {
        return false;
    }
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
                let pw = wide(prof);
                ok = WlanDeleteProfile(h, &guid, pw.as_ptr(), null_mut()) == 0;
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
    if !ok {
        // Fallback: hidden netsh profile delete if WlanDeleteProfile failed.
        ok = std::process::Command::new("netsh")
            .args(["wlan", "delete", "profile", &format!("name={}", prof)])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    }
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
    if profile.trim().is_empty() {
        return false;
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
                let cp = WlanConnectionParameters {
                    wlan_connection_mode: 0,
                    str_profile: pw.as_ptr(),
                    p_dot11_ssid: null(),
                    p_desired_bssid_list: null(),
                    dot11_bss_type: 1,
                    dw_flags: 0,
                };
                let rc = WlanConnect(h, &guid, &cp, null_mut());
                if rc == 0 {
                    ok = true;
                } else {
                    // Transient ERROR_INVALID_STATE / switching AP: disconnect briefly and retry once.
                    let _ = WlanDisconnect(h, &guid, null_mut());
                    thread::sleep(Duration::from_millis(120));
                    ok = WlanConnect(h, &guid, &cp, null_mut()) == 0;
                }
            }
            WlanFreeMemory(if_list as *mut c_void);
        }
    }
    wifi_close_handle(h);
    if !ok {
        // Fallback: hidden netsh connect (never delete the profile!).
        ok = std::process::Command::new("netsh")
            .args(["wlan", "connect", &format!("name={}", profile)])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    }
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
                if rc == 0 {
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
                    if WlanSetProfile(h2, &guid, 0, xw2.as_ptr(), null(), 1, null_mut(), &mut reason2) == 0 {
                        let pw = wide(ssid);
                        let cp = WlanConnectionParameters {
                            wlan_connection_mode: 0,
                            str_profile: pw.as_ptr(),
                            p_dot11_ssid: null(),
                            p_desired_bssid_list: null(),
                            dot11_bss_type: 1,
                            dw_flags: 0,
                        };
                        ok = WlanConnect(h2, &guid, &cp, null_mut()) == 0;
                    }
                }
                WlanFreeMemory(if_list as *mut c_void);
            }
        }
        wifi_close_handle(h2);
    }
    if !ok && !ssid.trim().is_empty() {
        ok = std::process::Command::new("netsh")
            .args(["wlan", "connect", &format!("name={}", ssid)])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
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

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum BtForgetResult {
    Removed,
    NeedsSettings,
    Failed,
}

/// Pure parser for `pnputil /enum-devices` output: returns ONLY Instance IDs
/// containing the exact 12-hex-character Bluetooth address (e.g. `E461F42C1E55`).
pub fn extract_pnp_ids_for_bt_addr(enum_output: &str, addr: u64) -> Vec<String> {
    if addr == 0 {
        return Vec::new();
    }
    let hex = format!("{:012X}", addr & 0xFFFF_FFFF_FFFF);
    let mut ids = Vec::new();
    for line in enum_output.lines() {
        let t = line.trim();
        let rest = t
            .strip_prefix("Instance ID:")
            .or_else(|| t.strip_prefix("Instance Id:"))
            .map(str::trim);
        if let Some(id) = rest {
            if !id.is_empty() && id.to_ascii_uppercase().contains(&hex) {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// Sorts PnP Instance IDs so child service nodes (e.g. `\{0000110b-...}`) are
/// removed before parent `DEV_` nodes.
pub fn sort_pnp_ids_children_first(ids: &[String]) -> Vec<String> {
    let mut out = ids.to_vec();
    out.sort_by_key(|id| {
        let up = id.to_ascii_uppercase();
        if up.contains("\\DEV_") { 1u8 } else { 0u8 }
    });
    out
}

/// Removes stale/phantom Bluetooth PnP nodes for a single device address
/// (fixes classic Windows 11 ghost devices where `BluetoothRemoveDevice` returns
/// `ERROR_NOT_FOUND` (1168) and WinRT `UnpairAsync` returns `Failed`).
fn remove_bt_pnp_nodes_by_addr(addr: u64) -> bool {
    if addr == 0 {
        return false;
    }
    let Ok(out) = std::process::Command::new("pnputil.exe")
        .args(["/enum-devices", "/connected"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return false;
    };
    let mut ids = extract_pnp_ids_for_bt_addr(&String::from_utf8_lossy(&out.stdout), addr);
    if let Ok(out_d) = std::process::Command::new("pnputil.exe")
        .args(["/enum-devices", "/disconnected"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        for id in extract_pnp_ids_for_bt_addr(&String::from_utf8_lossy(&out_d.stdout), addr) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return false;
    }
    let ordered = sort_pnp_ids_children_first(&ids);
    let mut any_ok = false;
    for id in ordered {
        let mut args = vec!["/remove-device", id.as_str()];
        if id.to_ascii_uppercase().contains("\\DEV_") {
            args.push("/subtree");
        }
        if let Ok(rm) = std::process::Command::new("pnputil.exe")
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if rm.status.success() {
                any_ok = true;
            }
        }
    }
    any_ok
}

pub fn bt_forget_ex(addr: u64, dev_id: &str) -> BtForgetResult {
    let rc = unsafe { BluetoothRemoveDevice(&addr as *const u64) };
    if rc == 0 {
        // Also sweep any leftover phantom PnP nodes for this address so re-pairing starts clean.
        let _ = remove_bt_pnp_nodes_by_addr(addr);
        return BtForgetResult::Removed;
    }
    let effective_id = if !dev_id.trim().is_empty() {
        dev_id.trim().to_string()
    } else {
        crate::sys::format_bt_aep_id(crate::sys::local_bt_radio_addr(), addr)
    };
    if !effective_id.is_empty() {
        let wid = wide(&effective_id);
        let urc = unsafe { crate::gpu::gpu_bt_unpair_device(wid.as_ptr()) };
        if urc == 0 {
            let _ = remove_bt_pnp_nodes_by_addr(addr);
            return BtForgetResult::Removed;
        }
        if urc == 3 /* AccessDenied */ {
            if remove_bt_pnp_nodes_by_addr(addr) {
                return BtForgetResult::Removed;
            }
            return BtForgetResult::NeedsSettings;
        }
    }
    // Tier 3 fallback: remove ghost/phantom BTHENUM/BTHLE nodes directly via pnputil.
    if remove_bt_pnp_nodes_by_addr(addr) {
        return BtForgetResult::Removed;
    }
    if rc == 1168 {
        BtForgetResult::NeedsSettings
    } else {
        BtForgetResult::Failed
    }
}

pub fn bt_forget(addr: u64) -> bool {
    bt_forget_ex(addr, "") == BtForgetResult::Removed
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum BtEventHint {
    None,
    AuthFailed,
    AdapterTimeout,
}

/// Pure parser for recent `BTHUSB` System Event Log text (read-only fallback
/// diagnostics invoked ONLY when a Bluetooth connect/audio operation fails).
pub fn classify_bthusb_events(log_text: &str, addr: u64) -> BtEventHint {
    let low = log_text.to_ascii_lowercase();
    let mac = format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF
    );
    let has_auth_fail = low.contains("mutual authentication") && (addr == 0 || low.contains(&mac));
    if has_auth_fail {
        return BtEventHint::AuthFailed;
    }
    if low.contains("command sent to the adapter has timed out") || low.contains("adapter did not respond") {
        return BtEventHint::AdapterTimeout;
    }
    BtEventHint::None
}

/// Reads the last 2 minutes of `BTHUSB` events only when a connect attempt fails
/// (zero polling, zero idle CPU, read-only).
pub fn probe_recent_bthusb_hint(addr: u64) -> BtEventHint {
    let Ok(out) = std::process::Command::new("wevtutil.exe")
        .args([
            "qe",
            "System",
            "/q:*[System[Provider[@Name='BTHUSB'] and TimeCreated[timediff(@SystemTime) <= 120000]]]",
            "/c:8",
            "/f:text",
            "/rd:true",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return BtEventHint::None;
    };
    classify_bthusb_events(&String::from_utf8_lossy(&out.stdout), addr)
}

/// Pure user-facing diagnostic message for the multi-tier BT fallback backend.
pub fn bt_fallback_status_message(name: &str, hint: BtEventHint) -> String {
    match hint {
        BtEventHint::AuthFailed => format!("{} auth failed — reset headset / re-pair", name),
        BtEventHint::AdapterTimeout => format!("BT adapter timed out — retried radio for {}", name),
        BtEventHint::None => format!("{} unreachable — check power or Settings", name),
    }
}

/// Pure cooldown guard for BT audio self-recovery so repeated Refresh clicks
/// cannot hammer Bluetooth/Audio services back-to-back.
#[inline]
pub fn should_run_bt_heal(last_ms: f64, now_ms: f64, cooldown_ms: f64, has_stuck: bool) -> bool {
    if !has_stuck {
        return false;
    }
    if last_ms <= 0.0 {
        return true;
    }
    (now_ms - last_ms) >= cooldown_ms
}

/// Pure helper for clear Bluetooth connect/disconnect status messages.
pub fn format_bt_toggle_status(name: &str, connect: bool, ok: bool, is_ble: bool) -> String {
    if ok {
        if connect { format!("Connected {}", name) } else { format!("Disconnected {}", name) }
    } else if connect && is_ble {
        format!("Wake {} or move mouse — BLE reconnect", name)
    } else if connect {
        format!("Could not connect {}", name)
    } else {
        format!("Could not disconnect {}", name)
    }
}

pub fn bt_toggle_device(addr: u64, connect: bool) -> bool {
    let rc = unsafe { crate::gpu::gpu_bt_set_connected(addr, if connect { 1 } else { 0 }) };
    rc == 0
}

// ---------------------------------------------------------------------------
// Radio state snapshot (for UI) — async, rate-limited, self-healing
// ---------------------------------------------------------------------------

static NET_REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static NET_OP_GEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Clear transient pending flags (e.g. on sleep/wake resume) so radios never wedge.
pub fn reset_pending_flags() {
    NET_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    RADIO_FORGET_PENDING.store(false, Ordering::Release);
    if let Ok(mut g) = RADIO_FORGET_KIND.lock() { *g = None; }
}

/// Non-blocking refresh that posts WM_APP_NET_READY to the main window.
/// Uses an in-flight guard + drop guard so errors/panics never wedge refreshes
/// or hammer DeviceAssociationService.
pub fn spawn_snapshot_refresh(include_bt_nearby: bool) {
    if NET_REFRESH_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let gen = NET_OP_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                NET_REFRESH_IN_FLIGHT.store(false, Ordering::Release);
            }
        }
        let _guard = Guard;
        let (wr_opt, br_opt) = crate::sys::query_radio_states();
        let (wc, ssid, sig, nets) = wifi_refresh();
        let (bts, nearby) = bt_query_devices(include_bt_nearby);
        let snap = crate::sys::NetBtSnapshot {
            op_gen: gen,
            wifi_radio_on: wr_opt.unwrap_or(wc || !nets.is_empty()),
            wifi_connected: wc,
            wifi_ssid: ssid,
            wifi_sig: sig,
            wifi_nets: nets,
            bt_radio_on: br_opt.unwrap_or(bts.iter().any(|d| d.connected)),
            bt_devs: bts,
            bt_nearby: if include_bt_nearby { Some(nearby) } else { None },
            status: None,
            status_scope: crate::sys::StatusScope::Wifi,
        };
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            let bx = Box::into_raw(Box::new(snap));
            unsafe {
                if PostMessageW(mh, WM_APP_NET_READY, 0, bx as isize) == 0 {
                    drop(Box::from_raw(bx));
                }
            }
        }
    });
}

pub fn next_op_gen() -> usize {
    NET_OP_GEN.fetch_add(1, Ordering::AcqRel) + 1
}

/// Captures a fresh radio/Wi-Fi/BT snapshot on the current worker thread and
/// posts it with an explicitly scoped status message to `MAIN_HWND`.
pub fn post_radio_status_snapshot(scope: crate::sys::StatusScope, status: String, include_bt_nearby: bool) {
    let gen = next_op_gen();
    let (wr_opt, br_opt) = crate::sys::query_radio_states();
    let (wc, ssid, sig, nets) = wifi_refresh();
    let (bts, nearby) = bt_query_devices(include_bt_nearby);
    let snap = crate::sys::NetBtSnapshot {
        op_gen: gen,
        wifi_radio_on: wr_opt.unwrap_or(wc || !nets.is_empty()),
        wifi_connected: wc,
        wifi_ssid: ssid,
        wifi_sig: sig,
        wifi_nets: nets,
        bt_radio_on: br_opt.unwrap_or(bts.iter().any(|d| d.connected)),
        bt_devs: bts,
        bt_nearby: if include_bt_nearby { Some(nearby) } else { None },
        status: Some(status),
        status_scope: scope,
    };
    let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if !mh.is_null() {
        let bx = Box::into_raw(Box::new(snap));
        unsafe {
            if PostMessageW(mh, WM_APP_NET_READY, 0, bx as isize) == 0 {
                drop(Box::from_raw(bx));
            }
        }
    }
}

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
// 2-tap confirm state machine (4s window, resets on mismatch/timeout)
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum ForgetStep {
    Armed,
    Confirmed,
}

/// Pure 2-click confirmation state transition.
/// First click (or expired >4000ms, or different target key) arms `Sure?`;
/// second click on the same target within 4000ms confirms deletion.
pub fn forget_step(cur_key: Option<&str>, target_key: &str, armed_ms: f64, now_ms: f64) -> ForgetStep {
    if cur_key == Some(target_key) && (now_ms - armed_ms) >= 0.0 && (now_ms - armed_ms) <= 4000.0 {
        ForgetStep::Confirmed
    } else {
        ForgetStep::Armed
    }
}

/// Scoped transient status banners so Wi-Fi scan text never leaks into
/// Bluetooth or Control Center, with independent auto-clear timestamps.
#[derive(Default, Clone, Debug)]
pub struct ScopedStatuses {
    pub wifi: String,
    pub wifi_until_ms: f64,
    pub bt: String,
    pub bt_until_ms: f64,
    pub airplane: String,
    pub airplane_until_ms: f64,
    pub airplane_uri: String,
}

pub const STATUS_TTL_MS: f64 = 4000.0;

impl ScopedStatuses {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_wifi(&mut self, msg: impl Into<String>, now_ms: f64, ttl_ms: f64) {
        self.wifi = msg.into();
        self.wifi_until_ms = if ttl_ms > 0.0 { now_ms + ttl_ms } else { 0.0 };
    }

    pub fn set_bt(&mut self, msg: impl Into<String>, now_ms: f64, ttl_ms: f64) {
        self.bt = msg.into();
        self.bt_until_ms = if ttl_ms > 0.0 { now_ms + ttl_ms } else { 0.0 };
    }

    pub fn set_airplane(&mut self, msg: impl Into<String>, uri: impl Into<String>, now_ms: f64, ttl_ms: f64) {
        self.airplane = msg.into();
        self.airplane_uri = uri.into();
        self.airplane_until_ms = if ttl_ms > 0.0 { now_ms + ttl_ms } else { 0.0 };
    }

    pub fn wifi_text(&self, now_ms: f64) -> &str {
        if self.wifi_until_ms > 0.0 && now_ms >= self.wifi_until_ms { "" } else { &self.wifi }
    }

    pub fn bt_text(&self, now_ms: f64) -> &str {
        if self.bt_until_ms > 0.0 && now_ms >= self.bt_until_ms { "" } else { &self.bt }
    }

    pub fn airplane_text(&self, now_ms: f64) -> &str {
        if self.airplane_until_ms > 0.0 && now_ms >= self.airplane_until_ms { "" } else { &self.airplane }
    }

    pub fn airplane_link(&self, now_ms: f64) -> &str {
        if self.airplane_until_ms > 0.0 && now_ms >= self.airplane_until_ms { "" } else { &self.airplane_uri }
    }

    /// Expires any elapsed status messages. Returns true if anything changed.
    pub fn expire(&mut self, now_ms: f64) -> bool {
        let mut changed = false;
        if !self.wifi.is_empty() && self.wifi_until_ms > 0.0 && now_ms >= self.wifi_until_ms {
            self.wifi.clear();
            self.wifi_until_ms = 0.0;
            changed = true;
        }
        if !self.bt.is_empty() && self.bt_until_ms > 0.0 && now_ms >= self.bt_until_ms {
            self.bt.clear();
            self.bt_until_ms = 0.0;
            changed = true;
        }
        if !self.airplane.is_empty() && self.airplane_until_ms > 0.0 && now_ms >= self.airplane_until_ms {
            self.airplane.clear();
            self.airplane_uri.clear();
            self.airplane_until_ms = 0.0;
            changed = true;
        }
        changed
    }

    /// Clears completed/stale banners on popup close/reopen while preserving
    /// any actively pending operation message.
    pub fn clear_stale(&mut self, wifi_busy: bool, bt_busy: bool, airplane_busy: bool) {
        if !wifi_busy {
            self.wifi.clear();
            self.wifi_until_ms = 0.0;
        }
        if !bt_busy {
            self.bt.clear();
            self.bt_until_ms = 0.0;
        }
        if !airplane_busy {
            self.airplane.clear();
            self.airplane_uri.clear();
            self.airplane_until_ms = 0.0;
        }
    }
}

/// Pure Airplane denial classifier returning (short_status_msg, settings_uri).
/// Never maps bare PowerShell exit code `1` to `DeniedByUser` (PowerShell `-File`
/// parameter errors also exit `1`!). Only an explicit `RequestAccessAsync`
/// `DeniedByUser` maps to Radio Privacy; all OS/SetState/helper errors surface
/// the real reason category and route to `ms-settings:network-airplanemode`.
pub fn classify_airplane_denial(_rc: u32, detail: &str) -> (&'static str, &'static str) {
    let d = detail.trim().to_ascii_lowercase();
    if d == "deniedbyuser" || d.starts_with("access:deniedbyuser") {
        ("Airplane access denied — open Radio Privacy", "ms-settings:privacy-radios")
    } else if d.starts_with("setstate:") && d.contains("deniedbyuser") {
        ("Windows blocked Airplane set — open Settings", "ms-settings:network-airplanemode")
    } else if d.contains("deniedbysystem") {
        ("Airplane blocked by system — open Settings", "ms-settings:network-airplanemode")
    } else if d.contains("unspecified") {
        ("Radio access unspecified — open Settings", "ms-settings:network-airplanemode")
    } else if d.contains("rmsvc") {
        ("Radio service unavailable — open Settings", "ms-settings:network-airplanemode")
    } else if d.contains("noradio") {
        ("No toggleable radios found", "ms-settings:network-airplanemode")
    } else if d.contains("timeout") {
        ("Airplane switch timed out — open Settings", "ms-settings:network-airplanemode")
    } else {
        ("Airplane switch failed — open Settings", "ms-settings:network-airplanemode")
    }
}

/// Formats a concise user-facing Airplane failure message including the real OS
/// reason detail when available, clipped to fit the Control Center banner cleanly.
pub fn format_airplane_failure(rc: u32, detail: &str) -> (String, &'static str) {
    let (base, uri) = classify_airplane_denial(rc, detail);
    let trimmed = detail.trim();
    let d_low = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || d_low == "deniedbyuser"
        || d_low.starts_with("access:deniedbyuser")
        || d_low == "noradio"
        || d_low == "timeout"
        || d_low.contains("rmsvc")
    {
        return (base.to_string(), uri);
    }
    let short: String = trimmed.chars().take(34).collect();
    if d_low.starts_with("setstate:") || d_low.starts_with("access:") {
        (format!("Airplane blocked ({})", short), "ms-settings:network-airplanemode")
    } else {
        (format!("Airplane failed ({})", short), uri)
    }
}

#[derive(Clone, Debug)]
pub enum ForgetKind {
    Wifi { ssid: String, profile: String },
    Bt { addr: u64, name: String },
}

static RADIO_FORGET_PENDING: AtomicBool = AtomicBool::new(false);
static RADIO_FORGET_KIND: Mutex<Option<ForgetKind>> = Mutex::new(None);

/// RAII guard ensuring RADIO_FORGET_PENDING clears on every exit/panic path.
pub struct ForgetPendingGuard;

impl ForgetPendingGuard {
    pub fn acquire() -> Option<Self> {
        if RADIO_FORGET_PENDING.swap(true, Ordering::AcqRel) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for ForgetPendingGuard {
    fn drop(&mut self) {
        RADIO_FORGET_PENDING.store(false, Ordering::Release);
        if let Ok(mut g) = RADIO_FORGET_KIND.lock() {
            *g = None;
        }
    }
}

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

// ---------------------------------------------------------------------------
// Airplane Mode via WinRT Windows.Devices.Radios.Radio
//   RequestAccessAsync -> GetRadiosAsync -> SetStateAsync
//   The real projected WinRT API is invoked through a hidden, non-admin
//   powershell.exe helper (CREATE_NO_WINDOW). No raw COM/vtables, no GUID
//   guesses, no SDK headers, no HKLM/admin writes.
// ---------------------------------------------------------------------------

// Projected WinRT Radio API invoked through a hidden, non-admin PowerShell
// helper (`-MTA`, integer `$Enable` 0/1 so `-File` binding never throws
// ParameterArgumentTransformationError). Prints `cw cb wf bf` to stdout on rc 0.
const PS_AIRPLANE: &str = r#"
param([int]$Enable=0,[int]$PriorWifi=-1,[int]$PriorBt=-1)
$ErrorActionPreference = 'Stop'
try {
    Add-Type -AssemblyName System.Runtime.WindowsRuntime
    $R = [Windows.Devices.Radios.Radio, Windows.Devices.Radios, ContentType = WindowsRuntime]
    $S = [Windows.Devices.Radios.RadioState]
    $A = [Windows.Devices.Radios.RadioAccessStatus]
    $il = [System.Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]]
    $wantOn = ($Enable -eq 0)

    function Await($op, $resultType) {
        $method = [System.WindowsRuntimeSystemExtensions].GetMethods() |
            Where-Object { $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } |
            Select-Object -First 1
        $g = $method.MakeGenericMethod($resultType)
        $task = $g.Invoke($null, @($op))
        $task.Wait(15000) | Out-Null
        if (-not $task.IsCompleted) { Write-Output "DETAIL:timeout"; exit 2 }
        if ($task.IsFaulted) { Write-Output ("DETAIL:" + ($task.Exception.Message -replace '\s+',' ')); exit 2 }
        $task.Result
    }

    # 1) RequestAccessAsync -> RadioAccessStatus
    $access = Await ($R::RequestAccessAsync()) $A
    if ($access -ne $A::Allowed) { Write-Output ("DETAIL:access:" + $access.ToString()); exit 10 }

    # 2) GetRadiosAsync -> snapshot current Wi-Fi/Bluetooth states
    $rads = Await ($R::GetRadiosAsync()) $il
    $cw = -1; $cb = -1; $found = 0
    foreach ($r in $rads) {
        $k = [int]$r.Kind
        if ($k -ne 1 -and $k -ne 3) { continue }
        $found++
        $on = ($r.State -eq $S::On)
        if ($k -eq 1) { $cw = if ($on) { 1 } else { 0 } } else { $cb = if ($on) { 1 } else { 0 } }
    }
    if ($found -eq 0) { Write-Output "DETAIL:NoRadio"; exit 12 }

    # 3) Await SetStateAsync for each present radio and surface real RadioAccessStatus if blocked
    foreach ($r in $rads) {
        $k = [int]$r.Kind
        if ($k -ne 1 -and $k -ne 3) { continue }
        $d = if (-not $wantOn) { $S::Off } elseif ($k -eq 1) { if ($PriorWifi -eq 1) { $S::On } else { $S::Off } } else { if ($PriorBt -eq 1) { $S::On } else { $S::Off } }
        $st = Await ($r.SetStateAsync($d)) $A
        if ($st -ne $A::Allowed) { Write-Output ("DETAIL:setstate:${k}:${st}"); exit 11 }
    }

    # 4) Poll readback until every present radio reaches its desired state (~8s timeout)
    $start = Get-Date
    while (((Get-Date) - $start).TotalMilliseconds -lt 8000) {
        Start-Sleep -Milliseconds 250
        $rads2 = Await ($R::GetRadiosAsync()) $il
        $allMatch = $true
        foreach ($r in $rads2) {
            $k = [int]$r.Kind
            if ($k -ne 1 -and $k -ne 3) { continue }
            $desiredOn = if (-not $wantOn) { $false } elseif ($k -eq 1) { $PriorWifi -eq 1 } else { $PriorBt -eq 1 }
            if (($r.State -eq $S::On) -ne $desiredOn) { $allMatch = $false; break }
        }
        if ($allMatch) { break }
    }

    # 5) Final readback
    $rads3 = Await ($R::GetRadiosAsync()) $il
    $wf = 0; $bf = 0
    foreach ($r in $rads3) {
        $k = [int]$r.Kind
        if ($k -eq 1 -and $r.State -eq $S::On) { $wf = 1 }
        elseif ($k -eq 3 -and $r.State -eq $S::On) { $bf = 1 }
    }
    "$cw $cb $wf $bf"
} catch {
    $msg = ($_.Exception.Message -replace '\s+',' ').Trim()
    if (-not $msg) { $msg = "exception" }
    Write-Output ("DETAIL:" + $msg)
    exit 2
}
"#;

fn opt_i32(v: i32) -> Option<bool> { match v { -1 => None, 0 => Some(false), _ => Some(true) } }
fn arg_opt(o: Option<bool>) -> i32 { match o { None => -1, Some(false) => 0, Some(true) => 1 } }

/// Runs the PowerShell airplane-mode helper and returns
/// (rc, cur_wifi, cur_bt, wifi_final, bt_final, detail).
fn run_airplane_ps(enable: bool, prior_wifi: i32, prior_bt: i32) -> (u32, i32, i32, i32, i32, String) {
    let tmp = std::env::temp_dir().join(format!("caelestia_airplane_{}.ps1", std::process::id()));
    if std::fs::write(&tmp, PS_AIRPLANE).is_err() {
        return (2, -1, -1, 0, 0, "tmp_write".into());
    }
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.arg("-NoProfile")
       .arg("-NonInteractive")
       .arg("-MTA")
       .arg("-WindowStyle")
       .arg("Hidden")
       .arg("-File")
       .arg(&tmp)
       .arg(if enable { "1" } else { "0" })
       .arg(prior_wifi.to_string())
       .arg(prior_bt.to_string());
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output();
    let _ = std::fs::remove_file(&tmp);
    let out = match out { Ok(o) => o, Err(e) => return (2, -1, -1, 0, 0, e.to_string()) };
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        let detail = stdout.lines()
            .find_map(|l| l.strip_prefix("DETAIL:"))
            .unwrap_or_else(|| stderr.lines().next().unwrap_or("unknown"))
            .trim()
            .to_string();
        let rc = out.status.code().unwrap_or(2) as u32;
        return (rc, -1, -1, 0, 0, detail);
    }
    let mut p = stdout.split_whitespace();
    let cw = p.next().and_then(|x| x.parse::<i32>().ok()).unwrap_or(-1);
    let cb = p.next().and_then(|x| x.parse::<i32>().ok()).unwrap_or(-1);
    let wf = p.next().and_then(|x| x.parse::<i32>().ok()).unwrap_or(0);
    let bf = p.next().and_then(|x| x.parse::<i32>().ok()).unwrap_or(0);
    (0, cw, cb, wf, bf, String::new())
}

/// Returns (rc, wifi_final, bt_final, detail): rc 0 = switched OK, 1 = access denied,
/// 2 = failed. Runs the WinRT Radio API via a hidden, non-admin PowerShell
/// helper (CREATE_NO_WINDOW); no raw COM/vtables, no HKLM writes.
pub fn airplane_set(enable: bool) -> (u32, bool, bool, String) {
    if enable {
        let (rc, cw, cb, wf, bf, detail) = run_airplane_ps(true, -1, -1);
        if rc == 0 {
            let mut g = AIRPLANE_PRIOR.lock().unwrap();
            if g.0.is_none() { g.0 = opt_i32(cw); }
            if g.1.is_none() { g.1 = opt_i32(cb); }
        } else {
            let mut g = AIRPLANE_PRIOR.lock().unwrap();
            *g = (None, None);
        }
        (rc, opt_i32(wf).unwrap_or(false), opt_i32(bf).unwrap_or(false), detail)
    } else {
        let (pw, pb) = {
            let g = AIRPLANE_PRIOR.lock().unwrap();
            (arg_opt(g.0), arg_opt(g.1))
        };
        let (rc, _cw, _cb, wf, bf, detail) = run_airplane_ps(false, pw, pb);
        let mut g = AIRPLANE_PRIOR.lock().unwrap();
        *g = (None, None);
        (rc, opt_i32(wf).unwrap_or(false), opt_i32(bf).unwrap_or(false), detail)
    }
}

static AIRPLANE_PRIOR: Mutex<(Option<bool>, Option<bool>)> = Mutex::new((None, None));

/// Last observed (Wi-Fi, BT) on/off states before airplane mode was turned on.
pub fn airplane_prior() -> (Option<bool>, Option<bool>) {
    *AIRPLANE_PRIOR.lock().unwrap()
}

#[cfg(test)]
mod tests {
    use super::{classify_airplane_denial, forget_step, format_airplane_failure, ForgetPendingGuard, ForgetStep, ScopedStatuses};

    #[test]
    fn forget_two_step_confirm_tests() {
        // First click arms
        assert_eq!(forget_step(None, "wifi:Home", 0.0, 1000.0), ForgetStep::Armed);
        // Second click on same key within 4s confirms
        assert_eq!(forget_step(Some("wifi:Home"), "wifi:Home", 1000.0, 2500.0), ForgetStep::Confirmed);
        // Click after 4s expiry resets to Armed (no accidental deletion)
        assert_eq!(forget_step(Some("wifi:Home"), "wifi:Home", 1000.0, 5500.0), ForgetStep::Armed);
        // Clicking a different network/device resets to Armed on the new item
        assert_eq!(forget_step(Some("wifi:Home"), "wifi:Work", 1000.0, 1500.0), ForgetStep::Armed);
        // Guard acquires once, rejects concurrent forget, and clears on drop
        {
            let g1 = ForgetPendingGuard::acquire();
            assert!(g1.is_some());
            assert!(ForgetPendingGuard::acquire().is_none());
        }
        assert!(ForgetPendingGuard::acquire().is_some());
    }

    #[test]
    fn scoped_statuses_isolation_and_expiry_tests() {
        let mut s = ScopedStatuses::new();
        s.set_wifi("Scanning networks...", 1000.0, 4000.0);
        // Wi-Fi scan status MUST NOT leak to Bluetooth or Control Center
        assert_eq!(s.wifi_text(1500.0), "Scanning networks...");
        assert_eq!(s.bt_text(1500.0), "");
        assert_eq!(s.airplane_text(1500.0), "");

        s.set_bt("Pairing Toad One...", 1200.0, 4000.0);
        s.set_airplane("Airplane blocked", "ms-settings:network-airplanemode", 2000.0, 3500.0);
        assert_eq!(s.wifi_text(5000.0), "");
        assert_eq!(s.bt_text(5000.0), "Pairing Toad One...");
        assert_eq!(s.airplane_text(5000.0), "Airplane blocked");

        assert!(s.expire(5600.0));
        assert_eq!(s.bt_text(5600.0), "");
        assert_eq!(s.airplane_text(5600.0), "");
        assert_eq!(s.airplane_link(5600.0), "");

        s.set_wifi("Scan done", 6000.0, 4000.0);
        s.set_bt("Discovering...", 6000.0, 4000.0);
        s.clear_stale(false, true, false);
        assert_eq!(s.wifi_text(6100.0), "");
        assert_eq!(s.bt_text(6100.0), "Discovering...");
    }

    #[test]
    fn bt_toggle_status_messages_tests() {
        assert_eq!(super::format_bt_toggle_status("JBL TUNE510BT", true, true, false), "Connected JBL TUNE510BT");
        assert_eq!(super::format_bt_toggle_status("JBL TUNE510BT", false, true, false), "Disconnected JBL TUNE510BT");
        assert!(super::format_bt_toggle_status("Toad One", true, false, true).contains("Wake Toad One"));
        assert_eq!(super::format_bt_toggle_status("JBL TUNE510BT", true, false, false), "Could not connect JBL TUNE510BT");
        // Cooldown guard for BT audio self-heal
        assert!(!super::should_run_bt_heal(0.0, 1000.0, 20_000.0, false));
        assert!(super::should_run_bt_heal(0.0, 1000.0, 20_000.0, true));
        assert!(!super::should_run_bt_heal(1000.0, 15_000.0, 20_000.0, true));
        assert!(super::should_run_bt_heal(1000.0, 21_500.0, 20_000.0, true));

        // Exact BT address matching in pnputil output (never touches other devices)
        let sample = "\
Instance ID:                BTHENUM\\{0000110e-0000-1000-8000-00805f9b34fb}\\8&1caa&0&E461F42C1E55_C00000000\n\
Instance ID:                BTHENUM\\DEV_D7E0413759AA\\8&1caa&0&0000\n\
Instance ID:                BTHENUM\\{0000110b-0000-1000-8000-00805f9b34fb}\\8&1caa&0&e461f42c1e55_C00000000\n";
        let ids = super::extract_pnp_ids_for_bt_addr(sample, 0xE461F42C1E55);
        assert_eq!(ids.len(), 2);
        assert!(ids.iter().all(|s| s.to_ascii_uppercase().contains("E461F42C1E55")));

        // Children-first PnP removal ordering & AEP ID formatting
        let unordered = vec![
            "BTHENUM\\DEV_E461F42C1E55\\8&1caa&0&BLUETOOTHDEVICE_E461F42C1E55".to_string(),
            "BTHENUM\\{0000110b-0000-1000-8000-00805f9b34fb}\\8&1caa&0&E461F42C1E55".to_string(),
        ];
        let ordered = super::sort_pnp_ids_children_first(&unordered);
        assert!(ordered[0].contains("0000110b"));
        assert!(ordered[1].contains("\\DEV_"));
        assert_eq!(
            crate::sys::format_bt_aep_id(0xFCF8AE388DE3, 0xE461F42C1E55),
            "Bluetooth#Bluetoothfc:f8:ae:38:8d:e3-e4:61:f4:2c:1e:55"
        );
        assert_eq!(crate::sys::format_bt_aep_id(0, 0xE461F42C1E55), "");

        // BTHUSB fallback diagnostic classifier
        let auth_log = "Description:\nThe mutual authentication between the local Bluetooth adapter and a device with Bluetooth adapter address (e4:61:f4:2c:1e:55) failed.\n";
        assert_eq!(super::classify_bthusb_events(auth_log, 0xE461F42C1E55), super::BtEventHint::AuthFailed);
        assert_eq!(super::classify_bthusb_events(auth_log, 0x112233445566), super::BtEventHint::None);
        let to_log = "Description:\nA command sent to the adapter has timed out. The adapter did not respond.\n";
        assert_eq!(super::classify_bthusb_events(to_log, 0xE461F42C1E55), super::BtEventHint::AdapterTimeout);
        assert!(super::bt_fallback_status_message("JBL TUNE510BT", super::BtEventHint::AuthFailed).contains("auth failed"));
    }

    #[test]
    fn airplane_denial_classification_tests() {
        let (m1, u1) = classify_airplane_denial(10, "access:DeniedByUser");
        assert!(m1.contains("Privacy") || m1.contains("denied"));
        assert_eq!(u1, "ms-settings:privacy-radios");
        // Bare rc==1 (e.g. PowerShell param binding error) must NOT blame Radio Privacy
        let (mp, up) = classify_airplane_denial(1, "Cannot process argument transformation");
        assert!(!mp.to_ascii_lowercase().contains("privacy"));
        assert_eq!(up, "ms-settings:network-airplanemode");
        // SetStateAsync denial routes to Airplane Mode settings, not Radio Privacy
        let (ms, us) = format_airplane_failure(11, "setstate:1:DeniedByUser");
        assert!(ms.contains("setstate:1:DeniedByUser"));
        assert_eq!(us, "ms-settings:network-airplanemode");
        let (m2, u2) = classify_airplane_denial(2, "DeniedBySystem");
        assert!(m2.contains("system"));
        assert_eq!(u2, "ms-settings:network-airplanemode");
        let (_m3, u3) = classify_airplane_denial(2, "RmSvc stopped");
        assert_eq!(u3, "ms-settings:network-airplanemode");
    }
}
