#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::SelfHealConfig;
use crate::win32::{
    config_dir, wide, Bool, FindWindowW, GetProcAddress, Handle, LoadLibraryW, PostMessageW,
    SendMessageTimeoutW, ShellExecuteW, MAIN_HWND, WM_APP_HEALTH_READY,
};

// ---------------------------------------------------------------------------
// Public diagnostic types
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum SubsystemKind {
    Keyboard,
    Touchpad,
    BtAudio,
    Wifi,
    HooksShell,
}

impl SubsystemKind {
    pub const ALL: [SubsystemKind; 5] = [
        SubsystemKind::Keyboard,
        SubsystemKind::Touchpad,
        SubsystemKind::BtAudio,
        SubsystemKind::Wifi,
        SubsystemKind::HooksShell,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SubsystemKind::Keyboard => "Keyboard & Input",
            SubsystemKind::Touchpad => "Trackpad / Mouse",
            SubsystemKind::BtAudio => "Bluetooth & Audio",
            SubsystemKind::Wifi => "Wi-Fi / Network",
            SubsystemKind::HooksShell => "Hooks & Shell",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            SubsystemKind::Keyboard => "keyboard",
            SubsystemKind::Touchpad => "touchpad",
            SubsystemKind::BtAudio => "btaudio",
            SubsystemKind::Wifi => "wifi",
            SubsystemKind::HooksShell => "hooks_shell",
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum FaultSeverity {
    Ok,
    Recovered,
    Warning,
    NeedsElevation,
    UserActionRequired,
    Critical,
}

impl FaultSeverity {
    pub fn is_active_fault(self) -> bool {
        !matches!(self, FaultSeverity::Ok | FaultSeverity::Recovered)
    }

    pub fn rank(self) -> u8 {
        match self {
            FaultSeverity::Ok => 0,
            FaultSeverity::Recovered => 1,
            FaultSeverity::Warning => 2,
            FaultSeverity::NeedsElevation => 3,
            FaultSeverity::UserActionRequired => 4,
            FaultSeverity::Critical => 5,
        }
    }
}

#[derive(Clone, Eq, PartialEq, Debug)]
pub enum RepairAction {
    None,
    Device { instance_id: String },
    ServiceBundle { id: String },
    ResetHooks,
    RestartCtfmon,
    BtReconnect { addr: u64 },
}

#[derive(Clone, Debug)]
pub struct HealthIssue {
    pub key: String,
    pub subsystem: SubsystemKind,
    pub severity: FaultSeverity,
    pub code: String,
    pub summary: String,
    pub action: RepairAction,
    pub detected_unix_s: u64,
    pub dismissed: bool,
}

#[derive(Clone, Debug)]
pub struct SubsystemStatus {
    pub kind: SubsystemKind,
    pub title: &'static str,
    pub severity: FaultSeverity,
    pub status_text: String,
    pub last_error_code: String,
    pub last_recovery_ts: String,
    pub action: RepairAction,
}

impl SubsystemStatus {
    pub fn ok(kind: SubsystemKind) -> Self {
        Self {
            kind,
            title: kind.title(),
            severity: FaultSeverity::Ok,
            status_text: "OK".to_string(),
            last_error_code: String::new(),
            last_recovery_ts: String::new(),
            action: RepairAction::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HealthSnapshot {
    pub subsystems: [SubsystemStatus; 5],
    pub issues: Vec<HealthIssue>,
    pub last_scan_ms: f64,
    pub event_log_accessible: bool,
    pub bthusb_auth_failed_macs: Vec<u64>,
    pub recent_log: Vec<String>,
    pub newly_detected_summary: Option<String>,
}

impl Default for HealthSnapshot {
    fn default() -> Self {
        Self {
            subsystems: [
                SubsystemStatus::ok(SubsystemKind::Keyboard),
                SubsystemStatus::ok(SubsystemKind::Touchpad),
                SubsystemStatus::ok(SubsystemKind::BtAudio),
                SubsystemStatus::ok(SubsystemKind::Wifi),
                SubsystemStatus::ok(SubsystemKind::HooksShell),
            ],
            issues: Vec::new(),
            last_scan_ms: 0.0,
            event_log_accessible: true,
            bthusb_auth_failed_macs: Vec::new(),
            recent_log: Vec::new(),
            newly_detected_summary: None,
        }
    }
}

impl HealthSnapshot {
    pub fn active_fault_count(&self) -> usize {
        self.issues.iter().filter(|i| !i.dismissed && i.severity.is_active_fault()).count()
    }

    pub fn has_active_fault(&self) -> bool {
        self.active_fault_count() > 0
    }
}

// ---------------------------------------------------------------------------
// Pure classifiers, allow-lists & circuit breaker (unit-tested)
// ---------------------------------------------------------------------------

// cfgmgr32 problem codes
pub const CM_PROB_FAILED_START: u32 = 10;
pub const CM_PROB_DISABLED: u32 = 22;
pub const CM_PROB_FAILED_POST_START: u32 = 43;
pub const CM_PROB_PHANTOM: u32 = 45;
pub const CM_PROB_DRIVER_BLOCKED: u32 = 48;
pub const CM_PROB_NEED_RESTART: u32 = 14;
pub const DN_HAS_PROBLEM: u32 = 0x0000_0400;

/// Maps a PnP devnode problem code into a severity + concise description.
/// `CM_PROB_PHANTOM` (disconnected unplugged USB/BLE peripherals) is ignored.
pub fn classify_devnode_problem(prob_code: u32, desc: &str) -> Option<(FaultSeverity, &'static str)> {
    let low = desc.to_ascii_lowercase();
    match prob_code {
        0 | CM_PROB_PHANTOM => None,
        CM_PROB_FAILED_START => Some((FaultSeverity::NeedsElevation, "Code 10: failed to start")),
        CM_PROB_DISABLED => {
            if low.contains("touchpad") || low.contains("synaptics") || low.contains("elan") || low.contains("alps") {
                // Distinguish disabled touchpad carefully: surface Warning (user may have toggled it off)
                Some((FaultSeverity::Warning, "Code 22: disabled"))
            } else {
                Some((FaultSeverity::NeedsElevation, "Code 22: disabled"))
            }
        }
        CM_PROB_FAILED_POST_START => Some((FaultSeverity::NeedsElevation, "Code 43: device reported error")),
        CM_PROB_NEED_RESTART => Some((FaultSeverity::UserActionRequired, "Code 14: restart required")),
        CM_PROB_DRIVER_BLOCKED => Some((FaultSeverity::UserActionRequired, "Code 48: driver blocked")),
        _ => Some((FaultSeverity::NeedsElevation, "PnP device error")),
    }
}

/// Maps a Win32 service start/open error code to severity.
pub fn classify_service_error(err: u32) -> FaultSeverity {
    if err == 5 /* ERROR_ACCESS_DENIED */ {
        FaultSeverity::NeedsElevation
    } else {
        FaultSeverity::Warning
    }
}

/// Strict setup-class allow-list for Tier 2 elevated PnP restarts.
/// Hard-blocks GPUs/Display, Storage/DiskDrive, SCSIAdapter, PCI/System root hubs.
pub fn is_allowed_repair_class(class_name: &str) -> bool {
    matches!(
        class_name.trim().to_ascii_lowercase().as_str(),
        "keyboard" | "mouse" | "hidclass" | "bluetooth" | "net" | "media" | "audioendpoint"
    )
}

/// Strict syntactic allow-list for PnP instance IDs passed to Tier 2 CLI repair.
/// Blocks injection characters, quotes, root buses, storage, and display prefixes.
pub fn is_allowed_instance_id(instance_id: &str) -> bool {
    let s = instance_id.trim();
    if s.is_empty() || s.len() > 260 {
        return false;
    }
    if s.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '"' | '\'' | ';' | '|' | '`' | '$' | '<' | '>' | '\r' | '\n' | '*' | '?'
            )
    }) {
        return false;
    }
    let up = s.to_ascii_uppercase();
    // Hard-block root/system/storage/display buses regardless of class string.
    if up.starts_with("ROOT\\")
        || up.starts_with("HTREE\\")
        || up.starts_with("SCSI\\")
        || up.starts_with("IDE\\")
        || up.starts_with("NVME\\")
        || up.starts_with("DISKDRIVE\\")
        || up.starts_with("VOLUME\\")
        || up.starts_with("STORAGE\\")
        || up.starts_with("DISPLAY\\")
        || up.starts_with("USB\\ROOT_HUB")
        || up.starts_with("PCI\\CC_03")
        || up.starts_with("ACPI\\PNP0A")
    {
        return false;
    }
    // Must contain a bus separator (`\`).
    s.contains('\\')
}

/// Dependency-ordered allow-listed service repair bundles for Tier 2.
pub fn service_bundle_for(id: &str) -> Option<Vec<&'static str>> {
    match id.trim().to_ascii_lowercase().as_str() {
        "audio" => Some(vec!["AudioEndpointBuilder", "Audiosrv"]),
        "bluetooth" => Some(vec!["bthserv", "BTAGService", "BthAvctpSvc"]),
        "input" => Some(vec!["TextInputManagementService", "hidserv"]),
        "wifi" => Some(vec!["RmSvc", "WlanSvc"]),
        "bthserv" => Some(vec!["bthserv"]),
        "btagservice" => Some(vec!["bthserv", "BTAGService"]),
        "bthavctpsvc" => Some(vec!["bthserv", "BthAvctpSvc"]),
        "audioendpointbuilder" => Some(vec!["AudioEndpointBuilder"]),
        "audiosrv" => Some(vec!["AudioEndpointBuilder", "Audiosrv"]),
        "textinputmanagementservice" => Some(vec!["TextInputManagementService"]),
        "hidserv" => Some(vec!["hidserv"]),
        "wlansvc" => Some(vec!["RmSvc", "WlanSvc"]),
        "rmsvc" => Some(vec!["RmSvc"]),
        _ => None,
    }
}

/// Parses a `wevtapi` rendered XML event into `(subsystem, event_id, summary, optional_bt_mac)`.
pub fn classify_system_event_xml(xml: &str) -> Option<(SubsystemKind, u32, String, Option<u64>)> {
    let provider = extract_attr(xml, "Name='")
        .or_else(|| extract_attr(xml, "Name=\""))
        .unwrap_or("")
        .to_ascii_lowercase();
    let eid_str = extract_tag_inner(xml, "EventID")?;
    let eid: u32 = eid_str.trim().parse().ok()?;
    let low = xml.to_ascii_lowercase();

    if provider == "bthusb" || provider == "bthenum" {
        if eid == 16 || low.contains("mutual authentication") {
            let mac = extract_bt_mac_from_text(&low);
            let mac_lbl = mac
                .map(format_mac_colon)
                .unwrap_or_else(|| "BT device".to_string());
            return Some((
                SubsystemKind::BtAudio,
                16,
                format!("BTHUSB 16: reset/re-pair {} (stale link key)", mac_lbl),
                mac,
            ));
        }
        if eid == 3 || low.contains("command sent to the adapter has timed out") {
            return Some((
                SubsystemKind::BtAudio,
                3,
                "BTHUSB 3: Bluetooth adapter command timeout".to_string(),
                None,
            ));
        }
        if eid == 17 || eid == 18 && low.contains("failed") {
            return Some((
                SubsystemKind::BtAudio,
                eid,
                format!("BTHUSB {}: adapter error", eid),
                None,
            ));
        }
        return None;
    }

    if provider == "hidusb" || provider == "mtconfig" || provider == "hidi2c" {
        if matches!(eid, 1 | 2 | 3 | 10 | 11 | 12 | 219) || low.contains("level>2<") || low.contains("level>1<") {
            return Some((
                SubsystemKind::Touchpad,
                eid,
                format!("{} {}: HID controller error", provider, eid),
                None,
            ));
        }
    } else if provider == "i8042prt" {
        if low.contains("level>2<") || low.contains("level>1<") || eid >= 10 {
            return Some((
                SubsystemKind::Keyboard,
                eid,
                format!("i8042prt {}: PS/2 keyboard/touchpad error", eid),
                None,
            ));
        }
    } else if provider.contains("kernel-pnp") && (eid == 219 || eid == 411) {
        if low.contains("hid") || low.contains("mouse") || low.contains("synap") || low.contains("elan") {
            return Some((
                SubsystemKind::Touchpad,
                eid,
                format!("Kernel-PnP {}: HID/touchpad driver failed", eid),
                None,
            ));
        }
        if low.contains("kbd") || low.contains("keyboard") || low.contains("i8042") {
            return Some((
                SubsystemKind::Keyboard,
                eid,
                format!("Kernel-PnP {}: keyboard driver failed", eid),
                None,
            ));
        }
    }
    None
}

fn extract_attr<'a>(s: &'a str, needle: &str) -> Option<&'a str> {
    let idx = s.find(needle)?;
    let rest = &s[idx + needle.len()..];
    let q = needle.chars().last()?;
    let end = rest.find(q)?;
    Some(&rest[..end])
}

