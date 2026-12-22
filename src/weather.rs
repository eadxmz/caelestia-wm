#![allow(dead_code)]
//! Lightweight opt-in native WinHTTP weather fetcher (zero PowerShell, zero
//! threads/sockets/RAM when `bar.weather.enabled == false`).

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::WeatherConfig;
use crate::win32::{wide, Hwnd, PostMessageW, MAIN_HWND, WM_APP_NET_READY};

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        bypass: *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpConnect(
        session: *mut c_void,
        server_name: *const u16,
        server_port: u16,
        reserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        connect: *mut c_void,
        verb: *const u16,
        object_name: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSetTimeouts(
        handle: *mut c_void,
        resolve_ms: i32,
        connect_ms: i32,
        send_ms: i32,
        receive_ms: i32,
    ) -> i32;
    fn WinHttpSendRequest(
        req: *mut c_void,
        headers: *const u16,
        headers_len: u32,
        optional: *mut c_void,
        optional_len: u32,
        total_len: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(req: *mut c_void, reserved: *mut c_void) -> i32;
    fn WinHttpReadData(req: *mut c_void, buf: *mut c_void, to_read: u32, read: *mut u32) -> i32;
    fn WinHttpCloseHandle(h: *mut c_void) -> i32;
}

#[derive(Clone, Debug, Default)]
pub struct WeatherSnapshot {
    pub text: String,
    pub updated_at: Option<Instant>,
}

static WEATHER_CACHE: OnceLock<Mutex<WeatherSnapshot>> = OnceLock::new();
static WEATHER_INFLIGHT: OnceLock<Mutex<bool>> = OnceLock::new();

pub fn cached_weather() -> String {
    WEATHER_CACHE
        .get_or_init(|| Mutex::new(WeatherSnapshot::default()))
        .lock()
        .map(|g| g.text.clone())
        .unwrap_or_default()
}

pub fn maybe_refresh_weather(cfg: &WeatherConfig) {
    if !cfg.enabled {
        if let Ok(mut g) = WEATHER_CACHE.get_or_init(|| Mutex::new(WeatherSnapshot::default())).lock() {
            g.text.clear();
            g.updated_at = None;
        }
        return;
    }
    let min_interval = Duration::from_secs((cfg.refresh_minutes.max(10) as u64) * 60);
    let due = WEATHER_CACHE
        .get_or_init(|| Mutex::new(WeatherSnapshot::default()))
        .lock()
        .map(|g| g.updated_at.is_none_or(|t| t.elapsed() >= min_interval))
        .unwrap_or(false);
    if !due {
        return;
    }
    let inf = WEATHER_INFLIGHT.get_or_init(|| Mutex::new(false));
    if let Ok(mut g) = inf.lock() {
        if *g { return; }
        *g = true;
    }
    let cfg_c = cfg.clone();
    thread::spawn(move || {
        let fetched = fetch_wttr_compact(&cfg_c);
        if let Ok(mut cache) = WEATHER_CACHE.get_or_init(|| Mutex::new(WeatherSnapshot::default())).lock() {
            if let Some(txt) = fetched {
                cache.text = txt;
            }
            cache.updated_at = Some(Instant::now());
        }
        if let Ok(mut g) = WEATHER_INFLIGHT.get_or_init(|| Mutex::new(false)).lock() {
            *g = false;
        }
        let mh = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
        if !mh.is_null() {
            unsafe { let _ = PostMessageW(mh, WM_APP_NET_READY, 0, 0); }
        }
    });
}

use std::sync::atomic::Ordering;

fn encode_location_path(loc: &str) -> String {
    let mut out = String::with_capacity(loc.len() + 8);
    for b in loc.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b',' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn fetch_wttr_compact(cfg: &WeatherConfig) -> Option<String> {
    let loc = encode_location_path(&cfg.location);
    let unit_flag = if cfg.units.eq_ignore_ascii_case("F") { "u" } else { "m" };
    let fmt = match (cfg.show_icon, cfg.show_condition) {
        (true, true) => "%c+%t+%C",
        (true, false) => "%c+%t",
        (false, true) => "%t+%C",
        (false, false) => "%t",
    };
    let path = format!("/{}?{}&format={}", loc, unit_flag, fmt);
    let body = winhttp_get("wttr.in", &path, cfg.timeout_ms.clamp(1500, 15000))?;
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.contains('<') {
        return None;
    }
    Some(trimmed.replace("  ", " "))
}

fn winhttp_get(host: &str, path: &str, timeout_ms: u32) -> Option<String> {
    unsafe {
        let agent = wide("caelestia-wm/1.0");
        let sess = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, null(), null(), 0);
        if sess.is_null() { return None; }
        let t = timeout_ms as i32;
        let _ = WinHttpSetTimeouts(sess, t, t, t, t);

        let whost = wide(host);
        let conn = WinHttpConnect(sess, whost.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(sess);
            return None;
        }

        let verb = wide("GET");
        let wpath = wide(path);
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            wpath.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(sess);
            return None;
        }

        let sent = WinHttpSendRequest(req, null(), 0, null_mut(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, null_mut()) != 0;
        let mut out = Vec::new();
        if sent {
            let mut buf = [0u8; 512];
            loop {
                let mut got = 0u32;
                if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got) == 0 || got == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..got as usize]);
                if out.len() > 4096 { break; }
            }
        }
        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(sess);
        if sent && !out.is_empty() {
            String::from_utf8(out).ok()
        } else {
            None
        }
    }
}
