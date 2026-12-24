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
    }
}