fn extract_tag_inner<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{}", tag);
    let idx = xml.find(&open)?;
    let after_open = &xml[idx + open.len()..];
    let gt = after_open.find('>')?;
    let body = &after_open[gt + 1..];
    let close = format!("</{}>", tag);
    let end = body.find(&close)?;
    Some(&body[..end])
}

fn extract_bt_mac_from_text(low: &str) -> Option<u64> {
    // Match xx:xx:xx:xx:xx:xx anywhere in event XML text.
    let bytes = low.as_bytes();
    if bytes.len() < 17 {
        return None;
    }
    for i in 0..=(bytes.len() - 17) {
        let mut val = 0u64;
        let mut ok = true;
        for part in 0..6 {
            let p = i + part * 3;
            let h1 = (bytes[p] as char).to_digit(16);
            let h2 = (bytes[p + 1] as char).to_digit(16);
            match (h1, h2) {
                (Some(a), Some(b)) => {
                    val = (val << 8) | ((a << 4 | b) as u64);
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            if part < 5 && bytes[p + 2] != b':' {
                ok = false;
                break;
            }
        }
        if ok && val != 0 {
            return Some(val);
        }
    }
    None
}

pub fn format_mac_colon(addr: u64) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF
    )
}

/// Rolling 1-hour circuit breaker with exponential backoff (`30s -> 300s -> latched`).
#[derive(Default, Clone, Debug)]
pub struct CircuitBreaker {
    attempts: HashMap<String, Vec<u64>>,
}

