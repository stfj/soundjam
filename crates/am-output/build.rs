fn main() {
    println!("cargo:rerun-if-changed=src/airplay.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    cc::Build::new()
        .file("src/airplay.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .compile("am_airplay");
    for framework in ["AppKit", "AVFoundation", "AVKit", "CoreMedia", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
