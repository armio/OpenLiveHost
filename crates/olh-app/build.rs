fn main() {
    // ScreenCaptureKit (for plugin thumbnails) is newer than the oldest
    // macOS the app runs on. Linked weakly, the app still starts where it
    // is missing; it checks for it before use.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }
}
