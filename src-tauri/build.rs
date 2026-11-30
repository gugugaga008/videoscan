fn main() {
    tauri_build::build();
    // Tauri embeds this dependency for the app binary, but Rust's lib-test executable
    // also links the native dialog code. It must opt into comctl32 v6 as well.
    #[cfg(windows)]
    {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'");
    }
}
