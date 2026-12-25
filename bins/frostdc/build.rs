fn main() {
    slint_build::compile("ui/main.slint").unwrap();
    // Unoptimized engine and UI startup can exceed the default Windows stack
    // reserve. This reserves address space without committing it up front.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let argument = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => "/STACK:8388608",
            _ => "-Wl,--stack,8388608",
        };
        println!("cargo:rustc-link-arg-bin=frostdc={argument}");

        println!("cargo:rerun-if-changed=ui/icons/frostdc.ico");
        println!("cargo:rerun-if-changed=ui/icons/frostdc.rc");
        if let Some(rc) = find_rc_exe() {
            let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
            let res_path = out_dir.join("frostdc.res");
            let status = std::process::Command::new(&rc)
                .args(["/nologo", "/fo"])
                .arg(&res_path)
                .arg("ui/icons/frostdc.rc")
                .status();
            if status.is_ok_and(|s| s.success()) {
                println!("cargo:rustc-link-arg-bin=frostdc={}", res_path.display());
            } else {
                println!("cargo:warning=rc.exe failed to compile ui/icons/frostdc.rc");
            }
        } else {
            println!("cargo:warning=rc.exe not found; frostdc.exe will not have an embedded icon");
        }
    }
}

fn find_rc_exe() -> Option<std::path::PathBuf> {
    if std::process::Command::new("rc.exe")
        .arg("/?")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
    {
        return Some(std::path::PathBuf::from("rc.exe"));
    }
    let kits = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates = std::fs::read_dir(kits)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join("x64").join("rc.exe"))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    candidates.sort();
    candidates.pop()
}
