//! Helpers for the black-box conformance suite: spawn the compiled binary in
//! a hermetic environment and drive raw HTTP/1.1 and WebSocket frames over a
//! loopback socket. Kept out of the test file so each stays under the 200-line
//! target.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Hermetic stand-ins for the built `ui/dist` bundle (#1239): the suite must
/// pass on a bare `cargo test` without a prior `npm run build:ui`, so the
/// gateway is pointed at a fixture directory via `KERVAN_UI_DIST`.
pub const FIXTURE_INDEX: &str =
    "<!doctype html><html lang=\"en\"><head><title>Kervan</title></head>\
     <body><div id=\"root\"></div></body></html>\n";
pub const FIXTURE_APP_JS: &[u8] = b"console.log('kervan-ui-fixture');\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n// fixture-pad 0123456789abcdef\n";

pub struct Gateway {
    pub child: Child,
    pub addr: String,
    _home: TempDir,
    _workspace: TempDir,
}

impl Gateway {
    pub fn start() -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let workspace = tempfile::Builder::new()
            .prefix("kervan-web-test-")
            .tempdir()
            .expect("temp workspace");
        let runtime = workspace.path().join("runtime");
        std::fs::create_dir_all(&runtime).expect("runtime dir");
        let ui_dist = workspace.path().join("ui-dist");
        std::fs::create_dir_all(&ui_dist).expect("ui dist dir");
        std::fs::write(ui_dist.join("index.html"), FIXTURE_INDEX).expect("fixture index");
        std::fs::write(ui_dist.join("app.js"), FIXTURE_APP_JS).expect("fixture app");
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("ephemeral port")
            .local_addr()
            .expect("local addr")
            .port();
        let addr = format!("127.0.0.1:{port}");
        let child = Command::new(env!("CARGO_BIN_EXE_kervan-web"))
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .current_dir(workspace.path())
            .env("KERVAN_HOME", home.path())
            .env("HOME", home.path())
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("KERVAN_SOCKET_DIR", &runtime)
            .env("KERVAN_WEB_TOKEN", TOKEN)
            .env("KERVAN_UI_DIST", &ui_dist)
            .env("KERVAN_WEB_ALLOWED_ROOTS", workspace.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn kervan-web");
        let gateway = Self {
            child,
            addr,
            _home: home,
            _workspace: workspace,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if TcpStream::connect(&gateway.addr).is_ok() {
                return gateway;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("kervan-web never bound {}", gateway.addr);
    }

    pub fn request(&self, raw: &str) -> (u16, String, Vec<u8>) {
        request(&self.addr, raw.as_bytes())
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn request(addr: &str, raw: &[u8]) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    stream.write_all(raw).expect("write request");
    let mut buffer = Vec::new();
    let _ = stream.read_to_end(&mut buffer); // Connection: close ends the body
    let split = buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("HTTP header terminator")
        + 4;
    let head = String::from_utf8_lossy(&buffer[..split]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .expect("status code");
    (status, head, buffer[split..].to_vec())
}

pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        })
        .map(|(_, value)| value.trim())
}

pub fn ws_handshake(addr: &str, auth: &str) -> TcpStream {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let request = format!(
        "GET /ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{auth}\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .expect("send handshake");
    let mut buffer = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).expect("read handshake");
        buffer.push(byte[0]);
        if buffer.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buffer).into_owned();
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "unexpected handshake: {head}"
    );
    stream
}

pub fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).expect("read frame header");
    let opcode = head[0] & 0x0f;
    let mut length = (head[1] & 0x7f) as usize;
    if length == 126 {
        let mut bytes = [0u8; 2];
        stream.read_exact(&mut bytes).expect("read extended length");
        length = u16::from_be_bytes(bytes) as usize;
    } else if length == 127 {
        let mut bytes = [0u8; 8];
        stream.read_exact(&mut bytes).expect("read extended length");
        length = u64::from_be_bytes(bytes) as usize;
    }
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).expect("read frame body");
    (opcode, payload)
}
