fn main() {
    cfg_aliases::cfg_aliases! {
        wasm:    { target_arch = "wasm32" },
        native:  { not(target_arch = "wasm32") },
        android: { target_os = "android" },
        ios:     { target_os = "ios" },
        desktop: { all(native, not(android), not(ios)) },
        windows_gui: { all(desktop, target_os = "windows", not(debug_assertions)) },
    }
}