impl CircuitBreaker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_attempt(&mut self, key: &str, now_s: u64, max_per_hour: u32, base_cooldown_s: u32) -> bool {
        let list = self.attempts.entry(key.to_string()).or_default();
        list.retain(|&ts| now_s.saturating_sub(ts) < 3600);
        if list.len() >= max_per_hour.max(1) as usize {
            return false;
        }
        if let Some(&last) = list.last() {
            let wait = if list.len() == 1 {
                30u64
            } else {
                base_cooldown_s.max(30) as u64
            };
            if now_s.saturating_sub(last) < wait {
                return false;
            }
        }
        true
    }

    pub fn record_attempt(&mut self, key: &str, now_s: u64) {
        let list = self.attempts.entry(key.to_string()).or_default();
        list.retain(|&ts| now_s.saturating_sub(ts) < 3600);
        list.push(now_s);
    }

    pub fn record_recovered(&mut self, key: &str) {
        self.attempts.remove(key);
    }
}

// ---------------------------------------------------------------------------
// Global state (ring buffer, bookmark, circuit breaker, in-flight guard)
// ---------------------------------------------------------------------------

struct HealthRuntimeState {
    breaker: CircuitBreaker,
    last_record_id: u64,
    ring_log: Vec<String>,
    last_recovery_ts: HashMap<SubsystemKind, String>,
    bthusb_auth_failed_macs: HashMap<u64, u64>, // mac -> unix_s seen
    dismissed_keys: HashMap<String, u64>,
    prev_fault_keys: Vec<String>,
    elevated_block_keys: HashMap<String, bool>,
}

static HEALTH_STATE: Mutex<Option<HealthRuntimeState>> = Mutex::new(None);
static HEALTH_SCAN_INFLIGHT: AtomicBool = AtomicBool::new(false);
static HEALTH_LAST_DEBOUNCE_MS: AtomicU64 = AtomicU64::new(0);

fn with_state<R>(f: impl FnOnce(&mut HealthRuntimeState) -> R) -> R {
    let mut g = match HEALTH_STATE.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    let st = g.get_or_insert_with(|| HealthRuntimeState {
        breaker: CircuitBreaker::new(),
        last_record_id: 0,
        ring_log: Vec::with_capacity(50),
        last_recovery_ts: HashMap::new(),
        bthusb_auth_failed_macs: HashMap::new(),
        dismissed_keys: HashMap::new(),
        prev_fault_keys: Vec::new(),
        elevated_block_keys: HashMap::new(),
    });
    f(st)
}

fn unix_now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn short_ts() -> String {
    #[repr(C)]
    struct SystemTimeW {
        y: u16, m: u16, dow: u16, d: u16, h: u16, min: u16, sec: u16, ms: u16,
    }
    extern "system" {
        fn GetLocalTime(st: *mut SystemTimeW);
    }
    let mut st: SystemTimeW = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!("{:02}:{:02}:{:02}", st.h, st.min, st.sec)
}

fn log_health_event(st: &mut HealthRuntimeState, msg: &str) {
    let line = format!("[{}] {}", short_ts(), msg);
    if st.ring_log.len() >= 50 {
        st.ring_log.remove(0);
    }
    st.ring_log.push(line.clone());
    // Capped tiny log file (< 256 KB) in config dir.
    let path = config_dir().join("health.log");
    let too_big = fs::metadata(&path).map(|m| m.len() >= 256 * 1024).unwrap_or(false);
    let open = if too_big {
        OpenOptions::new().create(true).write(true).truncate(true).open(&path)
    } else {
        OpenOptions::new().create(true).append(true).open(&path)
    };
    if let Ok(mut f) = open {
        let _ = writeln!(f, "{}", line);
    }
}

pub fn dismiss_issue(key: &str) {
    let now = unix_now_s();
    with_state(|st| {
        st.dismissed_keys.insert(key.to_string(), now);
    });
}

pub fn clear_bt_auth_failed_mac(addr: u64) {
    with_state(|st| {
        st.bthusb_auth_failed_macs.remove(&addr);
    });
}

pub fn is_bt_auth_failed(addr: u64) -> bool {
    let now = unix_now_s();
    with_state(|st| {
        st.bthusb_auth_failed_macs
            .get(&addr)
            .map(|&ts| now.saturating_sub(ts) < 3600)
            .unwrap_or(false)
    })
}

// ---------------------------------------------------------------------------
// Native Win32 FFI: cfgmgr32, advapi32 SCM, Toolhelp32, dynamically-loaded wevtapi
// ---------------------------------------------------------------------------

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Device_ID_List_SizeW(pul_len: *mut u32, psz_filter: *const u16, ul_flags: u32) -> u32;
    fn CM_Get_Device_ID_ListW(psz_filter: *const u16, buffer: *mut u16, ul_len: u32, ul_flags: u32) -> u32;
    fn CM_Locate_DevNodeW(pdn_dev_inst: *mut u32, p_device_id: *const u16, ul_flags: u32) -> u32;
    fn CM_Get_DevNode_Status(pul_status: *mut u32, pul_prob: *mut u32, dn_dev_inst: u32, ul_flags: u32) -> u32;
    fn CM_Get_DevNode_Registry_PropertyW(
        dn_dev_inst: u32,
        ul_property: u32,
        pul_reg_type: *mut u32,
        buffer: *mut c_void,
        pul_len: *mut u32,
        ul_flags: u32,
    ) -> u32;
    fn CM_Get_Parent(pdn_dev_inst: *mut u32, dn_dev_inst: u32, ul_flags: u32) -> u32;
    fn CM_Get_Device_IDW(dn_dev_inst: u32, buffer: *mut u16, buf_len: u32, ul_flags: u32) -> u32;
    fn CM_Disable_DevNode(dn_dev_inst: u32, ul_flags: u32) -> u32;
    fn CM_Enable_DevNode(dn_dev_inst: u32, ul_flags: u32) -> u32;
    fn CM_Reenumerate_DevNode(dn_dev_inst: u32, ul_flags: u32) -> u32;
}

const CM_DRP_DEVICEDESC: u32 = 1;
const CM_DRP_CLASS: u32 = 8;
const CM_DRP_FRIENDLYNAME: u32 = 13;
const CM_DRP_SERVICE: u32 = 5;

#[link(name = "advapi32")]
extern "system" {
    fn OpenSCManagerW(machine: *const u16, db: *const u16, access: u32) -> Handle;
    fn OpenServiceW(scm: Handle, name: *const u16, access: u32) -> Handle;
    fn QueryServiceStatusEx(
        svc: Handle,
        info_level: u32,
        buf: *mut u8,
        buf_size: u32,
        bytes_needed: *mut u32,
    ) -> Bool;
    fn StartServiceW(svc: Handle, num_args: u32, args: *const *const u16) -> Bool;
    fn CloseServiceHandle(obj: Handle) -> Bool;
}

#[repr(C)]
#[derive(Default)]
struct ServiceStatusProcess {
    dw_service_type: u32,
    dw_current_state: u32,
    dw_controls_accepted: u32,
    dw_win32_exit_code: u32,
    dw_service_specific_exit_code: u32,
    dw_check_point: u32,
    dw_wait_hint: u32,
    dw_process_id: u32,
    dw_service_flags: u32,
}

