#![allow(dead_code, non_snake_case)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Run Dialog state
// ---------------------------------------------------------------------------

static RUN_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

pub struct RunDialogState {
    pub query: String,
    pub cursor: usize,
    pub mru: Vec<String>,
    pub error: String,
}

impl Default for RunDialogState {
    fn default() -> Self {
        Self {
            query: String::new(),
            cursor: 0,
            mru: Vec::new(),
            error: String::new(),
        }
    }
}

static RUN_STATE: OnceLock<Mutex<RunDialogState>> = OnceLock::new();

pub fn run_dialog_state() -> std::sync::MutexGuard<'static, RunDialogState> {
    RUN_STATE.get_or_init(|| Mutex::new(RunDialogState::default())).lock().unwrap()
}

pub fn is_run_dialog_open() -> bool {
    RUN_DIALOG_OPEN.load(Ordering::Relaxed)
}

pub fn set_run_dialog_open(open: bool) {
    RUN_DIALOG_OPEN.store(open, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// MRU persistence
// ---------------------------------------------------------------------------

fn run_mru_path() -> PathBuf {
    let lad = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().to_string());
    PathBuf::from(lad).join("caelestia-run-mru.txt")
}

pub fn load_run_mru() -> Vec<String> {
    let mut mru = Vec::new();
    if let Ok(raw) = std::fs::read_to_string(run_mru_path()) {
        for line in raw.lines() {
            let line = line.trim();
            if !line.is_empty() && !mru.contains(&line.to_string()) {
                mru.push(line.to_string());
            }
        }
    }
    mru
}

fn save_run_mru(mru: &[String]) {
    if let Ok(lad) = std::env::var("LOCALAPPDATA") {
        let path = PathBuf::from(&lad).join("caelestia-run-mru.txt");
        let _ = std::fs::create_dir_all(&lad);
        let content = mru.join("\n");
        let _ = std::fs::write(&path, content);
    }
}

// ---------------------------------------------------------------------------
// Environment variable expansion
// ---------------------------------------------------------------------------

fn expand_env_vars(input: &str) -> String {
    let mut result = String::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            if let Some(end) = bytes[i + 1..].iter().position(|&b| b == b'%') {
                let var_name = &input[i + 1..i + 1 + end];
                if let Ok(val) = std::env::var(var_name) {
                    result.push_str(&val);
                } else {
                    result.push_str(&format!("%{}%", var_name));
                }
                i += end + 2;
                continue;
            }
        }
        result.push(bytes[i] as char);
        i += 1;
    }
    result
}

// ---------------------------------------------------------------------------
// ShellExecuteExW wrapper
// ---------------------------------------------------------------------------

#[repr(C)]
pub(crate) struct SHELLEXECUTEINFOW {
    cb_size: u32,
    f_mask: u32,
    hwnd: *mut c_void,
    lp_verb: *const u16,
    lp_file: *const u16,
    lp_parameters: *const u16,
    lp_directory: *const u16,
    n_show: i32,
    h_inst: *mut c_void,
    lp_id_list: *mut c_void,
    lp_class: *const u16,
    h_key_class: *mut c_void,
    dw_hot_key: u32,
    h_icon: *mut c_void,
    h_process: *mut c_void,
}

const SEE_MASK_NOCLOSEPROCESS: u32 = 0x00000040;
const SW_SHOW: i32 = 5;
const SW_SHOWNORMAL: i32 = 1;

#[link(name = "shell32")]
extern "system" {
    pub fn ShellExecuteExW(p_exec_info: *mut SHELLEXECUTEINFOW) -> i32;
}

fn shell_execute_ex(verb: &str, file: &str, params: Option<&str>, show_cmd: i32) -> bool {
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cb_size = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.f_mask = SEE_MASK_NOCLOSEPROCESS;
        sei.n_show = show_cmd;

        let verb_w = crate::win32::wide(verb);
        let file_w = crate::win32::wide(file);
        sei.lp_verb = verb_w.as_ptr();
        sei.lp_file = file_w.as_ptr();

        if let Some(p) = params {
            let p_w = crate::win32::wide(p);
            sei.lp_parameters = p_w.as_ptr();
        }

        ShellExecuteExW(&mut sei) != 0
    }
}

// ---------------------------------------------------------------------------
// Run command
// ---------------------------------------------------------------------------

pub fn run_command(command: &str, elevated: bool) -> Result<String, String> {
    let expanded = expand_env_vars(command);
    let trimmed = expanded.trim();

    if trimmed.is_empty() {
        return Err("Nothing to run".to_string());
    }

    let mut parts = trimmed.split_whitespace();
    let exe = parts.next().unwrap_or("");
    let args = parts.collect::<Vec<&str>>().join(" ");

    if elevated {
        if shell_execute_ex("runas", exe, if args.is_empty() { None } else { Some(&args) }, SW_SHOW) {
            Ok(format!("Elevated: {}", trimmed))
        } else {
            Err("Failed to elevate".to_string())
        }
    } else {
        if shell_execute_ex("open", exe, if args.is_empty() { None } else { Some(&args) }, SW_SHOWNORMAL) {
            Ok(format!("Ran: {}", trimmed))
        } else {
            Err(format!("Failed to run: {}", trimmed))
        }
    }
}

// ---------------------------------------------------------------------------
// Run dialog actions
// ---------------------------------------------------------------------------

pub fn add_to_mru(entry: &str) {
    let mut state = run_dialog_state();
    if !entry.is_empty() && !state.mru.contains(&entry.to_string()) {
        state.mru.insert(0, entry.to_string());
        if state.mru.len() > 50 {
            state.mru.truncate(50);
        }
        save_run_mru(&state.mru);
    }
}

pub fn clear_error() {
    let mut state = run_dialog_state();
    state.error.clear();
}

pub fn set_error(msg: &str) {
    let mut state = run_dialog_state();
    state.error = msg.to_string();
}

pub fn get_mru() -> Vec<String> {
    run_dialog_state().mru.clone()
}

pub fn init_mru() {
    let mru = load_run_mru();
    let mut state = run_dialog_state();
    state.mru = mru;
}

// ========================================================================
// Unit tests for environment variable expansion
// ========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_env_vars_tests() {
        // No env vars -> unchanged
        assert_eq!(expand_env_vars("hello world"), "hello world");

        // Simple env var expansion
        let result = expand_env_vars("%USERPROFILE%");
        assert!(!result.contains('%'));
        assert!(!result.is_empty());

        // Multiple env vars
        let result = expand_env_vars("%USERPROFILE%\\%USERNAME%");
        assert!(!result.contains('%'));

        // Unknown var -> left as-is
        assert_eq!(expand_env_vars("%UNKNOWN_VAR_XYZ%"), "%UNKNOWN_VAR_XYZ%");

        // Mixed literal and vars
        let result = expand_env_vars("prefix_%USERPROFILE%_suffix");
        assert!(result.starts_with("prefix_"));
        assert!(result.ends_with("_suffix"));
        assert!(!result.contains('%'));

        // Empty var name (%% at end) -> left as-is
        let result = expand_env_vars("trailing%");
        assert_eq!(result, "trailing%");

        // Single % -> left as-is
        let result = expand_env_vars("just%");
        assert_eq!(result, "just%");
    }
}
