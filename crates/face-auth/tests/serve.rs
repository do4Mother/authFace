//! `--serve` refuses to start before it touches anything on the system.

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Output, Stdio};

fn serve(stdin: Stdio) -> Output {
    Command::new(env!("CARGO_BIN_EXE_face-auth"))
        .arg("--serve")
        .env_clear()
        .stdin(stdin)
        .output()
        .expect("run face-auth")
}

#[test]
fn needs_a_unix_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    for stdin in [Stdio::null(), Stdio::from(OwnedFd::from(tcp))] {
        let output = serve(stdin);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("Unix socket"), "{stderr}");
    }
}

#[test]
fn needs_root() {
    // SAFETY: takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return; // would start a real scan
    }
    let (server, mut client) = UnixStream::pair().unwrap();
    let output = serve(Stdio::from(OwnedFd::from(server)));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("root"), "{stderr}");

    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    assert!(answer.is_empty(), "{answer:?}");
}