const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_RUNNING: u32 = 4;

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Process32FirstW(snap: Handle, pe: *mut ProcessEntry32W) -> Bool;
    fn Process32NextW(snap: Handle, pe: *mut ProcessEntry32W) -> Bool;
    fn CloseHandle(h: Handle) -> Bool;
    fn GetLastError() -> u32;
    fn GetModuleFileNameW(hmod: Handle, buf: *mut u16, sz: u32) -> u32;
}

fn read_cm_str(dn: u32, prop: u32) -> String {
    let mut buf = [0u16; 260];
    let mut len = (buf.len() * 2) as u32;
    let mut reg_ty = 0u32;
    let rc = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            dn,
            prop,
            &mut reg_ty,
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            0,
        )
    };
    if rc != 0 {
        return String::new();
    }
    let wlen = ((len as usize) / 2).min(buf.len());
    let end = buf[..wlen].iter().position(|&c| c == 0).unwrap_or(wlen);
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn get_cm_device_id(dn: u32) -> String {
    let mut buf = [0u16; 260];
    if unsafe { CM_Get_Device_IDW(dn, buf.as_mut_ptr(), buf.len() as u32, 0) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

#[derive(Clone, Debug)]
pub struct DevNodeInfo {
    pub instance_id: String,
    pub class_name: String,
    pub name: String,
    pub service: String,
    pub prob_code: u32,
    pub has_problem: bool,
    pub parent_id: Option<String>,
}

/// Enumerates all live devnodes for the given setup class names (read-only).
pub fn enumerate_devnodes_by_classes(classes: &[&str]) -> Vec<DevNodeInfo> {
    let mut out = Vec::new();
    unsafe {
        let mut len = 0u32;
        if CM_Get_Device_ID_List_SizeW(&mut len, null(), 0 /* CM_GETIDLIST_FILTER_NONE */) != 0
            || len == 0
            || len > 2_000_000
        {
            return out;
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(null(), buf.as_mut_ptr(), len, 0) != 0 {
            return out;
        }
        let mut idx = 0usize;
        while idx < buf.len() && buf[idx] != 0 {
            let end = buf[idx..].iter().position(|&c| c == 0).unwrap_or(buf.len() - idx);
            let id_slice = &buf[idx..idx + end];
            idx += end + 1;
            let id = String::from_utf16_lossy(id_slice);
            let mut wid = Vec::with_capacity(id_slice.len() + 1);
            wid.extend_from_slice(id_slice);
            wid.push(0);
            let mut dn = 0u32;
            if CM_Locate_DevNodeW(&mut dn, wid.as_ptr(), 0 /* NORMAL */) != 0 {
                continue;
            }
            let cls = read_cm_str(dn, CM_DRP_CLASS);
            if !classes.iter().any(|c| c.eq_ignore_ascii_case(&cls)) {
                continue;
            }
            let mut status = 0u32;
            let mut prob = 0u32;
            if CM_Get_DevNode_Status(&mut status, &mut prob, dn, 0) != 0 {
                continue;
            }
            let has_problem = (status & DN_HAS_PROBLEM) != 0 && prob != 0 && prob != CM_PROB_PHANTOM;
            let fname = read_cm_str(dn, CM_DRP_FRIENDLYNAME);
            let name = if fname.is_empty() {
                read_cm_str(dn, CM_DRP_DEVICEDESC)
            } else {
                fname
            };
            let service = read_cm_str(dn, CM_DRP_SERVICE);
            let mut parent_id = None;
            if has_problem && (service.eq_ignore_ascii_case("hidi2c") || id.to_ascii_uppercase().starts_with("HID\\")) {
                let mut pdn = 0u32;
                if CM_Get_Parent(&mut pdn, dn, 0) == 0 {
                    let pid = get_cm_device_id(pdn);
                    if is_allowed_instance_id(&pid) {
                        let pcls = read_cm_str(pdn, CM_DRP_CLASS);
                        if is_allowed_repair_class(&pcls) {
                            parent_id = Some(pid);
                        }
                    }
                }
            }
            out.push(DevNodeInfo {
                instance_id: id,
                class_name: cls,
                name,
                service,
                prob_code: prob,
                has_problem,
                parent_id,
            });
        }
    }
    out
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum SvcState {
    Running,
    Stopped,
    Pending,
    Missing,
    AccessDenied,
}

impl SvcState {
    pub fn as_str(self) -> &'static str {
        match self {
            SvcState::Running => "Running",
            SvcState::Stopped => "Stopped",
            SvcState::Pending => "Pending",
            SvcState::Missing => "Missing",
            SvcState::AccessDenied => "AccessDenied",
        }
    }
}

pub fn query_service_state(name: &str) -> SvcState {
    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return if GetLastError() == 5 { SvcState::AccessDenied } else { SvcState::Missing };
        }
        let wn = wide(name);
        let svc = OpenServiceW(scm, wn.as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let err = GetLastError();
            let _ = CloseServiceHandle(scm);
            return if err == 5 { SvcState::AccessDenied } else { SvcState::Missing };
        }
        let mut ssp = ServiceStatusProcess::default();
        let mut needed = 0u32;
        let ok = QueryServiceStatusEx(
            svc,
            0 /* SC_STATUS_PROCESS_INFO */,
            &mut ssp as *mut _ as *mut u8,
            size_of::<ServiceStatusProcess>() as u32,
            &mut needed,
        );
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        if ok == 0 {
            return SvcState::Missing;
        }
        match ssp.dw_current_state {
            SERVICE_RUNNING => SvcState::Running,
            SERVICE_STOPPED => SvcState::Stopped,
            SERVICE_START_PENDING => SvcState::Pending,
            _ => SvcState::Pending,
        }
    }
}

/// Attempts a single non-forced `StartServiceW`. Returns `Ok(true)` if started
/// or already running, `Err(win32_err)` otherwise (e.g. `5` = `ERROR_ACCESS_DENIED`).
pub fn start_service_once(name: &str) -> Result<bool, u32> {
    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    const SERVICE_START: u32 = 0x0010;
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(GetLastError());
        }
        let wn = wide(name);
        let svc = OpenServiceW(scm, wn.as_ptr(), SERVICE_START | SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let err = GetLastError();
            let _ = CloseServiceHandle(scm);
            return Err(err);
        }
        let mut ssp = ServiceStatusProcess::default();
        let mut needed = 0u32;
        if QueryServiceStatusEx(
            svc,
            0,
            &mut ssp as *mut _ as *mut u8,
            size_of::<ServiceStatusProcess>() as u32,
            &mut needed,
        ) != 0
            && ssp.dw_current_state == SERVICE_RUNNING
        {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
            return Ok(true);
        }
        let ok = StartServiceW(svc, 0, null());
        let err = if ok != 0 { 0 } else { GetLastError() };
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        if ok != 0 || err == 1056 /* ERROR_SERVICE_ALREADY_RUNNING */ {
            Ok(true)
        } else {
            Err(err)
        }
    }
}

fn find_process_running(exe_lower: &str) -> bool {
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x2 /* TH32CS_SNAPPROCESS */, 0);
        if snap.is_null() || (snap as isize) == -1 {
            return false;
        }
        let mut pe: ProcessEntry32W = zeroed();
        pe.dw_size = size_of::<ProcessEntry32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let end = pe.sz_exe_file.iter().position(|&c| c == 0).unwrap_or(pe.sz_exe_file.len());
                let name = String::from_utf16_lossy(&pe.sz_exe_file[..end]);
                if name.eq_ignore_ascii_case(exe_lower) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn is_shell_tray_responsive() -> bool {
    unsafe {
        let hwnd = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
        if hwnd.is_null() {
            return false;
        }
        let mut res = 0usize;
        SendMessageTimeoutW(hwnd, 0 /* WM_NULL */, 0, 0, 0x0002 /* SMTO_ABORTIFHUNG */, 400, &mut res) != 0
    }
}

