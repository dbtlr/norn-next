//! What the shared reply helper makes of an answer that ends early: a body cut
//! short fails where it is read, and says how the read ended.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::JoinHandle;
use std::time::Duration;

use super::support::{Reply, bind_unissued, exchange_within};

const SHORT: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc";

/// A peer on a port of its own that reads one request's head and then does
/// `answer` on its connection.
fn peer(answer: impl FnOnce(TcpStream) + Send + 'static) -> (u16, JoinHandle<()>) {
    let listener = bind_unissued();
    let port = listener.local_addr().unwrap().port();
    let peer = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut head, mut byte) = (Vec::new(), [0_u8]);
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        answer(stream);
    });
    (port, peer)
}

fn ask(port: u16, body: &[u8], within: Duration) -> Reply {
    exchange_within(port, "POST", "/", None, body, within)
}

#[test]
#[should_panic(
    expected = "3 of the 10 body bytes of a 200 reply arrived: the read timed out after 2s"
)]
fn a_body_that_stalls_fails_with_what_arrived_and_the_timeout() {
    // Held until the case ends, so the peer never closes the connection.
    let (held, holding) = std::sync::mpsc::channel::<()>();
    let (port, _peer) = peer(move |mut stream| {
        stream.write_all(SHORT).unwrap();
        let _ = holding.recv();
    });
    // Long enough for a slow machine to run the peer before the limit passes.
    ask(port, b"", Duration::from_secs(2));
    drop(held);
}

#[test]
#[should_panic(
    expected = "3 of the 10 body bytes of a 200 reply arrived: the peer closed the connection"
)]
fn a_body_the_peer_cuts_short_fails_with_what_arrived_and_the_close() {
    let (port, _peer) = peer(|mut stream| stream.write_all(SHORT).unwrap());
    ask(port, b"", Duration::from_secs(10));
}

/// A connection closed with the request's body unread is reset. The reply
/// arrived whole before that, so it is the answer.
#[test]
fn a_whole_reply_before_a_reset_is_returned() {
    let (port, peer) = peer(|mut stream| {
        // The body is in the peer's buffer, and stays there.
        assert_eq!(stream.peek(&mut [0]).unwrap(), 1);
        stream
            .write_all(b"HTTP/1.1 413 Too Large\r\nContent-Length: 3\r\n\r\nabc")
            .unwrap();
    });
    let reply = ask(port, b"unread", Duration::from_secs(10));
    peer.join().unwrap();
    assert_eq!((reply.status, reply.body.as_slice()), (413, &b"abc"[..]));
}
