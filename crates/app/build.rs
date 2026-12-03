fn main() {
    println!("cargo:rerun-if-changed=src/macos_permission.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/macos_permission.m")
            .flag("-fobjc-arc")
            .compile("wing_macos_permission");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
    }
}
