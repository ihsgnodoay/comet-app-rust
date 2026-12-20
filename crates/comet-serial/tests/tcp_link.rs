use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use comet_serial::{TcpConfig, TcpEvent, TcpHost, TcpRole};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_note(host: &TcpHost, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        while let Some(event) = host.try_event() {
            if let TcpEvent::Note(note) = event {
                if note.contains(needle) {
                    return;
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("没有等到 {needle}");
}

fn wait_data(host: &TcpHost, needle: &[u8]) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got = Vec::new();
    while Instant::now() < deadline {
        while let Some(event) = host.try_event() {
            if let TcpEvent::Data(chunk) = event {
                got.extend(chunk);
                if got.windows(needle.len()).any(|window| window == needle) {
                    return got;
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("没有收到 {needle:?}，实际 {got:?}");
}

#[test]
fn tcp_client_and_server_exchange_bytes() {
    let port = free_port();
    let server = TcpHost::start(TcpConfig {
        role: TcpRole::Server,
        host: "127.0.0.1".into(),
        port,
    })
    .unwrap();
    let client = TcpHost::start(TcpConfig {
        role: TcpRole::Client,
        host: "127.0.0.1".into(),
        port,
    })
    .unwrap();
    wait_note(&server, "客户端已连接");

    client.write(b"ping").unwrap();
    wait_data(&server, b"ping");
    server.write(b"pong").unwrap();
    wait_data(&client, b"pong");
}

#[test]
fn tcp_server_accepts_a_plain_client() {
    let port = free_port();
    let server = TcpHost::start(TcpConfig {
        role: TcpRole::Server,
        host: "127.0.0.1".into(),
        port,
    })
    .unwrap();
    let mut peer = TcpStream::connect(("127.0.0.1", port)).unwrap();
    peer.write_all(b"hello").unwrap();
    wait_data(&server, b"hello");
    server.write(b"world").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut buf = [0u8; 16];
    let count = peer.read(&mut buf).unwrap();
    assert_eq!(&buf[..count], b"world");
}
