//! Client-side harness: spawn `kervan-web` hermetically and speak raw WS.

use super::daemon::{FakeDaemon, TOKEN};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub struct TestEnv {
    pub home: TempDir,
    pub workspace: TempDir,
    pub runtime: TempDir,
    pub daemon: FakeDaemon,
    pub gateway: Child,
    pub addr: String,
}

impl TestEnv {
    pub async fn start() -> Self {
        let temp = || {
            tempfile::Builder::new()
                .prefix("kervan-ws-test-")
                .tempdir()
                .expect("temp dir")
        };
        let home = temp();
        let workspace = temp();
        let runtime = temp();
        let daemon = FakeDaemon::start(runtime.path(), workspace.path()).await;
        let port = TcpListener::bind("127.0.0.1:0")
            .expect("ephemeral port")
            .local_addr()
            .expect("local addr")
            .port();
        let addr = format!("127.0.0.1:{port}");
        let gateway = Command::new(env!("CARGO_BIN_EXE_kervan-web"))
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .current_dir(workspace.path())
            .env("KERVAN_HOME", home.path())
            .env("HOME", home.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("KERVAN_SOCKET_DIR", runtime.path())
            .env("KERVAN_WEB_TOKEN", TOKEN)
            .env("KERVAN_WEB_ALLOWED_ROOTS", workspace.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn kervan-web");
        let env = Self {
            home,
            workspace,
            runtime,
            daemon,
            gateway,
            addr,
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if TcpStream::connect(&env.addr).is_ok() {
                return env;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("kervan-web never bound {}", env.addr);
    }

    pub fn connect_ws(&self) -> TcpStream {
        ws_handshake_with(&self.addr, "")
    }

    pub fn connect_ws_query(&self, query: &str) -> TcpStream {
        ws_handshake_with(&self.addr, query)
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = self.gateway.kill();
        let _ = self.gateway.wait();
    }
}

pub fn ws_handshake_with(addr: &str, query: &str) -> TcpStream {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let request = format!(
        "GET /ws?token={TOKEN}{query} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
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
    assert!(
        String::from_utf8_lossy(&buffer).starts_with("HTTP/1.1 101"),
        "unexpected handshake: {}",
        String::from_utf8_lossy(&buffer)
    );
    stream
}

pub fn send_text(stream: &mut TcpStream, text: &str) {
    let payload = text.as_bytes();
    let mut frame = vec![0x81];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&[0, 0, 0, 0]);
    frame.extend_from_slice(payload);
    stream.write_all(&frame).expect("send frame");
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

pub fn read_text(stream: &mut TcpStream) -> String {
    let (opcode, payload) = read_frame(stream);
    assert_eq!(opcode, 1, "expected a text frame, got opcode {opcode}");
    String::from_utf8(payload).expect("utf8 text frame")
}
