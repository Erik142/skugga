//! Compiles the C++ shim. Only MSVC has the headers and libraries of VSS that it needs; elsewhere
//! the declarations in `src/ffi.rs` are at most checked, not linked.

use std::env;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=shim");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let mut files = vec!["shim/bitlocker.cpp", "shim/com.cpp", "shim/vss.cpp"];
    if env::var_os("CARGO_FEATURE_DELETE_SNAPSHOTS").is_some() {
        files.push("shim/delete.cpp");
    }
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .flag("/EHsc")
        .flag("/W4")
        .files(files)
        .compile("skugga_shim");
    for library in ["vssapi", "ole32", "oleaut32", "wbemuuid"] {
        println!("cargo::rustc-link-lib={library}");
    }
}
