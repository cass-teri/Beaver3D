//! The plugin's local endpoint and the client the `--mcp` bridge uses.
//!
//! While the plugin is on, the app listens on an ephemeral port on the
//! loopback interface and writes the port and a random token to
//! `mcp-server.json` in Beaver3D's per-user settings folder. Each tool call
//! is one connection carrying one JSON line,
//! `{"token": …, "tool": …, "arguments": {…}}`, answered by one JSON line
//! holding an MCP `CallToolResult`. Calls are queued for the UI thread, which
//! runs them between frames.

use eframe::egui;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

const DISCOVERY_FILE: &str = "mcp-server.json";
/// Largest request line; tool arguments are small.
const MAX_REQUEST: u64 = 1 << 20;
/// Largest response line: a 2048 px PNG with room to spare.
const MAX_RESPONSE: u64 = 64 << 20;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest a call may wait for the app, beyond any render wait it asked for.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// A tool call waiting for the UI thread.
pub(super) struct Call {
    pub(super) tool: String,
    pub(super) arguments: Value,
    pub(super) reply: mpsc::Sender<Value>,
}

pub(super) struct Server {
    pub(super) port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    discovery: Option<PathBuf>,
}

fn discovery_path() -> Option<PathBuf> {
    std::env::var_os("BEAVER_MCP_DISCOVERY")
        .map(PathBuf::from)
        .or_else(|| crate::preferences::directory().map(|dir| dir.join(DISCOVERY_FILE)))
}

