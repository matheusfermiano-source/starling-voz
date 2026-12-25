//! The Windows executable's stack and icon, as packaging/windows/exe.rs gives Sunrise's, with Starling Voz's own icon.
fn main() {
    const ICON: &str = "../../packaging/icons/starling-voz.ico";
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Startup builds the game by value on the main thread; Windows gives it 1 MiB.
    let stack = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => "/STACK:8388608",
        _ => "-Wl,--stack,8388608",
    };
    println!("cargo:rustc-link-arg-bin=starling-voz={stack}");
    if let Err(e) = winresource::WindowsResource::new().set_icon(ICON).compile() {
        println!("cargo:warning=building without the icon: {e}");
    }
}
