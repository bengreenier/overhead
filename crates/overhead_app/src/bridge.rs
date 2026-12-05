//! The bridge: agents outside overhead (Claude Code in a terminal, any MCP
//! client) use the board tools too.
//!
//! - The app listens on a Unix socket while Settings → Agents → "Let
//!   outside agents use the board" is on ([`Bridge`]). Each line is one
//!   JSON-RPC message of MCP; answers go back the same way.
//! - `overhead mcp` ([`run_client`]) is a stdio MCP server that relays to
//!   that socket, so: `claude mcp add overhead -- overhead mcp`.
//!
//! Requests are answered like the in-app server (`app_tools::handle_with`,
//! board tools only). Board tool calls go to the workspace with the caller
//! [`OUTSIDE`] and come back through [`Bridge::answer`].

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use serde_json::{Value, json};

use crate::app_tools::{Offer, Outcome, Reply};
use crate::model::{NodeId, SessionId, Target};

/// The caller of tool calls from outside: no session (ids start at 1).
pub const OUTSIDE: Target = Target {
    session: SessionId(0),
    node: NodeId(0),
};

/// Board request ids from the bridge start here (the in-app server's count
/// up from 1), so a reply finds its way back.
pub const FIRST_ID: u64 = 1 << 48;

/// The socket for a data dir. In the temp dir, named by a hash of the data
/// dir: socket paths are limited to ~104 bytes, and data dirs can be long.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data_dir.hash(&mut h);
    std::env::temp_dir().join(format!("overhead-{:016x}.sock", h.finish()))
}

/// A board tool call from outside, for the workspace.
pub struct BridgeCall {
    pub id: u64,
    pub tool: String,
    pub args: Value,
}

type Respond = Box<dyn FnOnce(Reply) + Send>;

/// The listening side, owned by the workspace while the setting is on.
/// Dropping it stops listening and removes the socket.
pub struct Bridge {
    path: PathBuf,
    calls: mpsc::Receiver<BridgeCall>,
    replies: Arc<Mutex<HashMap<u64, Respond>>>,
    stop: Arc<AtomicBool>,
}

impl Bridge {
    /// Listen at `path`. Fails if another overhead is already listening
    /// there (one per data dir).
    pub fn start(path: PathBuf) -> std::io::Result<Self> {
        if path.exists() {
            if UnixStream::connect(&path).is_ok() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    "another overhead is already listening",
                ));
            }
            // Left over from a run that didn't clean up.
            std::fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let (tx, calls) = mpsc::channel();
        let replies: Arc<Mutex<HashMap<u64, Respond>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let next = Arc::new(AtomicU64::new(FIRST_ID));
        {
            let (replies, stop) = (replies.clone(), stop.clone());
            std::thread::Builder::new()
                .name("overhead-bridge".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let (tx, replies, next) =
                                    (tx.clone(), replies.clone(), next.clone());
                                let _ = std::thread::Builder::new()
                                    .name("overhead-bridge-conn".into())
                                    .spawn(move || serve(stream, tx, replies, next));
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                std::thread::sleep(std::time::Duration::from_millis(100));
                            }
                            Err(e) => {
                                eprintln!("overhead: bridge stopped: {e}");
                                break;
                            }
                        }
                    }
                })?;
        }
        Ok(Self {
            path,
            calls,
            replies,
            stop,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Board tool calls that arrived since the last poll.
    pub fn poll(&self) -> Vec<BridgeCall> {
        self.calls.try_iter().collect()
    }

    /// Answer call `id` (a no-op if its client went away).
    pub fn answer(&self, id: u64, text: &str, is_error: bool) {
        if let Some(respond) = self.replies.lock().unwrap().remove(&id) {
            respond(Reply::Result(crate::app_tools::tool_text(text, is_error)));
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// One client connection: read lines, answer each.
fn serve(
    stream: UnixStream,
    calls: mpsc::Sender<BridgeCall>,
    replies: Arc<Mutex<HashMap<u64, Respond>>>,
    next: Arc<AtomicU64>,
) {
    // The listener is non-blocking; this connection shouldn't be.
    let _ = stream.set_nonblocking(false);
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let writer = Arc::new(Mutex::new(writer));
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                write_line(
                    &writer,
                    &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}}),
                );
                continue;
            }
        };
        let Some(rpc_id) = message.get("id").cloned() else {
            continue; // a notification
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").and_then(Value::as_object);
        let respond: Respond = {
            let writer = writer.clone();
            Box::new(move |reply| write_line(&writer, &response(rpc_id, reply)))
        };
        let offer = Offer {
            verdict: false,
            board: true,
            outcomes: Vec::new(),
        };
        match crate::app_tools::handle_with(method, params, &offer) {
            Outcome::Reply(reply) | Outcome::Verdict(reply, _) => respond(reply),
            Outcome::Board(tool, args) => {
                let id = next.fetch_add(1, Ordering::Relaxed);
                replies.lock().unwrap().insert(id, respond);
                if calls.send(BridgeCall { id, tool, args }).is_err() {
                    break; // the bridge is gone
                }
            }
        }
    }
}

