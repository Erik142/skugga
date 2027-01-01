//! Where the program may load its libraries from.

use std::env;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // `backup --disk` and `disks` run as administrator. Windows would otherwise look for a DLL in
    // the folder of the program first, where others may be able to add files.
    if env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|it| it == "msvc") {
        // 0x800 is `LOAD_LIBRARY_SEARCH_SYSTEM32`.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
