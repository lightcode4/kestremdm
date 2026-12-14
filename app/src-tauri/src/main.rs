#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Launched by Chrome/Brave/Edge as the native-messaging host: answer over stdio, no window.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if vortex_engine::native_host::is_native_host_invocation(&args) {
        std::process::exit(vortex_engine::native_host::run_native_host());
    }
    vortex_app_lib::run()
}
