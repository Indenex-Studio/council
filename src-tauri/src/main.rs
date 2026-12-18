// No console window on other platforms; harmless on Linux.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `council mcp …` is the MCP helper the CLIs start (milestone 6). Everything else opens the app.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        std::process::exit(council_lib::mcp::helper::run());
    }
    // `council node` is what another computer's Council runs here over SSH (Settings → Devices).
    if std::env::args().nth(1).as_deref() == Some("node") {
        std::process::exit(council_lib::node::run());
    }
    council_lib::run()
}
