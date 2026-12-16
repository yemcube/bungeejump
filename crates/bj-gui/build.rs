// Embeds the app icon (drawn by src/icon_art.rs) and version info into bungeejump.exe, so Explorer,
// the taskbar, Alt+Tab and shortcuts show it. Uses rc.exe from the Windows SDK; without it the build
// still works, just without the embedded icon.
//
// For macOS it writes the icon sizes of an .iconset (assets/macos/bungeejump.iconset), which
// packaging/macos/bundle.sh turns into the app's .icns with iconutil.

#[path = "src/icon_art.rs"]
mod icon_art;

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        mac_iconset();
        return;
    }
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

/// The PNGs of a macOS .iconset. The art sits on Apple's icon grid: the tile fills about 80 % of the
/// canvas (824 of 1024), centred, with transparent margins for the system shadow.
fn mac_iconset() {
    let dir = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets").join("macos").join("bungeejump.iconset");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for (pt, scale) in [(16u32, 1u32), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2), (256, 1), (256, 2), (512, 1), (512, 2)] {
        let size = pt * scale;
        let name = if scale == 1 { format!("icon_{pt}x{pt}.png") } else { format!("icon_{pt}x{pt}@2x.png") };
        let path = dir.join(name);
        if path.exists() {
            continue; // drawn once; delete the folder to redraw
        }
        let inner = ((size as f32) * 824.0 / 1024.0).round().max(1.0) as u32;
        let art = icon_art::render(inner);
        let mut canvas = vec![0u8; (size * size * 4) as usize];
        let off = (size - inner) / 2;
        for y in 0..inner {
            let src = (y * inner * 4) as usize;
            let dst = (((y + off) * size + off) * 4) as usize;
            canvas[dst..dst + (inner * 4) as usize].copy_from_slice(&art[src..src + (inner * 4) as usize]);
        }
        let _ = std::fs::write(&path, icon_art::png(&canvas, size));
    }
}
