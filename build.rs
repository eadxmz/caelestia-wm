use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/gpu_bridge.cpp");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let obj_path = out_dir.join("gpu_bridge.o");
    let lib_path = out_dir.join("libcaelestia_gpu.a");

    let status = Command::new("g++")
        .args([
            "-c",
            "-O3",
            "-std=c++17",
            "-fno-exceptions",
            "-fno-rtti",
            "-fno-threadsafe-statics",
            "-DWIN32_LEAN_AND_MEAN",
            "-DNOMINMAX",
            "-D_WIN32_WINNT=0x0A00",
            "-DNTDDI_VERSION=0x0A000000",
            "-DUNICODE",
            "-D_UNICODE",
            "src/gpu_bridge.cpp",
            "-o",
        ])
        .arg(&obj_path)
        .status()
        .expect("Failed to execute g++");
    assert!(status.success(), "g++ failed compiling gpu_bridge.cpp");

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .expect("Failed to execute ar");
    assert!(ar_status.success(), "ar failed archiving libcaelestia_gpu.a");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=caelestia_gpu");

    for lib in [
        "d3d11",
        "dxgi",
        "d2d1",
        "dwrite",
        "dcomp",
        "windowscodecs",
        "shcore",
        "ole32",
        "user32",
        "gdi32",
        "dwmapi",
        "shell32",
        "wlanapi",
        "bthprops",
        "powrprof",
        "advapi32",
    ] {
        println!("cargo:rustc-link-lib=dylib={}", lib);
    }
}
