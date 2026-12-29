//! Applies `sturdy`'s `export-symbols` link flag to this executable so engine stack traces name functions.
//!
//! This is what the engine's `sturdy-build::emit()` does. That crate is not usable through a git dependency (the engine's
//! `.gitignore` excludes `**/*-build/`, so it was never committed), hence the few lines inline. `sturdy`'s build script
//! publishes `DEP_STURDY_RS_EXPORT_SYMBOLS` when its `export-symbols` feature is on.
fn main() {
    const METADATA: &str = "DEP_STURDY_RS_EXPORT_SYMBOLS";
    println!("cargo:rerun-if-env-changed={METADATA}");
    if std::env::var_os(METADATA).is_none() {
        return;
    }
    let argument = match std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default().as_str() {
        "linux" | "android" | "freebsd" | "netbsd" | "openbsd" | "dragonfly" | "illumos" | "solaris" => Some("-rdynamic"),
        "macos" | "ios" | "tvos" | "visionos" | "watchos" => Some("-Wl,-export_dynamic"),
        _ => None,
    };
    if let Some(argument) = argument {
        println!("cargo:rustc-link-arg={argument}");
    }
}
