//! Hermetic lifecycle test: an ephemeral loopback port, no daemon, no state dir.

use kervan_web::{server, shutdown};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn wait_until_ready(addr: SocketAddr) {
    for _ in 0..100 {
        if TcpStream::connect(addr).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("server never bound {addr}");
}

async fn get(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn binds_serves_and_drains_on_signal() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (guard, sender) = shutdown::channel();
    let task = tokio::spawn(server::serve(listener, guard));

    wait_until_ready(addr).await;
    let response = get(addr, "/healthz").await;
    assert!(response.starts_with("HTTP/1.1 200 OK"));
    assert!(response.ends_with("ok\n"));

    sender.fire("SIGTERM");
    let drained = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("graceful drain timed out")
        .unwrap();
    assert!(!drained.unwrap());
    assert!(TcpStream::connect(addr).await.is_err());
}