/// 128 random bits. `RandomState` keys come from the operating system's
/// random source, so the hashes are unpredictable to other processes.
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    (0..2_u64)
        .map(|part| {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u64(part);
            hasher.write_u128(now);
            hasher.write_u32(std::process::id());
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn write_private(path: &PathBuf, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(contents)
}

impl Server {
    pub(super) fn start(ctx: egui::Context, calls: mpsc::Sender<Call>) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("Could not open a local port: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = random_token();
        let discovery = discovery_path();
        if let Some(path) = &discovery {
            let record = json!({
                "port": port,
                "token": token,
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
            });
            write_private(path, record.to_string().as_bytes())
                .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (stop, token) = (stop.clone(), token.clone());
            std::thread::Builder::new()
                .name("mcp-listener".into())
                .spawn(move || accept(listener, &token, &stop, &ctx, &calls))
                .map_err(|e| e.to_string())?
        };
        Ok(Self {
            port,
            token,
            stop,
            thread: Some(thread),
            discovery,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Remove the record only if it is still ours: another Beaver3D
        // window may have started its own server since.
        if let Some(path) = &self.discovery
            && let Ok(text) = fs::read_to_string(path)
            && serde_json::from_str::<Value>(&text)
                .is_ok_and(|record| record["token"] == self.token.as_str())
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn accept(
    listener: TcpListener,
    token: &str,
    stop: &AtomicBool,
    ctx: &egui::Context,
    calls: &mpsc::Sender<Call>,
) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, address)) if address.ip().is_loopback() => {
                let (token, ctx, calls) = (token.to_owned(), ctx.clone(), calls.clone());
                let _ = std::thread::Builder::new()
                    .name("mcp-call".into())
                    .spawn(move || serve(stream, &token, &ctx, &calls));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn serve(stream: TcpStream, token: &str, ctx: &egui::Context, calls: &mpsc::Sender<Call>) {
    // Accepted sockets can inherit the listener's non-blocking mode.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut line = String::new();
    let read = BufReader::new(stream.take(MAX_REQUEST)).read_line(&mut line);
    let response = match read
        .map_err(|e| e.to_string())
        .and_then(|_| serde_json::from_str::<Value>(&line).map_err(|e| e.to_string()))
    {
        Err(error) => json!({"error": format!("Bad request: {error}")}),
        Ok(request) if !same_token(request["token"].as_str().unwrap_or(""), token) => {
            json!({"error": "Beaver3D rejected the MCP token. Restart the MCP client so it reads the current one."})
        }
        Ok(request) => {
            let (reply, result) = mpsc::channel();
            let call = Call {
                tool: request["tool"].as_str().unwrap_or_default().to_owned(),
                arguments: request
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({})),
                reply,
            };
            if calls.send(call).is_err() {
                super::tools::error("The MCP Server plugin was turned off in Beaver3D.")
            } else {
                ctx.request_repaint();
                result.recv_timeout(CALL_TIMEOUT).unwrap_or_else(|_| {
                    super::tools::error(
                        "Beaver3D stopped answering this call (the plugin was turned off, or the app is busy).",
                    )
                })
            }
        }
    };
    let mut bytes = response.to_string().into_bytes();
    bytes.push(b'\n');
    let _ = writer.write_all(&bytes);
    let _ = writer.flush();
}

/// Call a tool in the running app. Used by the `--mcp` bridge.
pub(crate) fn call(tool: &str, arguments: &Value) -> Result<Value, String> {
    const NOT_RUNNING: &str = "Beaver3D is not running, or its MCP Server plugin is off. Open Beaver3D and turn on Plugins → MCP Server, then try again.";
    let path = discovery_path().ok_or("Cannot find Beaver3D's settings folder.")?;
    let record: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or(NOT_RUNNING)?;
    let port = record["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .ok_or(NOT_RUNNING)?;
    let address = (Ipv4Addr::LOCALHOST, port).into();
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|_| NOT_RUNNING)?;
    let request = json!({"token": record["token"], "tool": tool, "arguments": arguments});
    let mut bytes = request.to_string().into_bytes();
    bytes.push(b'\n');
    stream.write_all(&bytes).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(CALL_TIMEOUT + Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream.take(MAX_RESPONSE))
        .read_line(&mut line)
        .map_err(|e| format!("Lost the connection to Beaver3D: {e}"))?;
    let response: Value =
        serde_json::from_str(&line).map_err(|_| "Beaver3D closed the connection.".to_owned())?;
    match response["error"].as_str() {
        Some(error) => Err(error.to_owned()),
        None => Ok(response),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Point discovery at a private file for the duration of a test.
    pub(in crate::plugins::mcp) fn isolated_discovery() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: tests that touch the variable hold DISCOVERY_LOCK.
        unsafe { std::env::set_var("BEAVER_MCP_DISCOVERY", dir.path().join(DISCOVERY_FILE)) };
        dir
    }

    pub(in crate::plugins::mcp) static DISCOVERY_LOCK: std::sync::Mutex<()> =
        std::sync::Mutex::new(());

    #[test]
    fn tokens_are_long_and_distinct() {
        let (a, b) = (random_token(), random_token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(same_token(&a, &a.clone()));
        assert!(!same_token(&a, &b));
        assert!(!same_token(&a, &a[..31]));
    }

    #[test]
    fn calls_round_trip_and_bad_tokens_are_refused() {
        let _lock = DISCOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = isolated_discovery();
        assert!(
            call("get_scene", &json!({}))
                .unwrap_err()
                .contains("not running")
        );
        let (sender, calls) = mpsc::channel();
        let server = Server::start(egui::Context::default(), sender).unwrap();
        let answer = std::thread::spawn(move || {
            let call: Call = calls.recv().unwrap();
            assert_eq!(call.tool, "get_scene");
            assert_eq!(call.arguments["detail"], 2);
            call.reply.send(super::super::tools::text("hello")).unwrap();
            calls
        });
        let result = call("get_scene", &json!({"detail": 2})).unwrap();
        assert_eq!(result["content"][0]["text"], "hello");
        let calls = answer.join().unwrap();

        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        stream
            .write_all(b"{\"token\":\"wrong\",\"tool\":\"get_scene\"}\n")
            .unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        assert!(line.contains("rejected"), "{line}");
        assert!(calls.try_recv().is_err());

        let path = dir.path().join(DISCOVERY_FILE);
        assert!(path.is_file());
        drop(server);
        assert!(!path.exists());
        assert!(call("get_scene", &json!({})).is_err());
        drop(calls);
    }
}
