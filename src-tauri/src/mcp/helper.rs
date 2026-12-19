//! `council mcp`: the MCP server the CLIs start (stdio). It is only a relay: each JSON-RPC request is
//! sent, with this session's token, to the running app over a Unix socket in `$XDG_RUNTIME_DIR`
//! (mode 0600). It never opens a network port. Every request gets its own connection, so a slow call
//! (ask_user) doesn't hold up the others.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

fn relay(socket: &str, token: &str, msg: &Value) -> Value {
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let fail = |m: String| json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": m}});
    let mut s = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(e) => return fail(format!("Council isn't reachable ({e}). Is the app still running?")),
    };
    let line = json!({"token": token, "msg": msg}).to_string();
    if s.write_all(line.as_bytes()).and_then(|_| s.write_all(b"\n")).is_err() {
        return fail("Lost the connection to Council".into());
    }
    let mut out = String::new();
    match BufReader::new(s).read_line(&mut out) {
        Ok(n) if n > 0 => serde_json::from_str(&out).unwrap_or_else(|_| fail("Council sent a bad reply".into())),
        _ => fail("Council closed the connection".into()),
    }
}

pub fn run() -> i32 {
    let (Ok(socket), Ok(token)) = (std::env::var("COUNCIL_SOCKET"), std::env::var("COUNCIL_TOKEN")) else {
        eprintln!("council mcp: started without COUNCIL_SOCKET / COUNCIL_TOKEN; it is meant to be started by Council's workers");
        return 2;
    };
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let stdin = std::io::stdin();
    let mut handles = vec![];
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg.get("id").is_none() {
            continue; // notifications (e.g. notifications/initialized) need no answer
        }
        let (socket, token, out) = (socket.clone(), token.clone(), out.clone());
        handles.push(std::thread::spawn(move || {
            let reply = super::transfer::intercept(&msg, |frame| relay(&socket,&token,&frame))
                .unwrap_or_else(|| relay(&socket, &token, &msg));
            let mut o = out.lock().unwrap_or_else(|p| p.into_inner());
            let _ = writeln!(o, "{reply}");
            let _ = o.flush();
        }));
        handles.retain(|h| !h.is_finished());
    }
    for h in handles {
        let _ = h.join();
    }
    0
}
