use crate::ffi::*;
use core::ffi::c_void;
use std::fs;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

const WM_APP_PROBE_KEY: UINT = WM_APP + 20;
const WM_APP_PROBE_HID: UINT = WM_APP + 21;
const ID_PROBE_SKIP: usize = 501;
const ID_PROBE_SAVE: usize = 502;
const ID_PROBE_CANCEL: usize = 503;

const COL_BG: COLORREF = rgb(24, 24, 37);
const COL_CARD: COLORREF = rgb(30, 30, 46);
const COL_SURFACE2: COLORREF = rgb(43, 43, 64);
const COL_BORDER: COLORREF = rgb(69, 71, 90);
const COL_TEXT: COLORREF = rgb(205, 214, 244);
const COL_MUTED: COLORREF = rgb(166, 173, 200);
const COL_ACCENT: COLORREF = rgb(203, 166, 247);
const COL_ON_ACCENT: COLORREF = rgb(17, 17, 27);
const COL_SUCCESS: COLORREF = rgb(166, 227, 161);

#[derive(Clone, Debug)]
pub struct HardwareProbeResult {
    pub device_model: String,
    pub fn_lock_detected: bool,
    pub brightness_down: String,
    pub brightness_up: String,
    pub volume_down: String,
    pub volume_up: String,
    pub volume_mute: String,
}

pub fn default_probe_result() -> HardwareProbeResult {
    HardwareProbeResult {
        device_model: detect_device_model(),
        fn_lock_detected: false,
        brightness_down: "auto".to_string(),
        brightness_up: "auto".to_string(),
        volume_down: "vk:0xAE".to_string(),
        volume_up: "vk:0xAF".to_string(),
        volume_mute: "vk:0xAD".to_string(),
    }
}

fn read_hklm_bios_str(hkey: HKEY, name: &str) -> String {
    unsafe {
        let mut ty: DWORD = 0;
        let mut buf = vec![0u16; 128];
        let mut cb = (buf.len() * 2) as DWORD;
        if RegQueryValueExW(
            hkey,
            to_wide(name).as_ptr(),
            null_mut(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut cb,
        ) == 0
        {
            from_wide(&buf).trim().to_string()
        } else {
            String::new()
        }
    }
}

pub fn detect_device_model() -> String {
    unsafe {
        let mut hkey: HKEY = null_mut();
        let sub = to_wide("HARDWARE\\DESCRIPTION\\System\\BIOS");
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hkey) == 0 {
            let mfg = read_hklm_bios_str(hkey, "SystemManufacturer");
            let prod = read_hklm_bios_str(hkey, "SystemProductName");
            RegCloseKey(hkey);
            let combined = format!("{} {}", mfg, prod).trim().to_string();
            if !combined.is_empty() {
                return combined;
            }
        }
    }
    "Generic Windows PC".to_string()
}

