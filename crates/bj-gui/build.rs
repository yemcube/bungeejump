// Embeds the app icon (drawn by src/icon_art.rs) and version info into bungeejump.exe, so Explorer,
// the taskbar, Alt+Tab and shortcuts show it. Uses rc.exe from the Windows SDK; without it the build
// still works, just without the embedded icon.

#[path = "src/icon_art.rs"]
mod icon_art;

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("bungeejump.ico");
    std::fs::write(&ico, icon_art::ico(&[16, 20, 24, 32, 40, 48, 64, 96, 128, 256])).unwrap();
    // Keep a copy next to the sources for installers and docs.
    let assets = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let _ = std::fs::create_dir_all(&assets);
    let _ = std::fs::write(assets.join("bungeejump.ico"), std::fs::read(&ico).unwrap());
    let _ = std::fs::write(assets.join("bungeejump-256.png"), icon_art::png(&icon_art::render(256), 256));

    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let nums: Vec<u32> = ver.split(['.', '-']).filter_map(|p| p.parse().ok()).chain([0, 0, 0, 0]).take(4).collect();
    let v = format!("{},{},{},{}", nums[0], nums[1], nums[2], nums[3]);
    let rc = out.join("bungeejump.rc");
    std::fs::write(
        &rc,
        format!(
            r#"1 ICON "{ico}"
1 VERSIONINFO
FILEVERSION {v}
PRODUCTVERSION {v}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "bungeejump"
      VALUE "ProductName", "bungeejump"
      VALUE "FileVersion", "{ver}"
      VALUE "ProductVersion", "{ver}"
      VALUE "OriginalFilename", "bungeejump.exe"
      VALUE "LegalCopyright", "Open source"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
            ico = ico.display().to_string().replace('\\', "\\\\"),
        ),
    )
    .unwrap();
    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=rc.exe not found (Windows SDK): bungeejump.exe will have no embedded icon");
        return;
    };
    let res = out.join("bungeejump.res");
    let ok = std::process::Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg(&rc)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=rc.exe failed: bungeejump.exe will have no embedded icon");
    }
}

fn find_rc() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("PATH") {
        for d in std::env::split_paths(&path) {
            let p = d.join("rc.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut vers: Vec<PathBuf> = std::fs::read_dir(&kits).ok()?.flatten().map(|e| e.path()).filter(|p| p.join("x64").join("rc.exe").is_file()).collect();
    vers.sort();
    vers.pop().map(|p| p.join("x64").join("rc.exe"))
}
