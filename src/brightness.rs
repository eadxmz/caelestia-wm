#![allow(dead_code, non_snake_case)]
//! Push-based native COM `WmiMonitorBrightnessEvent` listener for hardware
//! `Fn + Brightness` keys (Dell EC/ACPI -> `monitor.sys` -> `root\WMI`).
//! Zero PowerShell, zero polling, ~0.0% idle CPU.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

use crate::win32::{
    make_guid, wide, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, Guid, Hresult, Hwnd,
    PostMessageW, MAIN_HWND, WM_APP_BRIGHTNESS_CHANGED,
};

#[link(name = "oleaut32")]
extern "system" {
    fn SysAllocString(psz: *const u16) -> *mut u16;
    fn SysFreeString(bstr: *mut u16);
    fn VariantClear(pvarg: *mut Variant) -> Hresult;
}

#[repr(C)]
struct Variant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    data: [u8; 16],
}

impl Default for Variant {
    fn default() -> Self {
        Self { vt: 0, r1: 0, r2: 0, r3: 0, data: [0u8; 16] }
    }
}

const CLSCTX_INPROC_SERVER: u32 = 1;
const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;
const RPC_C_AUTHN_LEVEL_CALL: u32 = 3;
const RPC_C_IMP_LEVEL_IMPERSONATE: u32 = 3;
const EOAC_NONE: u32 = 0;
const WBEM_FLAG_FORWARD_ONLY: i32 = 0x20;
const WBEM_FLAG_RETURN_IMMEDIATELY: i32 = 0x10;
const WBEM_S_NO_ERROR: i32 = 0;
const WBEM_S_TIMEDOUT: i32 = 0x0004_0004;

// {4590F811-1D3A-11D0-891F-00AA004B2E24}
const CLSID_WBEM_LOCATOR: Guid = make_guid(0x4590_F811, 0x1D3A, 0x11D0, [0x89, 0x1F, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);
// {DC12A687-737F-11CF-884D-00AA004B2E24}
const IID_IWBEM_LOCATOR: Guid = make_guid(0xDC12_A687, 0x737F, 0x11CF, [0x88, 0x4D, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);

static BRIGHT_STOP: AtomicBool = AtomicBool::new(false);
static LAST_SELF_BRIGHT_MS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn mark_self_brightness_set(now_ms: f64) {
    LAST_SELF_BRIGHT_MS.store(now_ms.to_bits(), Ordering::Release);
}

#[inline]
pub fn last_self_brightness_ms() -> f64 {
    f64::from_bits(LAST_SELF_BRIGHT_MS.load(Ordering::Acquire))
}

/// Pure decoder for the `Brightness` property VARIANT from `WmiMonitorBrightnessEvent`.
#[inline]
pub fn parse_brightness_variant(vt: u16, data: &[u8; 16]) -> Option<u32> {
    match vt {
        17 /* VT_UI1 */ => Some((data[0] as u32).min(100)),
        2 /* VT_I2 */ => Some(i16::from_le_bytes([data[0], data[1]]).clamp(0, 100) as u32),
        3 /* VT_I4 */ => Some(i32::from_le_bytes([data[0], data[1], data[2], data[3]]).clamp(0, 100) as u32),
        19 /* VT_UI4 */ => Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]).min(100)),
        _ => None,
    }
}

/// Pure feedback-loop guard: suppress echo OSD when `caelestia-wm` itself just set
/// the exact same brightness level within the last 280 ms. Always emit for real
/// external `Fn + Brightness` presses (including 0% / 100% clamps).
#[inline]
pub fn should_emit_external_brightness_ui(
    last_self_ms: f64,
    now_ms: f64,
    cur_pct: Option<u32>,
    new_pct: u32,
) -> bool {
    let dt = now_ms - last_self_ms;
    if last_self_ms > 0.0 && dt >= 0.0 && dt < 280.0 && cur_pct == Some(new_pct) {
        return false;
    }
    true
}

#[inline]
unsafe fn com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let vt = *(obj as *const *const usize);
    let rel: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
    let _ = rel(obj);
}

struct Bstr(*mut u16);

impl Bstr {
    unsafe fn new(s: &str) -> Self {
        let w = wide(s);
        Self(SysAllocString(w.as_ptr()))
    }
    fn as_ptr(&self) -> *mut u16 {
        self.0
    }
}

impl Drop for Bstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { SysFreeString(self.0); }
        }
    }
}