pub fn save_hardware_keys_to_yaml(target_dir: &Path, res: &HardwareProbeResult) -> Result<(), String> {
    let _ = fs::create_dir_all(target_dir);
    let yaml_path = target_dir.join("config.yaml");
    let hw_block = format!(
        "hardware_keys:\n  fn_lock_detected: {}\n  replace_native_osd: true\n  device_model: \"{}\"\n  volume_up: \"{}\"\n  volume_down: \"{}\"\n  volume_mute: \"{}\"\n  media_next: \"vk:0xB0\"\n  media_prev: \"vk:0xB1\"\n  media_play_pause: \"vk:0xB3\"\n  brightness_up: \"{}\"\n  brightness_down: \"{}\"\n\n",
        res.fn_lock_detected,
        res.device_model.replace('"', "'"),
        res.volume_up,
        res.volume_down,
        res.volume_mute,
        res.brightness_up,
        res.brightness_down
    );

    if let Ok(existing) = fs::read_to_string(&yaml_path) {
        let mut out = String::with_capacity(existing.len() + 256);
        let mut in_hw = false;
        let mut replaced = false;
        for line in existing.lines() {
            let trimmed = line.trim();
            let is_top = !line.starts_with(' ') && !line.starts_with('\t') && !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed.ends_with(':');
            if is_top {
                if trimmed == "hardware_keys:" {
                    in_hw = true;
                    if !replaced {
                        out.push_str(&hw_block);
                        replaced = true;
                    }
                    continue;
                } else {
                    in_hw = false;
                }
            }
            if !in_hw {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !replaced {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&hw_block);
        }
        fs::write(&yaml_path, out).map_err(|e| format!("Failed updating config.yaml: {}", e))?;
    } else {
        let starter = format!(
            "# Caelestia-WM Unified Configuration\n\ngeneral:\n  workspaces: 5\n  gap_outer: 8\n  gap_inner: 8\n  focus_follows_mouse: true\n  ffm_delay_ms: 35\n  lock_tiled_drag: true\n  suppress_native_snap: true\n  tile_system_apps: true\n  block_win_z: true\n  block_win_a: true\n  pass_win_v_clipboard: true\n  dock_enabled: true\n\n{}\n",
            hw_block.trim_end()
        );
        fs::write(&yaml_path, starter).map_err(|e| format!("Failed creating config.yaml: {}", e))?;
    }

    unsafe {
        let cls = to_wide("CaelestiaMainMsgWnd");
        let mh = FindWindowExW(HWND_MESSAGE, null_mut(), cls.as_ptr(), null());
        if !mh.is_null() {
            PostMessageW(mh, 0x8025 /* WM_APP_RELOAD_CFG */, 0, 0);
        }
    }
    Ok(())
}

pub fn ensure_hardware_keys_in_yaml(target_dir: &Path) {
    let yaml_path = target_dir.join("config.yaml");
    if !yaml_path.is_file() {
        let def = default_probe_result();
        let _ = save_hardware_keys_to_yaml(target_dir, &def);
    }
}

static PROBE_TARGET_HWND: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static PROBE_HOOK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static HIDP_FUNC: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static PROBE_ACTIVE: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn probe_kb_proc(n_code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if n_code >= 0 && lp != 0 && PROBE_ACTIVE.load(Ordering::Relaxed) {
        let msg = wp as u32;
        if msg == 0x0100 || msg == 0x0104 {
            let k = &*(lp as *const KBDLLHOOKSTRUCT);
            let vk = k.vkCode;
            // Ignore modifiers and WinMask sentinel
            if !matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0xA0..=0xA5 | 0xE8) {
                let target = PROBE_TARGET_HWND.load(Ordering::Relaxed) as HWND;
                if !target.is_null() {
                    PostMessageW(target, WM_APP_PROBE_KEY, vk as WPARAM, k.scanCode as LPARAM);
                    // Swallow hardware media/brightness/F-key while probing so desktop stays steady
                    if vk != 0x1B && vk != 0x0D {
                        return 1;
                    }
                }
            }
        }
    }
    CallNextHookEx(PROBE_HOOK.load(Ordering::Relaxed) as HANDLE, n_code, wp, lp)
}

struct ProbeDlgState {
    hwnd: HWND,
    dpi: i32,
    font_title: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    br_bg: HBRUSH,
    btn_skip: HWND,
    btn_save: HWND,
    btn_cancel: HWND,
    step: usize,
    res: HardwareProbeResult,
    last_captured: String,
    accepted: bool,
    closed: bool,
}

fn step_prompt(step: usize) -> (&'static str, &'static str) {
    match step {
        0 => ("Step 1 of 6 — Brightness Down", "Press your Brightness Down key (e.g. Fn + F4 / Sun-), or click Skip to keep Auto/HID."),
        1 => ("Step 2 of 6 — Brightness Up", "Press your Brightness Up key (e.g. Fn + F5 / Sun+), or click Skip to keep Auto/HID."),
        2 => ("Step 3 of 6 — Volume Down", "Press your Volume Down key (e.g. Fn + F11 / Vol-), or click Skip to keep Standard (vk:0xAE)."),
        3 => ("Step 4 of 6 — Volume Up", "Press your Volume Up key (e.g. Fn + F12 / Vol+), or click Skip to keep Standard (vk:0xAF)."),
        4 => ("Step 5 of 6 — Mute", "Press your Volume Mute key (e.g. Fn + F10 / Mute), or click Skip to keep Standard (vk:0xAD)."),
        5 => ("Step 6 of 6 — Fn Lock Check", "Press F5 WITHOUT holding Fn to test if Fn-Lock is active (or click Skip)."),
        _ => ("Hardware Probe Complete", "Detected bindings are ready. Click 'Save & Close' to write config.yaml."),
    }
}

