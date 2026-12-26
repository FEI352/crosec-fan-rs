use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon_128x128.rgba");
    println!("cargo:rerun-if-changed=assets/icon_32x32.rgba");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        // GitHub Actions builds with the MSVC toolchain: compile assets/app.rc with rc.exe
        // (via winres) so the PE carries the app icon (Task Manager / Explorer / taskbar).
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.compile().expect("failed to compile Windows icon resource");
        return;
    }
    if target_os == "windows" && target_env == "gnu" {
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let res_obj = out_dir.join("app_icon.o");
        let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
        let status = Command::new(&windres)
            .args(["assets/app.rc", "-O", "coff", "-o"])
            .arg(&res_obj)
            .status()
            .expect("failed to execute windres");
        assert!(status.success(), "windres failed");
        println!("cargo:rustc-link-arg-bin=crosec-tools-gui={}", res_obj.display());
    }
}