/// Spawns the lightweight sleeping COM thread watching `WmiMonitorBrightnessEvent`.
pub fn spawn_brightness_watcher() -> JoinHandle<()> {
    BRIGHT_STOP.store(false, Ordering::Release);
    thread::Builder::new()
        .name("caelestia-bri-wmi".into())
        .spawn(|| unsafe {
            let _ = CoInitializeEx(null_mut(), 0 /* COINIT_MULTITHREADED */);
            let mut loc: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_WBEM_LOCATOR,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IWBEM_LOCATOR,
                &mut loc,
            );
            if hr != 0 || loc.is_null() {
                return;
            }

            let ns = Bstr::new(r"ROOT\WMI");
            let mut svc: *mut c_void = null_mut();
            let loc_vt = *(loc as *const *const usize);
            // IWbemLocator::ConnectServer is vtable index 3.
            let connect: unsafe extern "system" fn(
                *mut c_void,
                *mut u16,
                *mut u16,
                *mut u16,
                *mut u16,
                i32,
                *mut u16,
                *mut c_void,
                *mut *mut c_void,
            ) -> Hresult = std::mem::transmute(*loc_vt.add(3));
            let hr_c = connect(
                loc,
                ns.as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut svc,
            );
            com_release(loc);
            if hr_c != 0 || svc.is_null() {
                return;
            }

            let _ = CoSetProxyBlanket(
                svc,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                null_mut(),
                EOAC_NONE,
            );

            let lang = Bstr::new("WQL");
            let query = Bstr::new("SELECT * FROM WmiMonitorBrightnessEvent");
            let mut enumerator: *mut c_void = null_mut();
            let svc_vt = *(svc as *const *const usize);
            // IWbemServices::ExecNotificationQuery is vtable index 22.
            let exec_notif: unsafe extern "system" fn(
                *mut c_void,
                *mut u16,
                *mut u16,
                i32,
                *mut c_void,
                *mut *mut c_void,
            ) -> Hresult = std::mem::transmute(*svc_vt.add(22));
            let hr_q = exec_notif(
                svc,
                lang.as_ptr(),
                query.as_ptr(),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                null_mut(),
                &mut enumerator,
            );
            if hr_q != 0 || enumerator.is_null() {
                com_release(svc);
                return;
            }

            let enum_vt = *(enumerator as *const *const usize);
            // IEnumWbemClassObject::Next is vtable index 4.
            let next_fn: unsafe extern "system" fn(
                *mut c_void,
                i32,
                u32,
                *mut *mut c_void,
                *mut u32,
            ) -> Hresult = std::mem::transmute(*enum_vt.add(4));
            let prop_name = wide("Brightness");

            while !BRIGHT_STOP.load(Ordering::Acquire) {
                let mut obj: *mut c_void = null_mut();
                let mut returned = 0u32;
                let hr_n = next_fn(enumerator, 2000, 1, &mut obj, &mut returned);
                if hr_n == WBEM_S_TIMEDOUT || returned == 0 || obj.is_null() {
                    if hr_n != WBEM_S_NO_ERROR && hr_n != WBEM_S_TIMEDOUT {
                        // Brief backoff if WMI restarted/denied; stop loop exits cleanly.
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                    continue;
                }
                let obj_vt = *(obj as *const *const usize);
                // IWbemClassObject::Get is vtable index 4.
                let get_fn: unsafe extern "system" fn(
                    *mut c_void,
                    *const u16,
                    i32,
                    *mut Variant,
                    *mut i32,
                    *mut i32,
                ) -> Hresult = std::mem::transmute(*obj_vt.add(4));
                let mut val = Variant::default();
                let hr_g = get_fn(obj, prop_name.as_ptr(), 0, &mut val, null_mut(), null_mut());
                if hr_g == 0 {
                    if let Some(pct) = parse_brightness_variant(val.vt, &val.data) {
                        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
                        if !mh.is_null() {
                            let _ = PostMessageW(mh, WM_APP_BRIGHTNESS_CHANGED, pct as usize, 0);
                        }
                    }
                }
                let _ = VariantClear(&mut val);
                com_release(obj);
            }

            com_release(enumerator);
            com_release(svc);
        })
        .expect("spawn brightness watcher")
}

pub fn stop_brightness_watcher() {
    BRIGHT_STOP.store(true, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_variant_and_echo_guard_tests() {
        let mut d = [0u8; 16];
        d[0] = 63;
        assert_eq!(parse_brightness_variant(17, &d), Some(63));
        d[0] = 150;
        assert_eq!(parse_brightness_variant(17, &d), Some(100));
        let i4 = 42i32.to_le_bytes();
        d[0..4].copy_from_slice(&i4);
        assert_eq!(parse_brightness_variant(3, &d), Some(42));
        assert_eq!(parse_brightness_variant(8, &d), None); // unsupported VT_BSTR

        // Echo within 280ms of self-set with identical pct is suppressed
        assert!(!should_emit_external_brightness_ui(1000.0, 1080.0, Some(50), 50));
        // Real external Fn+Brightness press with changed pct emits immediately
        assert!(should_emit_external_brightness_ui(1000.0, 1080.0, Some(50), 55));
        // External Fn+Brightness at clamp (100% -> 100%) after cooldown still emits OSD
        assert!(should_emit_external_brightness_ui(1000.0, 1600.0, Some(100), 100));
    }
}
