// Ship one portable executable. A Rust-only developer build still has Calamine
// and rust_xlsxwriter. CI requires the native engine and never silently omits it.
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf, process::Command};

pub fn prepare() {
    println!("cargo:rerun-if-env-changed=SHEETFORGE_EXCELREADER");
    println!("cargo:rerun-if-env-changed=DOTNET_ROOT");
    println!("cargo:rerun-if-changed=build_excelreader.rs");
    println!("cargo:rerun-if-changed=excelreader");
    println!("cargo:rustc-check-cfg=cfg(bundled_excelreader)");
    let mode = env::var("SHEETFORGE_EXCELREADER").unwrap_or_default();
    if mode == "off" {
        return;
    }
    if let Err(reason) = prepare_inner() {
        if mode == "required" {
            panic!("ExcelReader: {reason}");
        }
        println!("cargo:warning=ExcelReader unavailable ({reason}), using Rust readers/writers");
    }
}

fn prepare_inner() -> Result<(), String> {
    let rid = match env::var("TARGET").unwrap().as_str() {
        "aarch64-apple-darwin" => "osx-arm64",
        "x86_64-apple-darwin" => "osx-x64",
        "x86_64-pc-windows-msvc" => "win-x64",
        "x86_64-unknown-linux-gnu" => "linux-x64",
        "aarch64-unknown-linux-gnu" => "linux-arm64",
        _ => return Err("unsupported target".into()),
    };
    let mut hash = Sha256::new();
    for name in [
        "Bridge.cs",
        "SheetForgeExcel.csproj",
        "build.py",
        "LICENSE",
        "THIRD-PARTY-NOTICES.md",
    ] {
        hash.update(fs::read(format!("excelreader/{name}")).unwrap());
    }
    let key = format!("{:x}", hash.finalize());
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("target/excelreader")
        .join(rid);
    let file = dir.join("runtime.bin");
    let stamp = dir.join("source.sha256");
    if fs::read_to_string(&stamp).ok().as_ref() != Some(&key)
        || !file.is_file()
        || !dir.join("NOTICE.txt").is_file()
    {
        if env::var("HOST") != env::var("TARGET")
            || !Command::new("dotnet")
                .arg("--list-sdks")
                .output()
                .is_ok_and(|out| {
                    String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .any(|s| s.starts_with("11."))
                })
        {
            return Err("requires .NET 11 SDK on the build host".into());
        }
        let status = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["excelreader/build.py", rid])
            .arg(&dir)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("native build failed ({status})"));
        }
        fs::write(stamp, key).map_err(|e| e.to_string())?;
    }
    println!("cargo:rustc-env=EXCELREADER_DIR={}", dir.display());
    println!("cargo:rustc-cfg=bundled_excelreader");
    Ok(())
}
