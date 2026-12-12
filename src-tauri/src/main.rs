// Hide the console window in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use zesp_connect_lib::bridge;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--mcp") => std::process::exit(bridge::mcp::main()),
        Some("cli") => std::process::exit(bridge::cli::main(&args[1..])),
        _ => zesp_connect_lib::run(),
    }
}