fn response(id: Value, reply: Reply) -> Value {
    match reply {
        Reply::Result(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Reply::Error(code, message) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    }
}

fn write_line(writer: &Mutex<UnixStream>, value: &Value) {
    let mut w = writer.lock().unwrap();
    let _ = writeln!(w, "{value}");
    let _ = w.flush();
}

/// `overhead mcp`: relay stdio (MCP from the client) to the app's socket.
pub fn run_client() -> ! {
    let Some(dir) = crate::persist::data_dir() else {
        eprintln!("overhead mcp: no data directory");
        std::process::exit(1);
    };
    let path = socket_path(&dir);
    let stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(_) => {
            eprintln!(
                "overhead mcp: overhead isn't running, or Settings → Board tools → \
                 \"Let outside agents use the board\" is off ({})",
                path.display()
            );
            std::process::exit(1);
        }
    };
    let Ok(mut to_app) = stream.try_clone() else {
        std::process::exit(1);
    };
    // App → stdout on its own thread; stdin → app here. Either side
    // closing ends the relay.
    std::thread::spawn(move || {
        let mut out = std::io::stdout();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
        std::process::exit(0);
    });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if writeln!(to_app, "{line}").is_err() {
            break;
        }
    }
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(stream: &mut UnixStream, reader: &mut impl BufRead, message: Value) -> Value {
        writeln!(stream, "{message}").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn a_client_lists_tools_and_board_calls_round_trip_through_the_app() {
        let dir = std::env::temp_dir().join(format!("overhead-bridge-test-{}", std::process::id()));
        let bridge = Bridge::start(socket_path(&dir)).unwrap();
        // A second overhead on the same data dir doesn't steal it.
        assert!(Bridge::start(socket_path(&dir)).is_err());

        let mut stream = UnixStream::connect(bridge.path()).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let init = ask(
            &mut stream,
            &mut reader,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
        );
        assert_eq!(init["id"], 1);
        assert!(init["result"]["capabilities"]["tools"].is_object());
        // Notifications get no answer; the next line answers tools/list.
        writeln!(
            stream,
            "{}",
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .unwrap();
        let list = ask(
            &mut stream,
            &mut reader,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        );
        let names: Vec<_> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"spawn_agent".to_string()));
        assert!(!names.contains(&"submit_verdict".to_string()));

        // A board call reaches the app; its answer reaches the client.
        writeln!(
            stream,
            "{}",
            json!({"jsonrpc": "2.0", "id": "b", "method": "tools/call", "params": {"name": "board", "arguments": {}}})
        )
        .unwrap();
        let call = (0..50)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                bridge.poll().pop()
            })
            .expect("the call reaches the app");
        assert_eq!(call.tool, "board");
        assert!(call.id >= FIRST_ID);
        bridge.answer(call.id, "swarm 1 \"x\"", false);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], "b");
        assert_eq!(answer["result"]["content"][0]["text"], "swarm 1 \"x\"");

        let path = bridge.path().to_path_buf();
        drop(bridge);
        assert!(!path.exists(), "the socket goes with the bridge");
    }
}
