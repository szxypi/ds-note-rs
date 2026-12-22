use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    // gpui's default `windows-manifest` feature already embeds RT_MANIFEST (id 1).
    // Embed ONLY 1 ICON and 1 VERSIONINFO to avoid duplicate manifest linker errors.
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("ds_note_rs.rc");
    let res_path = out_dir.join("ds_note_rs.res");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.3.0".to_owned());
    let ver_major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "0".to_owned());
    let ver_minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "3".to_owned());
    let ver_patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".to_owned());
    let rc_content = format!(
        r#"1 ICON "{ico}"

1 VERSIONINFO
FILEVERSION {maj},{min},{pat},0
PRODUCTVERSION {maj},{min},{pat},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "ds-note-rs"
            VALUE "FileDescription", "Synology Note Station Desktop Client (Safe Rust + GPUI)"
            VALUE "FileVersion", "{ver}.0"
            VALUE "InternalName", "ds-note-rs"
            VALUE "OriginalFilename", "ds-note-rs.exe"
            VALUE "ProductName", "DS Note"
            VALUE "ProductVersion", "{ver}.0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
        ico = ico_escaped,
        maj = ver_major,
        min = ver_minor,
        pat = ver_patch,
        ver = pkg_ver
    );

    fs::write(&rc_path, rc_content).expect("write ds_note_rs.rc");

    let rc_tool = find_rc_tool().expect("neither llvm-rc nor rc.exe found");
    let status = if rc_tool.contains("llvm-rc") {
        Command::new(&rc_tool)
            .args(["/FO"])
            .arg(&res_path)
            .arg(&rc_path)
            .status()
            .expect("invoke llvm-rc")
    } else {
        Command::new(&rc_tool)
            .args(["/nologo", "/fo"])
            .arg(&res_path)
            .arg(&rc_path)
            .status()
            .expect("invoke rc.exe")
    };

    if !status.success() {
        panic!("Windows resource compilation failed with status {status}");
    }

    println!("cargo:rustc-link-arg-bin=ds-note-rs={}", res_path.display());
}

fn find_rc_tool() -> Option<String> {
    let candidates: &[&str] = if cfg!(windows) {
        &["rc.exe", "llvm-rc"]
    } else {
        &["/usr/lib/llvm-21/bin/llvm-rc", "llvm-rc", "rc.exe"]
    };
    for candidate in candidates {
        let probe = if candidate.contains("llvm-rc") { "--help" } else { "/?" };
        if Command::new(candidate)
            .arg(probe)
            .output()
            .map(|o| o.status.success() || !o.stdout.is_empty() || !o.stderr.is_empty())
            .unwrap_or(false)
        {
            return Some((*candidate).to_owned());
        }
    }
    None
}
