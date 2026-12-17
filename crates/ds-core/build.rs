use std::env;
use std::fs;
use std::path::PathBuf;

const LOCALES: &[(&str, &str)] = &[
    ("en", "En"),
    ("zh_CN", "ZhCn"),
    ("zh_TW", "ZhTw"),
    ("ja", "Ja"),
    ("ko", "Ko"),
    ("de", "De"),
    ("fr", "Fr"),
    ("es", "Es"),
    ("it", "It"),
    ("nl", "Nl"),
    ("pt_BR", "PtBr"),
    ("pt_PT", "PtPt"),
    ("ru", "Ru"),
    ("pl", "Pl"),
    ("cs", "Cs"),
    ("da", "Da"),
    ("hu", "Hu"),
    ("no", "No"),
    ("sv", "Sv"),
    ("th", "Th"),
    ("tr", "Tr"),
];

fn find_locales_root() -> Option<PathBuf> {
    if let Ok(dir) = env::var("NS_LOCALES_DIR") {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local_app_data)
            .join("NoteStation")
            .join("package.nw")
            .join("_locales");
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-env-changed=NS_LOCALES_DIR");
    println!("cargo:rerun-if-env-changed=LOCALAPPDATA");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let locales_out = out_dir.join("locales");
    fs::create_dir_all(&locales_out).expect("create OUT_DIR/locales");

    let source_root = find_locales_root();
    if let Some(root) = &source_root {
        println!("cargo:rerun-if-changed={}", root.display());
    }

    let mut table = String::from("pub(crate) const BUNDLED_LOCALE_JSON: &[(Locale, &[u8])] = &[\n");
    for &(code, variant) in LOCALES {
        let dest = locales_out.join(format!("{code}.json"));
        let content = source_root
            .as_ref()
            .map(|r| r.join(code).join("messages.json"))
            .and_then(|src| {
                if src.is_file() {
                    println!("cargo:rerun-if-changed={}", src.display());
                    fs::read(&src).ok()
                } else {
                    None
                }
            })
            .unwrap_or_else(|| b"{}".to_vec());
        fs::write(&dest, content).expect("write bundled locale json");
        table.push_str(&format!(
            "    (Locale::{variant}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/locales/{code}.json\"))),\n"
        ));
    }
    table.push_str("];\n");

    fs::write(out_dir.join("bundled_locales.rs"), table).expect("write bundled_locales.rs");
}
