// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Puts the icon, the version details and the manifest into the exe.
use std::{env, fs, path::PathBuf};

fn main() {
    let ship = env::var("CARGO_FEATURE_SHIP").is_ok();
    let (name, file) = if ship { ("Echo", "Echo.exe") } else { ("Echo Rust", "EchoRust.exe") };
    let src = fs::read_to_string("src/config.rs").unwrap();
    // the version shown in Windows' file details, from the constants the app itself uses
    let want = if ship { "\"Beta V" } else { "\"Rust test " };
    let ver: String = src.split(want).nth(1).expect("the version in config.rs").chars().take_while(|c| *c != '"').collect();
    let label = format!("{}{ver}", &want[1..]);
    let num = format!("{},0,0,0", ver.parse::<u16>().expect("a whole version number"));
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::copy("../installer/echo.ico", out.join("echo.ico")).unwrap();
    fs::write(out.join("echo.manifest"), r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitor</dpiAwareness>
<dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
<longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
</windowsSettings></application>
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
</assembly>"#).unwrap();
    let rc = out.join("echo.rc");
    fs::write(&rc, format!(r#"1 ICON "echo.ico"
1 24 "echo.manifest"
1 VERSIONINFO
FILEVERSION {num}
PRODUCTVERSION {num}
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "{name}"
   VALUE "ProductName", "{name}"
   VALUE "CompanyName", "Echocapture"
   VALUE "LegalCopyright", "GPL-3.0"
   VALUE "OriginalFilename", "{file}"
   VALUE "FileVersion", "{label}"
   VALUE "ProductVersion", "{label}"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#)).unwrap();
    embed_resource::compile(&rc, embed_resource::NONE).manifest_required().unwrap();
    println!("cargo:rerun-if-changed=src/config.rs");
    println!("cargo:rerun-if-changed=../installer/echo.ico");
    println!("cargo:rerun-if-changed=build.rs");
}
