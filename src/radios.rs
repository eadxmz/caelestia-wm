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
    if !ok && !profile.trim().is_empty() {
        // Fallback: hidden netsh profile delete if WlanDeleteProfile failed.
        ok = std::process::Command::new("netsh")
            .args(["wlan", "delete", "profile", &format!("name={}", profile)])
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
    if !ok && !profile.trim().is_empty() {
        // Fallback: hidden netsh profile delete if WlanDeleteProfile failed.
        ok = std::process::Command::new("netsh")
            .args(["wlan", "delete", "profile", &format!("name={}", profile)])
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

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum BtForgetResult {
    Removed,
    NeedsSettings,
    Failed,
}

pub fn bt_forget_ex(addr: u64) -> BtForgetResult {
    let rc = unsafe { BluetoothRemoveDevice(&addr as *const u64) };
    if rc == 0 {
        BtForgetResult::Removed
    } else if rc == 1168 /* ERROR_NOT_FOUND — common for BLE-only devices */ {
        BtForgetResult::NeedsSettings
    } else {
        BtForgetResult::Failed
    }
}

pub fn bt_forget(addr: u64) -> bool {
    bt_forget_ex(addr) == BtForgetResult::Removed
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

/// Pure Airplane denial classifier returning (short_status_msg, settings_uri).
pub fn classify_airplane_denial(rc: u32, detail: &str) -> (&'static str, &'static str) {
    let d = detail.to_ascii_lowercase();
    if rc == 1 || d.contains("deniedbyuser") {
        ("Airplane access denied — click to open Radio Privacy", "ms-settings:privacy-radios")
    } else if d.contains("deniedbysystem") {
        ("Airplane blocked by system — click to open Settings", "ms-settings:network-airplanemode")
    } else if d.contains("rmsvc") {
        ("Radio service unavailable — click to open Settings", "ms-settings:network-airplanemode")
    } else if d.contains("noradio") {
        ("No toggleable radios found", "ms-settings:network-airplanemode")
    } else {
        ("Airplane Mode switch failed — click to open Settings", "ms-settings:network-airplanemode")
    }
}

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

// ---------------------------------------------------------------------------
// Airplane Mode via WinRT Windows.Devices.Radios.Radio
//   RequestAccessAsync -> GetRadiosAsync -> SetStateAsync
//   The real projected WinRT API is invoked through a hidden, non-admin
//   powershell.exe helper (CREATE_NO_WINDOW). No raw COM/vtables, no GUID
//   guesses, no SDK headers, no HKLM/admin writes.
// ---------------------------------------------------------------------------

// Projected WinRT Radio API invoked through a hidden, non-admin PowerShell
// helper. Prints `rc curWifi curBt wifiFinal btFinal` to stdout where rc is
// the process exit code (0=ok, 1=access denied, 2=failed). curWifi/curBt are
// -1 (radio absent), 0 (Off), 1 (On); wifiFinal/btFinal are 0/1.
const PS_AIRPLANE: &str = r#"
param([bool]$Enable,[int]$PriorWifi=-1,[int]$PriorBt=-1)
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$R = [Windows.Devices.Radios.Radio, Windows.Devices.Radios, ContentType = WindowsRuntime]
$S = [Windows.Devices.Radios.RadioState]
$A = [Windows.Devices.Radios.RadioAccessStatus]
$il = [System.Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]]

function Await($op, $resultType) {
    $method = [System.WindowsRuntimeSystemExtensions].GetMethods() |
        Where-Object { $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } |
        Select-Object -First 1
    $g = $method.MakeGenericMethod($resultType)
    $task = $g.Invoke($null, @($op))
    $task.Wait(30000) | Out-Null
    if (-not $task.IsCompleted) { Write-Output "DETAIL:timeout"; exit 2 }
    if ($task.IsFaulted) { Write-Output ("DETAIL:" + ($task.Exception.Message -replace '\s+',' ')); exit 2 }
    $task.Result
}

function StateOf($rads, $kind) {
    foreach ($r in $rads) { if ([int]$r.Kind -eq $kind) { return $r.State } }
    return $null
}

# 1) RequestAccessAsync -> RadioAccessStatus
$acc = $R::RequestAccessAsync()
$access = Await $acc $A
if ($access -ne $A::Allowed) { Write-Output ("DETAIL:" + $access.ToString()); exit 1 }

# 2) GetRadiosAsync -> snapshot current Wi-Fi/Bluetooth states
$ro = $R::GetRadiosAsync()
$rads = Await $ro $il
$cw = -1; $cb = -1
foreach ($r in $rads) {
    $k = [int]$r.Kind
    if ($k -ne 1 -and $k -ne 3) { continue } # 1=Wi-Fi, 3=Bluetooth
    $on = ($r.State -eq $S::On)
    if ($k -eq 1) { $cw = if ($on) { 1 } else { 0 } } else { $cb = if ($on) { 1 } else { 0 } }
}

# 3) Fire SetStateAsync for each present radio (keep ops alive so they are not cancelled)
$ops = New-Object System.Collections.Generic.List[object]
foreach ($r in $rads) {
    $k = [int]$r.Kind
    if ($k -ne 1 -and $k -ne 3) { continue }
    $d = if ($Enable) { $S::Off } elseif ($k -eq 1) { if ($PriorWifi -eq 1) { $S::On } else { $S::Off } } else { if ($PriorBt -eq 1) { $S::On } else { $S::Off } }
    $ops.Add($r.SetStateAsync($d)) | Out-Null
}

# 4) Poll the readback until every present radio reaches its desired state (~10s timeout)
$start = Get-Date
$allMatch = $false
while (((Get-Date) - $start).TotalMilliseconds -lt 10000) {
    Start-Sleep -Milliseconds 250
    $ro2 = $R::GetRadiosAsync()
    $rads2 = Await $ro2 $il
    $allMatch = $true
    foreach ($r in $rads2) {
        $k = [int]$r.Kind
        if ($k -ne 1 -and $k -ne 3) { continue }
        $desiredOn = if ($Enable) { $false } elseif ($k -eq 1) { $PriorWifi -eq 1 } else { $PriorBt -eq 1 }
        if (($r.State -eq $S::On) -ne $desiredOn) { $allMatch = $false; break }
    }
    if ($allMatch) { break }
}

# 5) Final readback: report verified on/off states of the Wi-Fi and Bluetooth radios
$ro3 = $R::GetRadiosAsync()
$rads3 = Await $ro3 $il
$wf = 0; $bf = 0
foreach ($r in $rads3) {
    $k = [int]$r.Kind
    if ($k -ne 1 -and $k -ne 3) { continue }
    if ($k -eq 1) { if ($r.State -eq $S::On) { $wf = 1 } }
    else { if ($r.State -eq $S::On) { $bf = 1 } }
}
"$cw $cb $wf $bf"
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
       .arg("-WindowStyle")
       .arg("Hidden")
       .arg("-File")
       .arg(&tmp)
       .arg(enable.to_string())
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
    use super::{classify_airplane_denial, forget_step, ForgetStep};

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
    }

    #[test]
    fn airplane_denial_classification_tests() {
        let (m1, u1) = classify_airplane_denial(1, "DeniedByUser");
        assert!(m1.contains("Privacy") || m1.contains("denied"));
        assert_eq!(u1, "ms-settings:privacy-radios");
        let (m2, u2) = classify_airplane_denial(2, "DeniedBySystem");
        assert!(m2.contains("system"));
        assert_eq!(u2, "ms-settings:network-airplanemode");
        let (_m3, u3) = classify_airplane_denial(2, "RmSvc stopped");
        assert_eq!(u3, "ms-settings:network-airplanemode");
    }
}
