#![windows_subsystem = "windows"]

mod ffi;
mod gui;
mod ops;
mod probe;

use ffi::{to_wide, MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK};
use ops::{
    default_install_dir, install_all, is_running_as_uninstaller, restore_taskbar_native,
    uninstall_all, InstallOptions, ProgressSink, UninstallOptions, APP_NAME,
};
use std::env;
use std::path::PathBuf;
use std::process;
use std::ptr::null_mut;

struct SilentSink;
impl ProgressSink for SilentSink {
    fn step(&mut self, _percent: u32, _message: &str) {}
}

enum Action {
    Gui { dir: PathBuf, uninstall: bool },
    Install(InstallOptions, bool),
    Uninstall(UninstallOptions, bool),
    RestoreTaskbar(PathBuf, bool),
    ProbeKeys(PathBuf, bool),
    Help,
}

fn parse_args() -> Action {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut inst = InstallOptions::default();
    let mut uninst = UninstallOptions::default();
    let mut dir_override: Option<PathBuf> = None;
    let mut mode_install = false;
    let mut mode_uninstall = false;
    let mut mode_gui_uninstall = false;
    let mut mode_restore = false;
    let mut mode_probe = false;
    let mut silent = false;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" | "/?" => return Action::Help,
            "--install" => mode_install = true,
            "--uninstall" => mode_uninstall = true,
            "--gui-uninstall" => mode_gui_uninstall = true,
            "--restore-taskbar" => mode_restore = true,
            "--probe-keys" => mode_probe = true,
            "--silent" | "/S" | "/s" => silent = true,
            "--skip-winget" => inst.install_winget_deps = false,
            "--skip-matugen" => inst.install_matugen = false,
            "--no-hide-taskbar" => inst.hide_taskbar = false,
            "--no-autostart" => inst.autostart = false,
            "--no-launch" => inst.launch_after = false,
            "--no-shortcuts" => {
                inst.create_shortcuts = false;
                uninst.remove_shortcuts = false;
            }
            "--no-registry" => {
                inst.register_uninstall = false;
                uninst.remove_registry = false;
            }
            "--no-restore-taskbar" => uninst.restore_taskbar = false,
            "--purge-configs" => uninst.purge_configs = true,
            "--no-self-delete" => uninst.self_delete = false,
            "--portable" => {
                inst.portable = true;
                inst.install_winget_deps = false;
                inst.install_matugen = false;
                inst.autostart = false;
                inst.hide_taskbar = false;
                inst.launch_after = false;
                inst.create_shortcuts = false;
                inst.register_uninstall = false;
                inst.write_alacritty_cfg = false;

                uninst.restore_taskbar = false;
                uninst.remove_autostart = false;
                uninst.remove_shortcuts = false;
                uninst.remove_registry = false;
                uninst.self_delete = false;
            }
            "--dir" => {
                if i + 1 < args.len() {
                    i += 1;
                    dir_override = Some(PathBuf::from(&args[i]));
                }
            }
            _ => {
                if let Some(rest) = a.strip_prefix("--dir=") {
                    dir_override = Some(PathBuf::from(rest));
                }
            }
        }
        i += 1;
    }

    let dir = dir_override.unwrap_or_else(default_install_dir);
    inst.target_dir = dir.clone();
    uninst.target_dir = dir.clone();

    if mode_probe {
        return Action::ProbeKeys(dir, silent);
    }
    if mode_restore {
        return Action::RestoreTaskbar(dir, silent);
    }
    if mode_uninstall {
        return Action::Uninstall(uninst, silent);
    }
    if mode_install {
        return Action::Install(inst, silent);
    }
    if mode_gui_uninstall || is_running_as_uninstaller() {
        return Action::Gui {
            dir,
            uninstall: true,
        };
    }
    Action::Gui {
        dir,
        uninstall: false,
    }
}

fn show_msg(text: &str, is_error: bool) {
    unsafe {
        MessageBoxW(
            null_mut(),
            to_wide(text).as_ptr(),
            to_wide(APP_NAME).as_ptr(),
            MB_OK | if is_error { MB_ICONERROR } else { MB_ICONINFORMATION },
        );
    }
}

fn main() {
    match parse_args() {
        Action::Help => {
            show_msg(
                "Caelestia WM Installer CLI Options:\n\n\
                 --install             Run unattended install\n\
                 --uninstall           Run unattended uninstall\n\
                 --gui-uninstall       Open GUI directly in Uninstall mode\n\
                 --probe-keys          Launch interactive Fn/media hardware key probe\n\
                 --restore-taskbar     Restore Windows taskbar & work area\n\
                 --silent              Suppress completion dialogs\n\
                 --dir <path>          Custom install directory\n\
                 --portable            Extract binaries/configs only (no OS hooks)\n\
                 --skip-winget         Skip winget tool installs\n\
                 --skip-matugen        Skip downloading matugen\n\
                 --no-hide-taskbar     Do not hide taskbar after install\n\
                 --no-autostart        Skip Task Scheduler registration\n\
                 --no-launch           Do not launch caelestia.exe after install\n\
                 --purge-configs       Remove saved bar/palette/fastfetch configs on uninstall",
                false,
            );
        }
        Action::Gui { dir, uninstall } => {
            let code = gui::run_gui(dir, uninstall);
            process::exit(code);
        }
        Action::Install(opts, silent) => {
            let mut sink = SilentSink;
            match install_all(&opts, &mut sink) {
                Ok(()) => {
                    if !silent {
                        show_msg("Caelestia WM installed cleanly.", false);
                    }
                }
                Err(e) => {
                    if !silent {
                        show_msg(&e, true);
                    }
                    process::exit(1);
                }
            }
        }
        Action::Uninstall(opts, silent) => {
            let mut sink = SilentSink;
            match uninstall_all(&opts, &mut sink) {
                Ok(()) => {
                    if !silent {
                        show_msg(
                            "Caelestia WM uninstalled and Windows taskbar restored.",
                            false,
                        );
                    }
                }
                Err(e) => {
                    if !silent {
                        show_msg(&e, true);
                    }
                    process::exit(1);
                }
            }
        }
        Action::ProbeKeys(dir, silent) => {
            if silent {
                let res = probe::default_probe_result();
                let _ = probe::save_hardware_keys_to_yaml(&dir, &res);
            } else {
                unsafe {
                    let _ = ffi::SetProcessDPIAware();
                }
                if let Some(res) = probe::run_probe_dialog(null_mut(), &dir) {
                    if !silent {
                        show_msg(
                            &format!(
                                "Saved hardware bindings for {}:\nBrightness-: {}\nBrightness+: {}\nVol-: {}  Vol+: {}  Mute: {}\nFn-Lock: {}",
                                res.device_model, res.brightness_down, res.brightness_up, res.volume_down, res.volume_up, res.volume_mute,
                                if res.fn_lock_detected { "Yes" } else { "No" }
                            ),
                            false,
                        );
                    }
                }
            }
        }
        Action::RestoreTaskbar(dir, silent) => match restore_taskbar_native(Some(&dir)) {
            Ok(()) => {
                if !silent {
                    show_msg("Native Windows taskbar and work area restored.", false);
                }
            }
            Err(e) => {
                if !silent {
                    show_msg(&e, true);
                }
                process::exit(1);
            }
        },
    }
}
