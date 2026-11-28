//! `Beaver3D --mcp`: a Model Context Protocol server over stdio.
//!
//! MCP clients (Claude Desktop, Claude Code, OpenAI Codex and others) start this process
//! and exchange newline-delimited JSON-RPC 2.0 with it. It answers the
//! protocol itself, so a client can connect before Beaver3D is open, and
//! forwards each tool call to the running app's MCP Server plugin. When the
//! app is not reachable, tool calls report that as a tool error the model
//! can relay to the user.

use super::{server, tools};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

/// Protocol revisions this server implements, newest first.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const PROGRESS_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(5)
};

type Output = Arc<Mutex<Box<dyn Write + Send>>>;

fn send(out: &Output, message: &Value) {
    let mut line = message.to_string();
    line.push('\n');
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    let _ = out.write_all(line.as_bytes());
    let _ = out.flush();
}

fn reply(out: &Output, id: &Value, result: Value) {
    send(out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn fail(out: &Output, id: &Value, code: i64, message: &str) {
    send(
        out,
        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    );
}

pub(crate) fn run() -> Result<(), String> {
    let out: Output = Arc::new(Mutex::new(Box::new(io::stdout())));
    serve(io::stdin().lock(), out, server::call)
}

/// Serve requests from `input` until it closes. `call` reaches the app.
fn serve(
    input: impl BufRead,
    out: Output,
    call: fn(&str, &Value) -> Result<Value, String>,
) -> Result<(), String> {
    let mut workers = Vec::new();
    for line in input.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(error) => {
                fail(&out, &Value::Null, -32700, &format!("Parse error: {error}"));
                continue;
            }
        };
        if !message.is_object() {
            fail(
                &out,
                &Value::Null,
                -32600,
                "Batched requests are not supported.",
            );
            continue;
        }
        if let Some(worker) = handle(message, &out, call) {
            workers.push(worker);
        }
        workers.retain(|worker: &std::thread::JoinHandle<()>| !worker.is_finished());
    }
    // Let calls already forwarded to the app answer before exiting.
    for worker in workers {
        let _ = worker.join();
    }
    Ok(())
}

fn handle(
    message: Value,
    out: &Output,
    call: fn(&str, &Value) -> Result<Value, String>,
) -> Option<std::thread::JoinHandle<()>> {
    let method = message["method"].as_str().unwrap_or_default();
    // Notifications (no id) need no answer; responses to our requests do not occur.
    let id = message.get("id")?.clone();
    let params = &message["params"];
    match method {
        "initialize" => {
            let requested = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == requested)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            reply(
                out,
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {
                        "name": tools::SERVER_NAME,
                        "title": "Beaver3D",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": tools::INSTRUCTIONS,
                }),
            );
        }
        "ping" => reply(out, &id, json!({})),
        "tools/list" => reply(out, &id, tools::list()),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default().to_owned();
            if !tools::exists(&name) {
                fail(out, &id, -32602, &format!("Unknown tool: {name}"));
                return None;
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let token = params["_meta"]["progressToken"].clone();
            let out = out.clone();
            return std::thread::Builder::new()
                .name("mcp-tool".into())
                .spawn(move || {
                    let (done, finished) = mpsc::channel::<()>();
                    // Progress notifications keep clients that reset their
                    // timeout on progress waiting through long renders.
                    let ticker = (!token.is_null()).then(|| {
                        let out = out.clone();
                        std::thread::spawn(move || {
                            let mut tick = 0;
                            while finished.recv_timeout(PROGRESS_INTERVAL)
                                == Err(mpsc::RecvTimeoutError::Timeout)
                            {
                                tick += 1;
                                send(
                                    &out,
                                    &json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {
                                        "progressToken": token,
                                        "progress": tick,
                                        "message": "Waiting for Beaver3D…",
                                    }}),
                                );
                            }
                        })
                    });
                    let result = call(&name, &arguments).unwrap_or_else(tools::error);
                    drop(done);
                    if let Some(ticker) = ticker {
                        let _ = ticker.join();
                    }
                    reply(&out, &id, result);
                })
                .ok();
        }
        _ => fail(out, &id, -32601, &format!("Method not found: {method}")),
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn exchange(requests: &[Value], call: fn(&str, &Value) -> Result<Value, String>) -> Vec<Value> {
        let captured = Captured::default();
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        serve(
            io::Cursor::new(input.into_bytes()),
            Arc::new(Mutex::new(Box::new(captured.clone()))),
            call,
        )
        .unwrap();
        let bytes = captured.0.lock().unwrap().clone();
        String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn echo(tool: &str, arguments: &Value) -> Result<Value, String> {
        Ok(tools::text(format!("{tool} {arguments}")))
    }

    fn offline(_: &str, _: &Value) -> Result<Value, String> {
        Err("Beaver3D is not running".into())
    }

    #[test]
    fn handshake_lists_tools_and_answers_pings() {
        let responses = exchange(
            &[
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
                json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}),
                json!({"jsonrpc": "2.0", "id": 4, "method": "resources/list"}),
            ],
            echo,
        );
        assert_eq!(responses.len(), 4, "{responses:?}");
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(responses[0]["result"]["serverInfo"]["name"], "beaver3d");
        assert!(responses[0]["result"]["capabilities"]["tools"].is_object());
        assert!(responses[1]["result"]["tools"].as_array().unwrap().len() >= 10);
        assert_eq!(responses[2]["result"], json!({}));
        assert_eq!(responses[3]["error"]["code"], -32601);
        let unknown = exchange(
            &[
                json!({"jsonrpc": "2.0", "id": "a", "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}),
            ],
            echo,
        );
        assert_eq!(
            unknown[0]["result"]["protocolVersion"],
            PROTOCOL_VERSIONS[0]
        );
    }

    #[test]
    fn long_calls_send_progress_until_they_finish() {
        fn slow(_: &str, _: &Value) -> Result<Value, String> {
            std::thread::sleep(Duration::from_millis(150));
            Ok(tools::text("done"))
        }
        let responses = exchange(
            &[
                json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {
                "name": "render", "arguments": {}, "_meta": {"progressToken": "t"}}}),
            ],
            slow,
        );
        let (last, progress) = responses.split_last().unwrap();
        assert_eq!(last["id"], 9);
        assert_eq!(last["result"]["content"][0]["text"], "done");
        assert!(
            (2..20).contains(&progress.len()),
            "{} notifications",
            progress.len()
        );
        for (tick, note) in progress.iter().enumerate() {
            assert_eq!(note["method"], "notifications/progress");
            assert_eq!(note["params"]["progressToken"], "t");
            assert_eq!(note["params"]["progress"], tick + 1);
        }
    }

    #[test]
    fn tool_calls_are_forwarded_and_offline_apps_are_tool_errors() {
        let call = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "get_scene", "arguments": {"x": 1}}});
        let forwarded = exchange(std::slice::from_ref(&call), echo);
        assert_eq!(forwarded[0]["id"], 7);
        assert_eq!(
            forwarded[0]["result"]["content"][0]["text"],
            "get_scene {\"x\":1}"
        );
        let offline = exchange(&[call], offline);
        assert_eq!(offline[0]["result"]["isError"], true);
        assert!(
            offline[0]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("not running")
        );
        let unknown = exchange(
            &[
                json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "rm_rf"}}),
            ],
            echo,
        );
        assert_eq!(unknown[0]["error"]["code"], -32602);
        let garbage = exchange(&[json!([1, 2])], echo);
        assert_eq!(garbage[0]["error"]["code"], -32600);
    }
}
