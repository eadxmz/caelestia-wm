use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn find_bin(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for d in dirs {
        for n in names {
            let p = d.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=CAELESTIA_DIST_DIR");
    println!("cargo:rerun-if-changed=../scripts");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root_dir = manifest_dir.parent().unwrap();
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    let mut search_dirs = Vec::new();
    if let Ok(dist) = env::var("CAELESTIA_DIST_DIR") {
        search_dirs.push(PathBuf::from(dist));
    }
    search_dirs.push(root_dir.join("dist"));
    search_dirs.push(root_dir.join("target").join("release"));
    search_dirs.push(root_dir.join(".."));

    let caelestia_bin = find_bin(&search_dirs, &["caelestia.exe", "caelestia-wm.exe"]);
    let taskbar_bin = find_bin(&search_dirs, &["taskbar-ctl.exe"]);

    let scripts_dir = root_dir.join("scripts");
    let script_names = [
        "hide-taskbar.ps1",
        "restore-taskbar.ps1",
        "set-custom-shell.ps1",
        "enable-admin-wm.ps1",
        "sync-theme.ps1",
        "alacritty-init.cmd",
        "doskey.mac",
        "taskbar-ctl.rs",
    ];

    let mut code = String::new();
    if let (Some(cb), Some(tb)) = (&caelestia_bin, &taskbar_bin) {
        println!("cargo:rerun-if-changed={}", cb.display());
        println!("cargo:rerun-if-changed={}", tb.display());
        let cb_esc = cb.to_string_lossy().replace('\\', "\\\\");
        let tb_esc = tb.to_string_lossy().replace('\\', "\\\\");
        code.push_str("pub const EMBEDDED_BINS: bool = true;\n");
        code.push_str(&format!("pub const CAELESTIA_EXE: &[u8] = include_bytes!(\"{}\");\n", cb_esc));
        code.push_str(&format!("pub const TASKBAR_CTL_EXE: &[u8] = include_bytes!(\"{}\");\n", tb_esc));
    } else {
        code.push_str("pub const EMBEDDED_BINS: bool = false;\n");
        code.push_str("pub const CAELESTIA_EXE: &[u8] = &[];\n");
        code.push_str("pub const TASKBAR_CTL_EXE: &[u8] = &[];\n");
    }

    code.push_str("pub const SCRIPTS: &[(&str, &[u8])] = &[\n");
    for s in script_names {
        let sp = Path::new(&scripts_dir).join(s);
        if sp.is_file() {
            println!("cargo:rerun-if-changed={}", sp.display());
            let sp_esc = sp.to_string_lossy().replace('\\', "\\\\");
            code.push_str(&format!("    (\"{}\", include_bytes!(\"{}\")),\n", s, sp_esc));
        }
    }
    code.push_str("];\n");

    fs::write(out_dir.join("payloads.rs"), code).expect("Failed to write payloads.rs");

    for lib in ["user32", "gdi32", "shell32", "advapi32", "comctl32", "ole32"] {
        println!("cargo:rustc-link-lib=dylib={}", lib);
    }
}