fn format_vk_scan(vk: u32, scan: u32) -> String {
    if vk != 0 && vk != 0xFF {
        format!("vk:0x{:02X}", vk)
    } else {
        format!("scan:0x{:04X}", scan)
    }
}

fn scale(dpi: i32, px: i32) -> i32 {
    (px * dpi + 48) / 96
}

unsafe fn mk_font(dpi: i32, px: i32, weight: i32) -> HFONT {
    CreateFontW(
        -scale(dpi, px),
        0, 0, 0,
        weight,
        0, 0, 0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        DEFAULT_PITCH,
        to_wide("Segoe UI").as_ptr(),
    )
}

unsafe extern "system" fn probe_wnd_proc(hwnd: HWND, msg: UINT, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, -21) as *mut ProbeDlgState;
    match msg {
        WM_CREATE => {
            let cs_first = *(lp as *const LPVOID);
            let st = &mut *(cs_first as *mut ProbeDlgState);
            st.hwnd = hwnd;
            SetWindowLongPtrW(hwnd, -21, cs_first as isize);

            let rid = RAWINPUTDEVICE {
                usUsagePage: 0x0C,
                usUsage: 0x01,
                dwFlags: 0x0000_0100, // RIDEV_INPUTSINK
                hwndTarget: hwnd,
            };
            let _ = RegisterRawInputDevices(&rid, 1, core::mem::size_of::<RAWINPUTDEVICE>() as UINT);

            let mk_b = |id: usize, txt: &str| -> HWND {
                let h = CreateWindowExW(
                    0,
                    to_wide("BUTTON").as_ptr(),
                    to_wide(txt).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
                    0, 0, 10, 10,
                    hwnd,
                    id as HMENU,
                    GetModuleHandleW(null()),
                    null_mut(),
                );
                SendMessageW(h, WM_SETFONT, st.font_body as WPARAM, 1);
                h
            };
            st.btn_cancel = mk_b(ID_PROBE_CANCEL, "Cancel");
            st.btn_skip = mk_b(ID_PROBE_SKIP, "Skip / Auto");
            st.btn_save = mk_b(ID_PROBE_SAVE, "Save & Close");

            let mut cli = RECT::default();
            GetClientRect(hwnd, &mut cli);
            let w = cli.right - cli.left;
            let d = st.dpi;
            let m = scale(d, 20);
            let by = cli.bottom - scale(d, 56);
            let bh = scale(d, 36);
            SetWindowPos(st.btn_cancel, null_mut(), m, by, scale(d, 96), bh, SWP_NOZORDER);
            SetWindowPos(st.btn_skip, null_mut(), w - m - scale(d, 136) - scale(d, 10) - scale(d, 118), by, scale(d, 118), bh, SWP_NOZORDER);
            SetWindowPos(st.btn_save, null_mut(), w - m - scale(d, 136), by, scale(d, 136), bh, SWP_NOZORDER);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            if !ptr.is_null() {
                let st = &*ptr;
                let mut ps: PAINTSTRUCT = core::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut cli = RECT::default();
                GetClientRect(hwnd, &mut cli);
                FillRect(hdc, &cli, st.br_bg);
                let d = st.dpi;
                let m = scale(d, 20);

                let br_card = CreateSolidBrush(COL_CARD);
                let pen = CreatePen(PS_SOLID, 1, COL_BORDER);
                let ob = SelectObject(hdc, br_card as HGDIOBJ);
                let op = SelectObject(hdc, pen as HGDIOBJ);
                RoundRect(hdc, m, scale(d, 18), cli.right - m, scale(d, 250), scale(d, 12), scale(d, 12));
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
                DeleteObject(br_card as HGDIOBJ);
                DeleteObject(pen as HGDIOBJ);

                SetBkMode(hdc, TRANSPARENT);
                let (title, body) = step_prompt(st.step);

                SelectObject(hdc, st.font_small as HGDIOBJ);
                SetTextColor(hdc, COL_ACCENT);
                let mut rc0 = RECT { left: m + scale(d, 16), top: scale(d, 28), right: cli.right - m - scale(d, 16), bottom: scale(d, 48) };
                let dev_line = format!("Device: {}", st.res.device_model);
                DrawTextW(hdc, to_wide(&dev_line).as_ptr(), -1, &mut rc0, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

                SelectObject(hdc, st.font_title as HGDIOBJ);
                SetTextColor(hdc, COL_TEXT);
                let mut rc1 = RECT { left: m + scale(d, 16), top: scale(d, 52), right: cli.right - m - scale(d, 16), bottom: scale(d, 82) };
                DrawTextW(hdc, to_wide(title).as_ptr(), -1, &mut rc1, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

                SelectObject(hdc, st.font_body as HGDIOBJ);
                SetTextColor(hdc, COL_MUTED);
                let mut rc2 = RECT { left: m + scale(d, 16), top: scale(d, 88), right: cli.right - m - scale(d, 16), bottom: scale(d, 138) };
                DrawTextW(hdc, to_wide(body).as_ptr(), -1, &mut rc2, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);

                SelectObject(hdc, st.font_small as HGDIOBJ);
                SetTextColor(hdc, if st.step >= 6 { COL_SUCCESS } else { COL_TEXT });
                let summary = format!(
                    "Bright-: {}   Bright+: {}   Vol-: {}   Vol+: {}   Mute: {}\nFn-Lock: {}   Last input: {}",
                    st.res.brightness_down,
                    st.res.brightness_up,
                    st.res.volume_down,
                    st.res.volume_up,
                    st.res.volume_mute,
                    if st.res.fn_lock_detected { "Detected" } else { "Standard (Hold Fn)" },
                    if st.last_captured.is_empty() { "Waiting for keypress..." } else { &st.last_captured }
                );
                let mut rc3 = RECT { left: m + scale(d, 16), top: scale(d, 152), right: cli.right - m - scale(d, 16), bottom: scale(d, 238) };
                DrawTextW(hdc, to_wide(&summary).as_ptr(), -1, &mut rc3, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX);

                EndPaint(hwnd, &ps);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DRAWITEM => {
            if !ptr.is_null() {
                let st = &*ptr;
                let dis = &*(lp as *const DRAWITEMSTRUCT);
                let id = dis.CtlID as usize;
                let pressed = (dis.itemState & ODS_SELECTED) != 0;
                let is_primary = id == ID_PROBE_SAVE;
                let fill = if is_primary { COL_ACCENT } else if pressed { COL_SURFACE2 } else { COL_CARD };
                let border = if is_primary { COL_ACCENT } else { COL_BORDER };
                let col_t = if is_primary { COL_ON_ACCENT } else { COL_TEXT };
                let br = CreateSolidBrush(fill);
                let pen = CreatePen(PS_SOLID, 1, border);
                let ob = SelectObject(dis.hDC, br as HGDIOBJ);
                let op = SelectObject(dis.hDC, pen as HGDIOBJ);
                let mut r = dis.rcItem;
                r.right -= 1;
                r.bottom -= 1;
                RoundRect(dis.hDC, r.left, r.top, r.right, r.bottom, scale(st.dpi, 10), scale(st.dpi, 10));
                SelectObject(dis.hDC, ob);
                SelectObject(dis.hDC, op);
                DeleteObject(br as HGDIOBJ);
                DeleteObject(pen as HGDIOBJ);
                let len = GetWindowTextLengthW(dis.hwndItem);
                let mut buf = vec![0u16; (len.max(0) as usize) + 2];
                let n = GetWindowTextW(dis.hwndItem, buf.as_mut_ptr(), buf.len() as i32);
                let lbl = from_wide(&buf[..(n.max(0) as usize)]);
                SetBkMode(dis.hDC, TRANSPARENT);
                SetTextColor(dis.hDC, col_t);
                SelectObject(dis.hDC, st.font_body as HGDIOBJ);
                DrawTextW(dis.hDC, to_wide(&lbl).as_ptr(), -1, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                return TRUE as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        0x00FF /* WM_INPUT */ => {
            if !ptr.is_null() && lp != 0 && PROBE_ACTIVE.load(Ordering::Relaxed) {
                let mut sz = 0u32;
                let hdr_sz = core::mem::size_of::<RAWINPUTHEADER>() as UINT;
                GetRawInputData(lp as HANDLE, 0x1000_0003, null_mut(), &mut sz, hdr_sz);
                if sz >= hdr_sz && sz <= 2048 {
                    let mut buf = vec![0u8; sz as usize];
                    if GetRawInputData(lp as HANDLE, 0x1000_0003, buf.as_mut_ptr() as LPVOID, &mut sz, hdr_sz) == sz {
                        let hdr = &*(buf.as_ptr() as *const RAWINPUTHEADER);
                        if hdr.dwType == 2 && buf.len() >= (hdr_sz as usize) + 8 {
                            let hp = buf.as_ptr().add(hdr_sz as usize);
                            let dw_sz = u32::from_le_bytes([*hp, *hp.add(1), *hp.add(2), *hp.add(3)]);
                            let dw_cnt = u32::from_le_bytes([*hp.add(4), *hp.add(5), *hp.add(6), *hp.add(7)]);
                            let raw_off = (hdr_sz as usize) + 8;
                            if dw_sz > 0 && dw_cnt > 0 && buf.len() >= raw_off + (dw_sz as usize) {
                                let mut pp_sz = 0u32;
                                GetRawInputDeviceInfoW(hdr.hDevice, 0x2000_0005, null_mut(), &mut pp_sz);
                                type FnHid = unsafe extern "system" fn(i32, u16, u16, *mut u16, *mut u32, *const u8, *mut u8, u32) -> i32;
                                let mut fp = HIDP_FUNC.load(Ordering::Relaxed);
                                if fp == 0 {
                                    let hm = LoadLibraryW(to_wide("hid.dll").as_ptr());
                                    if !hm.is_null() {
                                        let p = GetProcAddress(hm, b"HidP_GetUsages\0".as_ptr());
                                        if !p.is_null() {
                                            fp = p as usize;
                                            HIDP_FUNC.store(fp, Ordering::Relaxed);
                                        }
                                    }
                                }
                                if fp != 0 && pp_sz > 0 && pp_sz <= 65536 {
                                    let mut pp = vec![0u8; pp_sz as usize];
                                    if GetRawInputDeviceInfoW(hdr.hDevice, 0x2000_0005, pp.as_mut_ptr() as LPVOID, &mut pp_sz) == pp_sz {
                                        let hidp: FnHid = core::mem::transmute(fp);
                                        let mut usages = [0u16; 8];
                                        let mut cnt = 8u32;
                                        let pkt = buf.as_ptr().add(raw_off) as *mut u8;
                                        if hidp(0, 0x0C, 0, usages.as_mut_ptr(), &mut cnt, pp.as_ptr(), pkt, dw_sz) >= 0 && cnt > 0 && usages[0] != 0 {
                                            PostMessageW(hwnd, WM_APP_PROBE_HID, usages[0] as WPARAM, 0);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            0
        }
        WM_APP_PROBE_KEY | WM_APP_PROBE_HID => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let spec = if msg == WM_APP_PROBE_HID {
                    format!("hid:0x{:04X}", wp as u16)
                } else {
                    format_vk_scan(wp as u32, lp as u32)
                };
                if msg == WM_APP_PROBE_KEY && wp as u32 == 0x1B {
                    st.closed = true;
                    DestroyWindow(hwnd);
                    return 0;
                }
                match st.step {
                    0 => { st.res.brightness_down = spec.clone(); st.step = 1; }
                    1 => { st.res.brightness_up = spec.clone(); st.step = 2; }
                    2 => { st.res.volume_down = spec.clone(); st.step = 3; }
                    3 => { st.res.volume_up = spec.clone(); st.step = 4; }
                    4 => { st.res.volume_mute = spec.clone(); st.step = 5; }
                    5 => {
                        st.res.fn_lock_detected = !(msg == WM_APP_PROBE_KEY && wp as u32 == 0x74);
                        st.step = 6;
                    }
                    _ => {}
                }
                st.last_captured = spec;
                InvalidateRect(hwnd, null(), FALSE);
            }
            0
        }
        WM_COMMAND => {
            if !ptr.is_null() {
                let st = &mut *ptr;
                let id = (wp & 0xFFFF) as usize;
                let code = ((wp >> 16) & 0xFFFF) as UINT;
                if code == BN_CLICKED {
                    match id {
                        ID_PROBE_SKIP => {
                            if st.step < 6 {
                                st.step += 1;
                                st.last_captured = "Kept default/auto".to_string();
                                InvalidateRect(hwnd, null(), FALSE);
                            }
                        }
                        ID_PROBE_SAVE => {
                            st.accepted = true;
                            st.closed = true;
                            DestroyWindow(hwnd);
                        }
                        ID_PROBE_CANCEL => {
                            st.accepted = false;
                            st.closed = true;
                            DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
            }
            0
        }
        WM_CLOSE => {
            if !ptr.is_null() {
                (&mut *ptr).closed = true;
            }
            DestroyWindow(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn run_probe_dialog(owner: HWND, target_dir: &Path) -> Option<HardwareProbeResult> {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide("CaelestiaProbeDlg");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(probe_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR),
            hbrBackground: CreateSolidBrush(COL_BG),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);

        let dpi = if !owner.is_null() {
            let d = GetDpiForWindow(owner) as i32;
            if d > 0 { d } else { 96 }
        } else {
            96
        };
        let w = scale(dpi, 510);
        let h = scale(dpi, 355);
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);

        let mut st = ProbeDlgState {
            hwnd: null_mut(),
            dpi,
            font_title: mk_font(dpi, 16, FW_BOLD),
            font_body: mk_font(dpi, 12, FW_NORMAL),
            font_small: mk_font(dpi, 11, FW_SEMIBOLD),
            br_bg: CreateSolidBrush(COL_BG),
            btn_skip: null_mut(),
            btn_save: null_mut(),
            btn_cancel: null_mut(),
            step: 0,
            res: default_probe_result(),
            last_captured: String::new(),
            accepted: false,
            closed: false,
        };

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            to_wide("Caelestia — Hardware Fn / Media Key Probe").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            (sx - w) / 2,
            (sy - h) / 2,
            w,
            h,
            owner,
            null_mut(),
            hinst,
            &mut st as *mut ProbeDlgState as LPVOID,
        );
        if hwnd.is_null() {
            return None;
        }

        PROBE_TARGET_HWND.store(hwnd as usize, Ordering::Relaxed);
        PROBE_ACTIVE.store(true, Ordering::Release);
        let hook = SetWindowsHookExW(13 /* WH_KEYBOARD_LL */, probe_kb_proc as *const c_void, hinst, 0);
        PROBE_HOOK.store(hook as usize, Ordering::Relaxed);
        if !owner.is_null() {
            EnableWindow(owner, FALSE);
        }

        let mut msg: MSG = core::mem::zeroed();
        while !st.closed && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        PROBE_ACTIVE.store(false, Ordering::Release);
        PROBE_TARGET_HWND.store(0, Ordering::Relaxed);
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
        PROBE_HOOK.store(0, Ordering::Relaxed);
        if !owner.is_null() {
            EnableWindow(owner, TRUE);
            SetWindowPos(owner, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }

        DeleteObject(st.br_bg as HGDIOBJ);
        DeleteObject(st.font_title as HGDIOBJ);
        DeleteObject(st.font_body as HGDIOBJ);
        DeleteObject(st.font_small as HGDIOBJ);

        if st.accepted {
            let _ = save_hardware_keys_to_yaml(target_dir, &st.res);
            Some(st.res)
        } else {
            None
        }
    }
}
