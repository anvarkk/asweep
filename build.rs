//! Build script: embeds `assets/icon.ico` into the binaries as the default window/application
//! icon. Windows only; on other platforms (or when no resource compiler is available) it is a
//! no-op. `asweep-desktop` additionally sets the icon at runtime from `assets/icon-64.rgba`.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    for path in ["assets/icon.ico", "assets/icon-64.rgba", "assets/icon.svg", "build.rs"] {
        println!("cargo:rerun-if-changed={path}");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico = manifest.join("assets").join("icon.ico").to_string_lossy().replace('\\', "/");
    if !std::path::Path::new(&ico).is_file() {
        println!("cargo:warning=assets/icon.ico not found; building without an application icon");
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let res = out.join("asweep-icon.res");
    let _ = std::fs::remove_file(&res);

    let gnu = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
    let rc = format!("1 ICON \"{ico}\"\r\n");
    let compiled = if gnu {
        // GNU toolchains ship `windres`; it needs an explicit input format for `.rc` files.
        let rc_path = out.join("asweep.rc");
        if std::fs::write(&rc_path, &rc).is_err() {
            false
        } else {
            ["windres", "x86_64-w64-mingw32-windres"].iter().any(|tool| {
                Command::new(tool)
                    .args(["-i"])
                    .arg(&rc_path)
                    .args(["-o"])
                    .arg(&res)
                    .args(["-O", "coff", "-F", "pe-x86-64"])
                    .status()
                    .map(|s| s.success() && res.is_file())
                    .unwrap_or(false)
            })
        }
    } else {
        // MSVC toolchains ship `rc.exe` in the Windows SDK.
        let rc_path = out.join("asweep.rc");
        if std::fs::write(&rc_path, &rc).is_err() {
            false
        } else {
            ["rc", "rc.exe"].iter().any(|tool| {
                Command::new(tool)
                    .arg("/nologo")
                    .arg("/fo")
                    .arg(&res)
                    .arg(&rc_path)
                    .status()
                    .map(|s| s.success() && res.is_file())
                    .unwrap_or(false)
            })
        }
    };

    if compiled {
        println!("cargo:rustc-link-arg-bins={}", res.display());
        if gnu {
            // The resource object references standard Windows DLLs; name them explicitly.
            for lib in ["user32", "gdi32", "comctl32", "shell32"] {
                println!("cargo:rustc-link-lib=dylib={lib}");
            }
        }
    } else {
        println!("cargo:warning=no Windows resource compiler (windres/rc) found; building without a file icon");
    }
}
