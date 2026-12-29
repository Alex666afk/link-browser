//! Puts the icon, the version and the manifest into link.exe.
use std::{env, fs, path::Path, process::Command};

fn main() {
    for f in ["assets/link.ico", "assets/link.manifest", "build.rs"] { println!("cargo:rerun-if-changed={f}"); }
    let (out, version) = (env::var("OUT_DIR").unwrap(), env::var("CARGO_PKG_VERSION").unwrap());
    let root = env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    let (rc, object) = (Path::new(&out).join("link.rc"), Path::new(&out).join("link-res.o"));
    let numbers = version.replace('.', ",") + ",0";
    let text = format!(r#"1 ICON "{root}/assets/link.ico"
1 24 "{root}/assets/link.manifest"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo" BEGIN BLOCK "040904b0" BEGIN
    VALUE "FileDescription", "Link"
    VALUE "ProductName", "Link"
    VALUE "FileVersion", "{version}"
    VALUE "ProductVersion", "{version}"
    VALUE "OriginalFilename", "Link.exe"
  END END
  BLOCK "VarFileInfo" BEGIN VALUE "Translation", 0x409, 1200 END
END
"#);
    fs::write(&rc, text).unwrap();
    let ok = Command::new("windres").arg(&rc).arg("-o").arg(&object).status().is_ok_and(|s| s.success());
    assert!(ok, "windres is needed to build Link");
    println!("cargo:rustc-link-arg-bins={}", object.display());
}