fn spawn_ctfmon() -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let exe = format!(r"{}\System32\ctfmon.exe", root);
    let mut wcmd = wide(&exe);
    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        x: u32, y: u32, cx: u32, cy: u32, xc: u32, yc: u32, fill: u32,
        flags: u32,
        show: u16,
        cb_r: u16,
        lp_r: *mut u8,
        h_in: Handle, h_out: Handle, h_err: Handle,
    }
    #[repr(C)]
    struct ProcInfo {
        h_proc: Handle, h_thread: Handle, pid: u32, tid: u32,
    }
    extern "system" {
        fn CreateProcessW(
            app: *const u16,
            cmd: *mut u16,
            pa: *mut c_void,
            ta: *mut c_void,
            inh: Bool,
            flags: u32,
            env: *mut c_void,
            cwd: *const u16,
            si: *const c_void,
            pi: *mut c_void,
        ) -> Bool;
    }
    let mut si: StartupInfoW = unsafe { zeroed() };
    si.cb = size_of::<StartupInfoW>() as u32;
    let mut pi: ProcInfo = unsafe { zeroed() };
    unsafe {
        let ok = CreateProcessW(
            null(),
            wcmd.as_mut_ptr(),
            null_mut(),
            null_mut(),
            0,
            0x0800_0000, /* CREATE_NO_WINDOW */
            null_mut(),
            null(),
            &si as *const _ as *const c_void,
            &mut pi as *mut _ as *mut c_void,
        );
        if ok != 0 {
            if !pi.h_proc.is_null() { let _ = CloseHandle(pi.h_proc); }
            if !pi.h_thread.is_null() { let _ = CloseHandle(pi.h_thread); }
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Dynamically loaded wevtapi.dll bookmark query (zero idle cost)
// ---------------------------------------------------------------------------

type FnEvtQuery = unsafe extern "system" fn(Handle, *const u16, *const u16, u32) -> Handle;
type FnEvtNext = unsafe extern "system" fn(Handle, u32, *mut Handle, u32, u32, *mut u32) -> Bool;
type FnEvtRender = unsafe extern "system" fn(Handle, Handle, u32, u32, *mut c_void, *mut u32, *mut u32) -> Bool;
type FnEvtClose = unsafe extern "system" fn(Handle) -> Bool;

struct WevtApi {
    query: FnEvtQuery,
    next: FnEvtNext,
    render: FnEvtRender,
    close: FnEvtClose,
}

fn load_wevtapi() -> Option<WevtApi> {
    unsafe {
        let hm = LoadLibraryW(wide("wevtapi.dll").as_ptr());
        if hm.is_null() {
            return None;
        }
        let pq = GetProcAddress(hm, b"EvtQuery\0".as_ptr());
        let pn = GetProcAddress(hm, b"EvtNext\0".as_ptr());
        let pr = GetProcAddress(hm, b"EvtRender\0".as_ptr());
        let pc = GetProcAddress(hm, b"EvtClose\0".as_ptr());
        if pq.is_null() || pn.is_null() || pr.is_null() || pc.is_null() {
            return None;
        }
        Some(WevtApi {
            query: std::mem::transmute(pq),
            next: std::mem::transmute(pn),
            render: std::mem::transmute(pr),
            close: std::mem::transmute(pc),
        })
    }
}

/// Queries recent `System` channel error/auth events via `wevtapi.dll`.
/// Uses `last_record_id` so subsequent polls only read new events (near-zero CPU).
/// Returns `(accessible, newest_record_id, matched_events)`.
pub fn query_system_events_since(
    last_record_id: u64,
    lookback_ms: u64,
) -> (bool, u64, Vec<(SubsystemKind, u32, String, Option<u64>)>) {
    let Some(api) = load_wevtapi() else {
        return (false, last_record_id, Vec::new());
    };
    let xpath = if last_record_id > 0 {
        format!(
            "*[System[EventRecordID > {} and (Provider[@Name='BTHUSB' or @Name='BTHENUM' or @Name='HidUsb' or @Name='hidi2c' or @Name='i8042prt' or @Name='MTConfig' or @Name='Microsoft-Windows-Kernel-PnP'])]]",
            last_record_id
        )
    } else {
        format!(
            "*[System[TimeCreated[timediff(@SystemTime) <= {}] and (Provider[@Name='BTHUSB' or @Name='BTHENUM' or @Name='HidUsb' or @Name='hidi2c' or @Name='i8042prt' or @Name='MTConfig' or @Name='Microsoft-Windows-Kernel-PnP'])]]",
            lookback_ms.max(60_000)
        )
    };
    let wchan = wide("System");
    let wq = wide(&xpath);
    let mut results = Vec::new();
    let mut max_id = last_record_id;
    unsafe {
        // EvtQueryChannelPath (0x1) | EvtQueryReverseDirection (0x200)
        let hq = (api.query)(null_mut(), wchan.as_ptr(), wq.as_ptr(), 0x201);
        if hq.is_null() {
            let err = GetLastError();
            return (err != 5, last_record_id, results);
        }
        let mut events = [null_mut(); 16];
        let mut returned = 0u32;
        if (api.next)(hq, 16, events.as_mut_ptr(), 500, 0, &mut returned) != 0 {
            let mut buf = vec![0u16; 4096];
            for &ev in &events[..returned as usize] {
                if ev.is_null() {
                    continue;
                }
                let mut used = 0u32;
                let mut prop_cnt = 0u32;
                // EvtRenderEventXml = 1
                if (api.render)(
                    null_mut(),
                    ev,
                    1,
                    (buf.len() * 2) as u32,
                    buf.as_mut_ptr() as *mut c_void,
                    &mut used,
                    &mut prop_cnt,
                ) != 0
                {
                    let wlen = ((used as usize) / 2).min(buf.len());
                    let end = buf[..wlen].iter().position(|&c| c == 0).unwrap_or(wlen);
                    let xml = String::from_utf16_lossy(&buf[..end]);
                    if let Some(rid_s) = extract_tag_inner(&xml, "EventRecordID") {
                        if let Ok(rid) = rid_s.trim().parse::<u64>() {
                            if rid > max_id {
                                max_id = rid;
                            }
                        }
                    }
                    if let Some(hit) = classify_system_event_xml(&xml) {
                        results.push(hit);
                    }
                }
                let _ = (api.close)(ev);
            }
        }
        let _ = (api.close)(hq);
    }
    (true, max_id, results)
}

// ---------------------------------------------------------------------------
// Background read-only scan + Tier 1 safe self-recovery
// ---------------------------------------------------------------------------

pub fn schedule_health_scan_debounced(cfg: SelfHealConfig, force: bool, delay_ms: u64) {
    if !cfg.enabled && !force {
        return;
    }
    if HEALTH_SCAN_INFLIGHT.load(Ordering::Acquire) {
        return;
    }
    let now_ms = crate::win32::qpc_now_ms();
    if !force && delay_ms > 0 {
        let last = f64::from_bits(HEALTH_LAST_DEBOUNCE_MS.load(Ordering::Acquire));
        if now_ms - last < (delay_ms as f64) {
            return;
        }
    }
    HEALTH_LAST_DEBOUNCE_MS.store(now_ms.to_bits(), Ordering::Release);
    if HEALTH_SCAN_INFLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    thread::spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                HEALTH_SCAN_INFLIGHT.store(false, Ordering::Release);
            }
        }
        let _g = Guard;
        if delay_ms > 0 && !force {
            thread::sleep(Duration::from_millis(delay_ms.min(5000)));
        }
        let snap = run_health_scan(&cfg, force);
        let mh = MAIN_HWND.load(Ordering::Relaxed) as crate::win32::Hwnd;
        if !mh.is_null() {
            let bx = Box::into_raw(Box::new(snap));
            unsafe {
                if PostMessageW(mh, WM_APP_HEALTH_READY, 0, bx as isize) == 0 {
                    drop(Box::from_raw(bx));
                }
            }
        }
    });
}

