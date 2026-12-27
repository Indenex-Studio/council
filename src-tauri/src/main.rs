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
    // `council shortcut` writes the app-menu entry for scripts/install.sh.
    if std::env::args().nth(1).as_deref() == Some("shortcut") {
        std::process::exit(council_lib::shortcut::command(&std::env::args().skip(2).collect::<Vec<_>>()));
    }
    council_lib::run()
}
