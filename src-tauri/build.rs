mod build_excelreader;
#[cfg(all(feature = "cpui-ui", not(feature = "legacy-ui")))]
#[path = "build_icon.rs"]
mod build_icon;

fn main() {
    build_excelreader::prepare();
    #[cfg(feature = "legacy-ui")]
    tauri_build::build();

    #[cfg(all(feature = "cpui-ui", not(feature = "legacy-ui")))]
    embed_windows_icon();
}

#[cfg(all(feature = "cpui-ui", not(feature = "legacy-ui")))]
fn embed_windows_icon() {
    use std::path::Path;
    use std::process::Command;

    const ICO_PATH: &str = "icons/icon.ico";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_icon.rs");
    println!("cargo:rerun-if-changed={ICO_PATH}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Ok(ico) = std::fs::read(ICO_PATH) else {
        return;
    };
    let Some(res) = build_icon::icon_resources(&ico, 1) else {
        return;
    };
    let out_dir = Path::new(&std::env::var("OUT_DIR").expect("Cargo sets OUT_DIR")).to_path_buf();
    let res_path = out_dir.join("sheetforge.res");
    std::fs::write(&res_path, res).expect("write icon resource");

    match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => {
            println!("cargo:rustc-link-arg-bin=SheetForge={}", res_path.display());
        }
        Ok("gnu") => {
            let obj_path = out_dir.join("sheetforge_icon.o");
            if Command::new("windres")
                .args(["-i"])
                .arg(&res_path)
                .args(["-O", "coff", "-o"])
                .arg(&obj_path)
                .status()
                .is_ok_and(|status| status.success())
            {
                println!("cargo:rustc-link-arg-bin=SheetForge={}", obj_path.display());
            }
        }
        _ => {}
    }
}