fn update_sub(
    subs: &mut [SubsystemStatus; 5],
    kind: SubsystemKind,
    sev: FaultSeverity,
    text: String,
    err_code: String,
    action: RepairAction,
) {
    if let Some(s) = subs.iter_mut().find(|s| s.kind == kind) {
        if sev.rank() >= s.severity.rank() || s.severity == FaultSeverity::Ok {
            s.severity = sev;
            s.status_text = text;
            if !err_code.is_empty() {
                s.last_error_code = err_code;
            }
            if !matches!(action, RepairAction::None) {
                s.action = action;
            }
        }
    }
}

pub fn run_health_scan(cfg: &SelfHealConfig, _manual: bool) -> HealthSnapshot {
    let now_s = unix_now_s();
    let scan_start_ms = crate::win32::qpc_now_ms();
    let mut snap = HealthSnapshot::default();

    // 1) Devnode enumeration (read-only)
    let devs = enumerate_devnodes_by_classes(&["Keyboard", "Mouse", "HIDClass", "Bluetooth", "Net", "MEDIA"]);
    for d in &devs {
        if !d.has_problem {
            continue;
        }
        let Some((sev, label)) = classify_devnode_problem(d.prob_code, &d.name) else {
            continue;
        };
        let sub = match d.class_name.to_ascii_lowercase().as_str() {
            "keyboard" => SubsystemKind::Keyboard,
            "mouse" | "hidclass" => SubsystemKind::Touchpad,
            "bluetooth" | "media" => SubsystemKind::BtAudio,
            "net" => SubsystemKind::Wifi,
            _ => continue,
        };
        // Skip wireless repair action if non-wireless Net adapter or invalid ID
        let target_id = d.parent_id.clone().unwrap_or_else(|| d.instance_id.clone());
        let action = if is_allowed_instance_id(&target_id) && is_allowed_repair_class(&d.class_name) {
            RepairAction::Device { instance_id: target_id.clone() }
        } else {
            RepairAction::None
        };
        let key = format!("dev:{}", d.instance_id);
        let summary = format!("{} — {}", d.name, label);
        snap.issues.push(HealthIssue {
            key,
            subsystem: sub,
            severity: sev,
            code: format!("Code {}", d.prob_code),
            summary: summary.clone(),
            action: action.clone(),
            detected_unix_s: now_s,
            dismissed: false,
        });
        update_sub(&mut snap.subsystems, sub, sev, summary, format!("Code {}", d.prob_code), action);
    }

    // 2) Service checks (read-only SCM)
    let svc_checks: [(&str, SubsystemKind, &str, bool); 9] = [
        ("TextInputManagementService", SubsystemKind::Keyboard, "input", cfg.recover_text_input),
        ("hidserv", SubsystemKind::Touchpad, "input", cfg.recover_touchpad),
        ("bthserv", SubsystemKind::BtAudio, "bluetooth", cfg.recover_audio_bt),
        ("BTAGService", SubsystemKind::BtAudio, "bluetooth", cfg.recover_audio_bt),
        ("BthAvctpSvc", SubsystemKind::BtAudio, "bluetooth", cfg.recover_audio_bt),
        ("AudioEndpointBuilder", SubsystemKind::BtAudio, "audio", cfg.recover_audio_bt),
        ("Audiosrv", SubsystemKind::BtAudio, "audio", cfg.recover_audio_bt),
        ("RmSvc", SubsystemKind::Wifi, "wifi", cfg.recover_wifi),
        ("WlanSvc", SubsystemKind::Wifi, "wifi", cfg.recover_wifi),
    ];
    for (svc_name, sub, bundle, allow_tier1) in svc_checks {
        let state = query_service_state(svc_name);
        if state == SvcState::Stopped {
            let key = format!("svc:{}", svc_name);
            let mut sev = FaultSeverity::NeedsElevation;
            let mut msg = format!("{} stopped", svc_name);
            let already_elev = with_state(|st| *st.elevated_block_keys.get(&key).unwrap_or(&false));
            if cfg.auto_tier1 && allow_tier1 && !already_elev {
                let can_try = with_state(|st| {
                    st.breaker.can_attempt(&key, now_s, cfg.max_attempts_per_hour, cfg.cooldown_secs)
                });
                if can_try {
                    with_state(|st| st.breaker.record_attempt(&key, now_s));
                    match start_service_once(svc_name) {
                        Ok(_) => {
                            sev = FaultSeverity::Recovered;
                            msg = format!("{} restarted", svc_name);
                            with_state(|st| {
                                st.breaker.record_recovered(&key);
                                st.elevated_block_keys.remove(&key);
                                st.last_recovery_ts.insert(sub, short_ts());
                                log_health_event(st, &format!("Tier1 recovered service {}", svc_name));
                            });
                        }
                        Err(err) => {
                            sev = classify_service_error(err);
                            if err == 5 {
                                with_state(|st| {
                                    st.elevated_block_keys.insert(key.clone(), true);
                                    log_health_event(st, &format!("Service {} needs Admin (err=5)", svc_name));
                                });
                            }
                            msg = format!("{} stopped (err={})", svc_name, err);
                        }
                    }
                }
            }
            let action = if sev == FaultSeverity::Recovered {
                RepairAction::None
            } else {
                RepairAction::ServiceBundle { id: bundle.to_string() }
            };
            if sev != FaultSeverity::Recovered {
                snap.issues.push(HealthIssue {
                    key,
                    subsystem: sub,
                    severity: sev,
                    code: "STOPPED".to_string(),
                    summary: msg.clone(),
                    action: action.clone(),
                    detected_unix_s: now_s,
                    dismissed: false,
                });
            }
            update_sub(&mut snap.subsystems, sub, sev, msg, "STOPPED".to_string(), action);
        }
    }

    // 3) Input stack processes (ctfmon.exe) & shell tray responsiveness
    let ctf_running = find_process_running("ctfmon.exe");
    if !ctf_running {
        let key = "proc:ctfmon".to_string();
        let mut sev = FaultSeverity::Warning;
        let mut msg = "ctfmon.exe not running".to_string();
        if cfg.auto_tier1 && cfg.recover_text_input {
            let can_try = with_state(|st| {
                st.breaker.can_attempt(&key, now_s, cfg.max_attempts_per_hour, cfg.cooldown_secs)
            });
            if can_try {
                with_state(|st| st.breaker.record_attempt(&key, now_s));
                if spawn_ctfmon() {
                    sev = FaultSeverity::Recovered;
                    msg = "ctfmon.exe restarted".to_string();
                    with_state(|st| {
                        st.breaker.record_recovered(&key);
                        st.last_recovery_ts.insert(SubsystemKind::Keyboard, short_ts());
                        log_health_event(st, "Tier1 restarted ctfmon.exe");
                    });
                }
            }
        }
        let action = if sev == FaultSeverity::Recovered { RepairAction::None } else { RepairAction::RestartCtfmon };
        if sev != FaultSeverity::Recovered {
            snap.issues.push(HealthIssue {
                key,
                subsystem: SubsystemKind::Keyboard,
                severity: sev,
                code: "NO_CTFMON".to_string(),
                summary: msg.clone(),
                action: action.clone(),
                detected_unix_s: now_s,
                dismissed: false,
            });
        }
        update_sub(&mut snap.subsystems, SubsystemKind::Keyboard, sev, msg, "NO_CTFMON".to_string(), action);
    }

    if !is_shell_tray_responsive() {
        let msg = "Explorer tray unresponsive".to_string();
        snap.issues.push(HealthIssue {
            key: "shell:tray".to_string(),
            subsystem: SubsystemKind::HooksShell,
            severity: FaultSeverity::Warning,
            code: "SHELL_HUNG".to_string(),
            summary: msg.clone(),
            action: RepairAction::ResetHooks,
            detected_unix_s: now_s,
            dismissed: false,
        });
        update_sub(&mut snap.subsystems, SubsystemKind::HooksShell, FaultSeverity::Warning, msg, "SHELL_HUNG".to_string(), RepairAction::ResetHooks);
    }

    // 4) wevtapi.dll System event bookmark query (only new events after first scan)
    if cfg.event_log_watch {
        let last_rid = with_state(|st| st.last_record_id);
        let (acc, new_rid, evts) = query_system_events_since(last_rid, 3600_000);
        snap.event_log_accessible = acc;
        with_state(|st| {
            if new_rid > st.last_record_id {
                st.last_record_id = new_rid;
            }
            for (sub, eid, summary, mac_opt) in evts {
                if sub == SubsystemKind::BtAudio && eid == 16 {
                    if let Some(m) = mac_opt {
                        st.bthusb_auth_failed_macs.insert(m, now_s);
                    }
                    log_health_event(st, &summary);
                }
            }
        });
        // Surface any active BTHUSB Id=16 entries seen in the last hour
        let auth_macs: Vec<u64> = with_state(|st| {
            st.bthusb_auth_failed_macs.retain(|_, &mut ts| now_s.saturating_sub(ts) < 3600);
            st.bthusb_auth_failed_macs.keys().copied().collect()
        });
        for m in &auth_macs {
            let msg = format!("BTHUSB 16: reset/re-pair {} (stale link key)", format_mac_colon(*m));
            snap.issues.push(HealthIssue {
                key: format!("bth16:{:012X}", m),
                subsystem: SubsystemKind::BtAudio,
                severity: FaultSeverity::UserActionRequired,
                code: "BTHUSB 16".to_string(),
                summary: msg.clone(),
                action: RepairAction::None, // suppress blind A2DP reconnect loops!
                detected_unix_s: now_s,
                dismissed: false,
            });
            update_sub(&mut snap.subsystems, SubsystemKind::BtAudio, FaultSeverity::UserActionRequired, msg, "BTHUSB 16".to_string(), RepairAction::None);
        }
        snap.bthusb_auth_failed_macs = auth_macs;
    }

    // 5) Restore dismissal flags, last recovery timestamps, and detect new faults
    with_state(|st| {
        st.dismissed_keys.retain(|_, &mut ts| now_s.saturating_sub(ts) < 3600);
        for issue in &mut snap.issues {
            if st.dismissed_keys.contains_key(&issue.key) {
                issue.dismissed = true;
            }
        }
        for sub in &mut snap.subsystems {
            if let Some(ts) = st.last_recovery_ts.get(&sub.kind) {
                sub.last_recovery_ts = ts.clone();
            }
        }
        let cur_keys: Vec<String> = snap
            .issues
            .iter()
            .filter(|i| !i.dismissed && i.severity.is_active_fault())
            .map(|i| i.key.clone())
            .collect();
        if let Some(new_issue) = snap.issues.iter().find(|i| {
            !i.dismissed && i.severity.is_active_fault() && !st.prev_fault_keys.contains(&i.key)
        }) {
            snap.newly_detected_summary = Some(new_issue.summary.clone());
        }
        st.prev_fault_keys = cur_keys;
        snap.recent_log = st.ring_log.clone();
    });

    snap.last_scan_ms = crate::win32::qpc_now_ms() - scan_start_ms;
    snap
}

