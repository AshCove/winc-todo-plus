use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_FRAME: usize = 64 << 20;

#[derive(Debug)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Response {
        id: u64,
        result: Option<Value>,
        error: Option<Value>,
    },
    EmbeddedScanComplete {
        generation: u64,
        result: crate::embedded::EmbeddedScanResult,
    },
    Tick,
    Exit,
}

type ReplyWaiter = Sender<Result<Value, Value>>;

struct Shared {
    out: Mutex<Box<dyn Write + Send>>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, ReplyWaiter>>,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Host {
    shared: Arc<Shared>,
}

impl Host {
    pub fn stdio() -> Self {
        Self::new(io::stdout())
    }

    pub fn new(out: impl Write + Send + 'static) -> Self {
        Self {
            shared: Arc::new(Shared {
                out: Mutex::new(Box::new(out)),
                next_id: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                closed: AtomicBool::new(false),
            }),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    pub fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        if let Ok(mut pending) = self.shared.pending.lock() {
            pending.clear();
        }
    }

    fn send_value(&self, msg: &Value) -> bool {
        if self.is_closed() {
            return false;
        }
        let Ok(body) = serde_json::to_vec(msg) else {
            return false;
        };
        let failed = {
            let Ok(mut out) = self.shared.out.lock() else {
                return false;
            };
            write_frame(&mut *out, &body).is_err()
        };
        if failed {
            self.shutdown();
            return false;
        }
        true
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send_value(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }));
    }

    /// Sends a JSON-RPC request without blocking for the response (e.g. `winc/watchFiles`, `winc/showPick`).
    /// Returns the assigned request ID when sent so the caller can match `Incoming::Response`.
    pub fn request_async(&self, method: &str, params: Value) -> Option<u64> {
        if self.is_closed() {
            return None;
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        self.send_value(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .then_some(id)
    }

    pub fn respond(&self, id: Value, result: Value) {
        self.send_value(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        }));
    }

    pub fn respond_error(&self, id: Value, code: i32, message: &str) {
        self.send_value(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message
            }
        }));
    }

    /// Sends a JSON-RPC request to Winc and waits for its response up to `timeout`.
    pub fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        if self.is_closed() {
            return Err("host connection closed".to_owned());
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut pending = self.shared.pending.lock().unwrap();
            pending.insert(id, tx);
        }
        let sent = self.send_value(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        if !sent {
            let mut pending = self.shared.pending.lock().unwrap();
            pending.remove(&id);
            return Err("failed to send request".to_owned());
        }
        match rx.recv_timeout(timeout) {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(err)) => Err(err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("request failed")
                .to_owned()),
            Err(_) => {
                if let Ok(mut pending) = self.shared.pending.lock() {
                    pending.remove(&id);
                }
                Err(format!("request {method} timed out"))
            }
        }
    }

    fn resolve_reply(&self, msg: &Value) -> bool {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            return false;
        };
        let waiter = {
            let mut pending = self.shared.pending.lock().unwrap();
            pending.remove(&id)
        };
        let Some(tx) = waiter else {
            return false;
        };
        if let Some(err) = msg.get("error")
            && !err.is_null()
        {
            let _ = tx.send(Err(err.clone()));
        } else {
            let _ = tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
        }
        true
    }

    /// Spawns a background reader thread on `input`, forwarding requests/notifications to `tx`.
    pub fn spawn_reader(
        &self,
        mut input: impl BufRead + Send + 'static,
        tx: Sender<Incoming>,
    ) -> thread::JoinHandle<()> {
        let host = self.clone();
        thread::spawn(move || {
            while let Some(msg) = read_frame(&mut input) {
                let method = msg
                    .get("method")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                match method {
                    None => {
                        if !host.resolve_reply(&msg)
                            && let Some(id) = msg.get("id").and_then(Value::as_u64)
                        {
                            let error = msg.get("error").filter(|e| !e.is_null()).cloned();
                            let result = if error.is_some() {
                                None
                            } else {
                                Some(msg.get("result").cloned().unwrap_or(Value::Null))
                            };
                            if tx.send(Incoming::Response { id, result, error }).is_err() {
                                host.shutdown();
                                return;
                            }
                        }
                    }
                    Some(m) if m == "winc/exit" => {
                        let _ = tx.send(Incoming::Exit);
                        host.shutdown();
                        return;
                    }
                    Some(m) if m == "$/cancelRequest" => {
                        // Phase 1 requests finish in milliseconds; ignore cancels gracefully.
                    }
                    Some(method) => {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        let event = match msg.get("id") {
                            Some(id) if !id.is_null() => Incoming::Request {
                                id: id.clone(),
                                method,
                                params,
                            },
                            _ => Incoming::Notification { method, params },
                        };
                        if tx.send(event).is_err() {
                            host.shutdown();
                            return;
                        }
                    }
                }
            }
            let _ = tx.send(Incoming::Exit);
            host.shutdown();
        })
    }

    /// Spawns a periodic ticker thread for refreshing active elapsed time in status bar / Doing view.
    pub fn spawn_ticker(&self, interval: Duration, tx: Sender<Incoming>) -> thread::JoinHandle<()> {
        let host = self.clone();
        thread::spawn(move || {
            let step = Duration::from_secs(1);
            let mut elapsed = Duration::ZERO;
            while !host.is_closed() {
                thread::sleep(step);
                elapsed += step;
                if elapsed >= interval {
                    elapsed = Duration::ZERO;
                    if tx.send(Incoming::Tick).is_err() {
                        break;
                    }
                }
            }
        })
    }
}

pub fn read_frame(mut input: impl BufRead) -> Option<Value> {
    let mut length: Option<usize> = None;
    let mut header_budget: u64 = 8192;
    loop {
        let mut line = String::new();
        let count = input
            .by_ref()
            .take(header_budget)
            .read_line(&mut line)
            .ok()?;
        if count == 0 || !line.ends_with('\n') {
            return None;
        }
        header_budget = header_budget.saturating_sub(count as u64);
        if line == "\r\n" || line == "\n" {
            break;
        }
        let (name, value) = line.trim().split_once(':')?;
        if name.eq_ignore_ascii_case("Content-Length") {
            length = Some(value.trim().parse::<usize>().ok()?);
        }
    }
    let length = length.filter(|&n| n <= MAX_FRAME)?;
    let mut body = Vec::with_capacity(length.min(64 << 10));
    input
        .by_ref()
        .take(length as u64)
        .read_to_end(&mut body)
        .ok()?;
    if body.len() != length {
        return None;
    }
    serde_json::from_slice(&body).ok()
}

pub fn write_frame(mut out: impl Write, body: &[u8]) -> io::Result<()> {
    write!(out, "Content-Length: {}\r\n\r\n", body.len())?;
    out.write_all(body)?;
    out.flush()
}

pub fn event_channel() -> (Sender<Incoming>, Receiver<Incoming>) {
    mpsc::channel()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_content_length_frame() {
        let mut buf = Vec::new();
        let payload =
            json!({"jsonrpc": "2.0", "method": "winc/notify", "params": {"message": "ok"}});
        let bytes = serde_json::to_vec(&payload).unwrap();
        write_frame(&mut buf, &bytes).unwrap();

        let decoded = read_frame(io::Cursor::new(buf)).unwrap();
        assert_eq!(decoded, payload);
    }
}
