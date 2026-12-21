use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let payload_path = out_dir.join("payload.zip");

    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        write_synthetic_payload(&payload_path);
        return;
    }

    println!("cargo:rerun-if-env-changed=DS_NOTE_EXE_PATH");
    let exe_path = env::var_os("DS_NOTE_EXE_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let target_triple_exe =
                manifest_dir.join("../../target/x86_64-pc-windows-msvc/release/ds-note-rs.exe");
            if target_triple_exe.is_file() {
                target_triple_exe
            } else {
                let host_release_exe = manifest_dir.join("../../target/release/ds-note-rs.exe");
                if host_release_exe.is_file() {
                    host_release_exe
                } else {
                    target_triple_exe
                }
            }
        });
    let ico_path = manifest_dir.join("../ds-app/assets/icon.ico");

    println!("cargo:rerun-if-changed={}", exe_path.display());
    println!("cargo:rerun-if-changed={}", ico_path.display());

    assert!(
        exe_path.is_file(),
        "missing release binary at {} (build ds-app for x86_64-pc-windows-msvc --release first)",
        exe_path.display()
    );
    assert!(
        ico_path.is_file(),
        "missing icon at {}",
        ico_path.display()
    );

    let exe_bytes = fs::read(&exe_path).expect("read ds-note-rs.exe");
    let ico_bytes = fs::read(&ico_path).expect("read icon.ico");
    write_payload_zip(&payload_path, &exe_bytes, &ico_bytes);

    compile_windows_resources(&out_dir, &ico_path);
}

fn write_synthetic_payload(payload_path: &Path) {
    let exe_bytes = b"synthetic-ds-note-rs-exe-for-host-tests";
    let ico_bytes = b"synthetic-icon-ico-for-host-tests";
    write_payload_zip(payload_path, exe_bytes, ico_bytes);
}

fn write_payload_zip(payload_path: &Path, exe_bytes: &[u8], ico_bytes: &[u8]) {
    let file = File::create(payload_path).expect("create payload.zip");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    writer
        .start_file("ds-note-rs.exe", options)
        .expect("start ds-note-rs.exe zip entry");
    writer
        .write_all(exe_bytes)
        .expect("write ds-note-rs.exe zip entry");

    writer
        .start_file("icon.ico", options)
        .expect("start icon.ico zip entry");
    writer.write_all(ico_bytes).expect("write icon.ico zip entry");

    writer.finish().expect("finish payload.zip");
}

fn compile_windows_resources(out_dir: &Path, ico_path: &Path) {
    let manifest_path = out_dir.join("ds_note_rs_setup.manifest");
    let rc_path = out_dir.join("ds_note_rs_setup.rc");
    let res_path = out_dir.join("ds_note_rs_setup.res");

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_owned());
    let ver_major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "0".to_owned());
    let ver_minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "2".to_owned());
    let ver_patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".to_owned());

    let manifest_content = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="{ver}.0" processorArchitecture="amd64" name="ds-note-rs-setup" type="win32"/>
  <description>DS Note RS Installer {ver}</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
      <supportedOS Id="{{1f676c76-80e1-4239-95bb-83d0f6d0da78}}"/>
      <supportedOS Id="{{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}}"/>
      <supportedOS Id="{{35138b9a-5d96-4fbd-8e2d-a2440225f93a}}"/>
    </application>
  </compatibility>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#,
        ver = pkg_ver
    );
    fs::write(&manifest_path, manifest_content).expect("write ds_note_rs_setup.manifest");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let manifest_escaped = manifest_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!(
        r#"1 ICON "{ico}"
1 24 "{manifest}"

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
            VALUE "FileDescription", "DS Note RS Installer {ver}"
            VALUE "FileVersion", "{ver}.0"
            VALUE "InternalName", "ds-note-rs-setup"
            VALUE "OriginalFilename", "ds-note-rs-setup.exe"
            VALUE "ProductName", "DS Note RS Installer {ver}"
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
        manifest = manifest_escaped,
        maj = ver_major,
        min = ver_minor,
        pat = ver_patch,
        ver = pkg_ver
    );

    fs::write(&rc_path, rc_content).expect("write ds_note_rs_setup.rc");

    let rc_tool = find_rc_tool().expect("neither /usr/lib/llvm-21/bin/llvm-rc, llvm-rc, nor rc.exe found");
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

    assert!(
        status.success(),
        "Windows resource compilation failed with status {status}"
    );

    println!("cargo:rustc-link-arg-bin=ds-note-rs-setup={}", res_path.display());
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