// ---------------------------------------------------------------------------
// Tier 2 Elevated One-Shot Repair (Explicit User Click ONLY)
// ---------------------------------------------------------------------------

pub fn launch_elevated_repair(action: &RepairAction) -> bool {
    let args = match action {
        RepairAction::Device { instance_id } => {
            if !is_allowed_instance_id(instance_id) {
                return false;
            }
            format!("--repair-device \"{}\"", instance_id)
        }
        RepairAction::ServiceBundle { id } => {
            if service_bundle_for(id).is_none() {
                return false;
            }
            format!("--repair-service {}", id)
        }
        _ => return false,
    };
    let mut exe_buf = [0u16; 520];
    let n = unsafe { GetModuleFileNameW(null_mut(), exe_buf.as_mut_ptr(), exe_buf.len() as u32) };
    if n == 0 {
        return false;
    }
    let exe_path = String::from_utf16_lossy(&exe_buf[..n as usize]);
    let verb = wide("runas");
    let wexe = wide(&exe_path);
    let wargs = wide(&args);
    let rc = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), wexe.as_ptr(), wargs.as_ptr(), null(), 0 /* SW_HIDE */) };
    (rc as isize) > 32
}

/// Executes CLI one-shot repair/audit modes BEFORE the single-instance mutex.
/// Returns `Some(exit_code)` when a CLI flag was handled, or `None` for normal WM launch.
pub fn run_cli_repair_if_requested() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        return None;
    }
    match args[1].as_str() {
        "--repair-audit" => {
            let report = format_live_audit_report();
            let _ = fs::write(config_dir().join("health-audit.txt"), &report);
            println!("{}", report);
            Some(0)
        }
        "--repair-service" => {
            let id = args.get(2).map(String::as_str).unwrap_or("");
            let Some(svcs) = service_bundle_for(id) else {
                return Some(2);
            };
            let mut all_ok = true;
            let mut msg = String::new();
            for s in svcs {
                match start_service_once(s) {
                    Ok(_) => {
                        let mut running = false;
                        for _ in 0..20 {
                            if query_service_state(s) == SvcState::Running {
                                running = true;
                                break;
                            }
                            thread::sleep(Duration::from_millis(200));
                        }
                        if !running {
                            all_ok = false;
                        }
                        msg.push_str(&format!("{}:{} ", s, if running { "OK" } else { "NOT_RUNNING" }));
                    }
                    Err(e) => {
                        all_ok = false;
                        msg.push_str(&format!("{}:ERR({}) ", s, e));
                    }
                }
            }
            let _ = fs::write(config_dir().join("health-repair.status"), &msg);
            Some(if all_ok { 0 } else { 1 })
        }
        "--repair-device" => {
            let target = args.get(2).map(String::as_str).unwrap_or("");
            if !is_allowed_instance_id(target) {
                return Some(2);
            }
            let live = enumerate_devnodes_by_classes(&["Keyboard", "Mouse", "HIDClass", "Bluetooth", "Net", "MEDIA", "AudioEndpoint"]);
            let Some(info) = live.into_iter().find(|d| d.instance_id.eq_ignore_ascii_case(target)) else {
                return Some(3);
            };
            if !is_allowed_repair_class(&info.class_name) {
                return Some(4);
            }
            let wtarget = wide(target);
            let mut dn = 0u32;
            let ok = unsafe {
                if CM_Locate_DevNodeW(&mut dn, wtarget.as_ptr(), 0) == 0 {
                    let _ = CM_Disable_DevNode(dn, 0);
                    thread::sleep(Duration::from_millis(450));
                    let _ = CM_Enable_DevNode(dn, 0);
                    thread::sleep(Duration::from_millis(450));
                    let _ = CM_Reenumerate_DevNode(dn, 0);
                    let mut st = 0u32;
                    let mut prob = 0u32;
                    CM_Get_DevNode_Status(&mut st, &mut prob, dn, 0) == 0
                        && ((st & DN_HAS_PROBLEM) == 0 || prob == 0)
                } else {
                    false
                }
            };
            let _ = fs::write(
                config_dir().join("health-repair.status"),
                if ok { format!("Recovered {}", target) } else { format!("Still failing {}", target) },
            );
            Some(if ok { 0 } else { 1 })
        }
        _ => None,
    }
}

