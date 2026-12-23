//! For tests: a loopback HTTP server that replays canned Messages API replies, one per request, and remembers what it was sent.
//! The eval's tests and the CLI's use it, so that no test needs a network or a key. It listens on 127.0.0.1 only.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct Canned {
    pub status: u16,
    pub body: String,
}

impl Canned {
    pub fn json(status: u16, body: Value) -> Self { Self { status, body: body.to_string() } }
    pub fn raw(status: u16, body: &str) -> Self { Self { status, body: body.to_string() } }
}

/// An assistant turn that ends (`stop_reason: end_turn`) with this text.
pub fn text_turn(text: &str, input_tokens: u64, output_tokens: u64) -> Canned {
    Canned::json(200, json!({
        "id": "msg_canned", "type": "message", "role": "assistant", "model": "canned", "stop_reason": "end_turn", "stop_sequence": null,
        "content": [{"type": "text", "text": text}],
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens}
    }))
}

/// An assistant turn that calls tools: `(tool_use id, tool name, input)`.
pub fn tool_turn(calls: &[(&str, &str, Value)], input_tokens: u64, output_tokens: u64) -> Canned {
    let content: Vec<Value> = calls.iter().map(|(id, name, input)| json!({"type": "tool_use", "id": id, "name": name, "input": input})).collect();
    Canned::json(200, json!({
        "id": "msg_canned", "type": "message", "role": "assistant", "model": "canned", "stop_reason": "tool_use", "stop_sequence": null,
        "content": content,
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens}
    }))
}

#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct MockAnthropic {
    /// `http://127.0.0.1:<port>`
    pub url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    stop: Arc<AtomicBool>,
    addr: std::net::SocketAddr,
    join: Option<std::thread::JoinHandle<()>>,
}

fn serve(mut stream: TcpStream, replies: &Mutex<std::collections::VecDeque<Canned>>, log: &Mutex<Vec<Recorded>>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(20)))?;
    let mut r = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (mut headers, mut len) = (vec![], 0usize);
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" { break; }
        if let Some((k, v)) = line.trim_end().split_once(':') {
            if k.eq_ignore_ascii_case("content-length") { len = v.trim().parse().unwrap_or(0); }
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    log.lock().unwrap().push(Recorded { path, headers, body: String::from_utf8_lossy(&body).into_owned() });
    let reply = replies.lock().unwrap().pop_front().unwrap_or_else(|| Canned::json(500, json!({"type": "error", "error": {"type": "api_error", "message": "no canned reply left"}})));
    let text = match reply.status { 200 => "OK", 400 => "Bad Request", 401 => "Unauthorized", 429 => "Too Many Requests", 500 => "Internal Server Error", 529 => "Overloaded", _ => "Status" };
    write!(stream, "HTTP/1.1 {} {text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", reply.status, reply.body.len(), reply.body)?;
    stream.flush()
}

impl MockAnthropic {
    pub fn start(replies: Vec<Canned>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(vec![]));
        let stop = Arc::new(AtomicBool::new(false));
        let (log, flag) = (requests.clone(), stop.clone());
        let queue = Mutex::new(replies.into_iter().collect::<std::collections::VecDeque<_>>());
        let join = std::thread::spawn(move || {
            for conn in listener.incoming() {
                if flag.load(Ordering::SeqCst) { break; }
                if let Ok(c) = conn { let _ = serve(c, &queue, &log); }
            }
        });
        Self { url: format!("http://{addr}"), requests, stop, addr, join: Some(join) }
    }

    pub fn requests(&self) -> Vec<Recorded> { self.requests.lock().unwrap().clone() }
}

impl Drop for MockAnthropic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr); // wake the accept
        if let Some(j) = self.join.take() { let _ = j.join(); }
    }
}
