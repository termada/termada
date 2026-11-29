//! Links an 8 MB main-thread stack on Windows, whose 1 MB default overflows
//! in the argument parser.

const STACK_BYTES: u32 = 8 * 1024 * 1024;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:{STACK_BYTES}");
    }
}