pub fn format_live_audit_report() -> String {
    let mut s = String::with_capacity(2048);
    s.push_str("=== CAELESTIA-WM LIVE HEALTH AUDIT (READ-ONLY) ===\n");
    let devs = enumerate_devnodes_by_classes(&["Keyboard", "Mouse", "HIDClass", "Bluetooth", "Net", "MEDIA"]);
    let problems: Vec<&DevNodeInfo> = devs.iter().filter(|d| d.has_problem).collect();
    s.push_str(&format!("DevNodes scanned: {} | Problems: {}\n", devs.len(), problems.len()));
    for p in problems {
        s.push_str(&format!("  PROBLEM [{}] {} (Code {}) id={}\n", p.class_name, p.name, p.prob_code, p.instance_id));
    }
    s.push_str("Services:\n");
    for svc in [
        "TextInputManagementService", "hidserv", "bthserv", "BTAGService",
        "BthAvctpSvc", "AudioEndpointBuilder", "Audiosrv", "WlanSvc", "RmSvc",
    ] {
        s.push_str(&format!("  {} = {}\n", svc, query_service_state(svc).as_str()));
    }
    s.push_str(&format!(
        "Processes: ctfmon.exe={} TextInputHost.exe={} Shell_TrayWnd_responsive={}\n",
        find_process_running("ctfmon.exe"),
        find_process_running("TextInputHost.exe"),
        is_shell_tray_responsive()
    ));
    let (acc, rid, evts) = query_system_events_since(0, 86_400_000);
    s.push_str(&format!("EventLog EvtQuery(System): accessible={} newest_rid={} hits={}\n", acc, rid, evts.len()));
    for (sub, eid, msg, _) in evts.iter().take(10) {
        s.push_str(&format!("  [{} Id={}] {}\n", sub.title(), eid, msg));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_classifier_and_event_xml_tests() {
        assert_eq!(classify_devnode_problem(0, "HID Keyboard"), None);
        assert_eq!(classify_devnode_problem(CM_PROB_PHANTOM, "USB Mouse"), None);
        assert_eq!(classify_devnode_problem(CM_PROB_FAILED_START, "I2C HID Device").unwrap().0, FaultSeverity::NeedsElevation);
        assert_eq!(classify_devnode_problem(CM_PROB_DISABLED, "Synaptics TouchPad").unwrap().0, FaultSeverity::Warning);
        assert_eq!(classify_service_error(5), FaultSeverity::NeedsElevation);
        assert_eq!(classify_service_error(1053), FaultSeverity::Warning);

        let bth16_xml = "<Event><System><Provider Name='BTHUSB'/><EventID>16</EventID><EventRecordID>991</EventRecordID></System><EventData><Data>The mutual authentication between the local Bluetooth adapter and a device with Bluetooth adapter address (e4:61:f4:2c:1e:55) failed.</Data></EventData></Event>";
        let hit = classify_system_event_xml(bth16_xml).unwrap();
        assert_eq!(hit.0, SubsystemKind::BtAudio);
        assert_eq!(hit.1, 16);
        assert_eq!(hit.3, Some(0xE461F42C1E55));
        assert!(hit.2.contains("reset/re-pair"));
    }

    #[test]
    fn repair_allow_list_and_service_bundle_tests() {
        assert!(is_allowed_repair_class("Keyboard"));
        assert!(is_allowed_repair_class("Mouse"));
        assert!(is_allowed_repair_class("HIDClass"));
        assert!(is_allowed_repair_class("Bluetooth"));
        assert!(is_allowed_repair_class("Net"));
        assert!(!is_allowed_repair_class("Display"));
        assert!(!is_allowed_repair_class("DiskDrive"));
        assert!(!is_allowed_repair_class("SCSIAdapter"));
        assert!(!is_allowed_repair_class("System"));

        assert!(is_allowed_instance_id(r"ACPI\PNP0303\4&1234&0"));
        assert!(is_allowed_instance_id(r"USB\VID_8087&PID_07DC\6&27a0b2a2&0&5"));
        assert!(!is_allowed_instance_id(r"ROOT\SYSTEM\0000"));
        assert!(!is_allowed_instance_id(r"DISPLAY\INT0800\1"));
        assert!(!is_allowed_instance_id(r"DISKDRIVE\NVME\0"));
        assert!(!is_allowed_instance_id(r#"ACPI\PNP0303\1"; calc.exe"#));
        assert!(!is_allowed_instance_id(""));

        assert_eq!(service_bundle_for("audio").unwrap(), vec!["AudioEndpointBuilder", "Audiosrv"]);
        assert_eq!(service_bundle_for("bluetooth").unwrap(), vec!["bthserv", "BTAGService", "BthAvctpSvc"]);
        assert!(service_bundle_for("arbitrary_svc").is_none());
    }

    #[test]
    fn circuit_breaker_and_backoff_tests() {
        let mut cb = CircuitBreaker::new();
        assert!(cb.can_attempt("dev:1", 1000, 2, 300));
        cb.record_attempt("dev:1", 1000);
        // Backoff 30s after first attempt
        assert!(!cb.can_attempt("dev:1", 1010, 2, 300));
        assert!(cb.can_attempt("dev:1", 1035, 2, 300));
        cb.record_attempt("dev:1", 1035);
        // Max 2/hour reached -> blocked
        assert!(!cb.can_attempt("dev:1", 1500, 2, 300));
        // Reset on verified recovery
        cb.record_recovered("dev:1");
        assert!(cb.can_attempt("dev:1", 1500, 2, 300));
    }
}
