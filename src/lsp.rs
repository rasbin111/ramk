//! A small LSP client: JSON-RPC over the server's stdin and stdout.
use crate::config::Server;
use eframe::egui;
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{channel, Receiver},
};

pub struct Item {
    pub label: String,
    pub insert: String,
    pub filter: String,
}

/// A place in a file. `character` counts UTF-16 code units.
pub struct Location {
    pub path: PathBuf,
    pub line: usize,
    pub character: usize,
}

pub enum Reply {
    Completion(Vec<Item>),
    Definition(Option<Location>),
}

pub struct Lsp {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    next_id: i64,
    pending_completion: i64,
    pending_definition: i64,
    pub ready: bool,
}

fn read_message(r: &mut impl BufRead) -> io::Result<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            length = v.trim().parse().map_err(io::Error::other)?;
        }
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(io::Error::other)
}

pub fn uri(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if p.starts_with('/') { "file://" } else { "file:///" });
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = vec![];
    let mut i = 0;
    while i < rest.len() {
        let hex = rest.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()).filter(|_| rest[i] == b'%') {
            Some(byte) => {
                bytes.push(byte);
                i += 3;
            }
            None => {
                bytes.push(rest[i]);
                i += 1;
            }
        }
    }
    let mut path = String::from_utf8(bytes).ok()?;
    // Windows: "/C:/dir" becomes "C:/dir".
    if cfg!(windows) && path.starts_with('/') {
        path.remove(0);
    }
    Some(path.into())
}

/// The reply may be one location, a list of them, or a list of links.
fn parse_location(result: &Value) -> Option<Location> {
    let first = result.as_array().map_or(Some(result), |a| a.first())?;
    let uri = first["uri"].as_str().or_else(|| first["targetUri"].as_str())?;
    let range = ["range", "targetSelectionRange"].iter().find_map(|k| first.get(k))?;
    Some(Location {
        path: path_from_uri(uri)?,
        line: range["start"]["line"].as_u64()? as usize,
        character: range["start"]["character"].as_u64()? as usize,
    })
}

/// The nearest folder that looks like a project root.
fn root_of(file: &Path) -> PathBuf {
    const MARKERS: [&str; 7] = ["Cargo.toml", ".git", "go.mod", "package.json", "pyproject.toml", "build.zig", "compile_commands.json"];
    let parent = file.parent().unwrap_or(file);
    parent
        .ancestors()
        .find(|d| MARKERS.iter().any(|m| d.join(m).exists()))
        .unwrap_or(parent)
        .to_path_buf()
}

impl Lsp {
    pub fn start(server: &Server, file: &Path, ctx: egui::Context) -> io::Result<Self> {
        let root = root_of(file);
        let mut child = Command::new(&server.command)
            .args(&server.args)
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (tx, messages) = channel();
        std::thread::spawn(move || {
            while let Ok(msg) = read_message(&mut stdout) {
                if tx.send(msg).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        let mut lsp = Lsp { child, stdin, messages, next_id: 0, pending_completion: -1, pending_definition: -1, ready: false };
        lsp.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": uri(&root),
                "capabilities": { "textDocument": { "completion": {
                    "completionItem": { "snippetSupport": false }
                }}}
            }),
        );
        Ok(lsp)
    }

    fn send(&mut self, msg: Value) {
        let body = msg.to_string();
        // A dead server only means no more completions, so errors are ignored.
        let _ = write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len());
        let _ = self.stdin.flush();
    }

    fn request(&mut self, method: &str, params: Value) -> i64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn open(&mut self, file: &Path, language: &str, version: i64, text: String) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri(file), "languageId": language, "version": version, "text": text } }),
        );
    }

    pub fn change(&mut self, file: &Path, version: i64, text: String) {
        self.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": uri(file), "version": version },
                    "contentChanges": [{ "text": text }] }),
        );
    }

    pub fn close(&mut self, file: &Path) {
        self.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri(file) } }));
    }

    /// `character` counts UTF-16 code units, as the protocol requires.
    pub fn complete(&mut self, file: &Path, line: usize, character: usize) {
        self.pending_completion = self.request(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri(file) },
                    "position": { "line": line, "character": character } }),
        );
    }

    pub fn definition(&mut self, file: &Path, line: usize, character: usize) {
        self.pending_definition = self.request(
            "textDocument/definition",
            json!({ "textDocument": { "uri": uri(file) },
                    "position": { "line": line, "character": character } }),
        );
    }

    /// Handle incoming messages and return the answers to our requests.
    pub fn poll(&mut self) -> Vec<Reply> {
        let mut replies = vec![];
        while let Ok(msg) = self.messages.try_recv() {
            let id = msg.get("id").cloned();
            if let Some(method) = msg["method"].as_str() {
                // Servers wait for answers to their own requests.
                if let Some(id) = id {
                    let reply = match method {
                        "workspace/configuration" => {
                            let n = msg["params"]["items"].as_array().map_or(0, Vec::len);
                            Value::Array(vec![Value::Null; n])
                        }
                        _ => Value::Null,
                    };
                    self.send(json!({ "jsonrpc": "2.0", "id": id, "result": reply }));
                }
                continue;
            }
            let id = id.and_then(|v| v.as_i64());
            if id == Some(1) {
                self.ready = true;
                self.notify("initialized", json!({}));
            } else if id == Some(self.pending_completion) {
                replies.push(Reply::Completion(parse_items(&msg["result"])));
            } else if id == Some(self.pending_definition) {
                replies.push(Reply::Definition(parse_location(&msg["result"])));
            }
        }
        replies
    }
}

fn parse_items(result: &Value) -> Vec<Item> {
    let list = result.as_array().or_else(|| result["items"].as_array());
    let mut items: Vec<(String, Item)> = list
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let label = v["label"].as_str()?.trim().to_string();
            let insert = v["textEdit"]["newText"]
                .as_str()
                .or_else(|| v["insertText"].as_str())
                .unwrap_or(&label)
                .to_string();
            let filter = v["filterText"].as_str().unwrap_or(&label).trim().to_string();
            let sort = v["sortText"].as_str().unwrap_or(&label).to_string();
            Some((sort, Item { label, insert, filter }))
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items.into_iter().map(|(_, item)| item).collect()
}

impl Drop for Lsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_definition_reply() {
        let path = Path::new("/tmp/my dir/a.c");
        let range = json!({ "start": { "line": 2, "character": 4 } });
        let found = parse_location(&json!([{ "uri": uri(path), "range": range }])).unwrap();
        assert_eq!((found.path.as_path(), found.line, found.character), (path, 2, 4));
        assert!(parse_location(&Value::Null).is_none());
        assert!(parse_location(&json!([])).is_none());
    }
}
