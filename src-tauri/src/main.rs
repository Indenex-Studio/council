// No console window on other platforms; harmless on Linux.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `council mcp …` is the MCP helper the CLIs start (milestone 6). Everything else opens the app.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        eprintln!("council mcp: not available yet (milestone 6)");
        std::process::exit(2);
    }
    council_lib::run()
}
