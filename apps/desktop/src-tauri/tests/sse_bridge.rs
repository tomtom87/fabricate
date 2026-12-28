//! Acceptance for the sse-desktop-bridge (GH-141): the desktop shell
//! reads the remote's live SSE stream in Rust and forwards it to the
//! webview. The reader is a plain function over a connected TcpStream,
//! so this test drives it end to end against a loopback TcpListener
//! standing in for the remote — no running Tauri app, no timers.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;

use serde_json::{json, Value};

/// The sorted key names of an object payload.
fn keys(payload: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = payload
        .as_object()
        .unwrap_or_else(|| panic!("the payload must be an object, got: {payload}"))
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn subscribe_streams_sse_frames_end_to_end() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let authority = listener.local_addr().expect("the listener address");

    let subscription = json!({ "remote": "staging", "project": "alpha" });
    let frame_one = "id: 1\nevent: ticket.opened\ndata: {\"project\":\"alpha\",\"kind\":\"ticket.opened\",\"ticket\":\"GH-1\",\"ts_ms\":1700000000000,\"summary\":\"opened\"}\n\n";
    let frame_two = "id: 2\nevent: gate.resolved\ndata: {\"project\":\"alpha\",\"kind\":\"gate.resolved\",\"ticket\":\"GH-1\",\"ts_ms\":1700000001000,\"summary\":\"resolved\"}\n\n";

    let (tx, rx) = mpsc::channel::<(String, Value)>();

    // The loopback remote: check the request, answer the 200 head,
    // send the first frame as one chunk and the second split across
    // two chunks, then close the connection.
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept the reader");
        // Harness watchdog: the reader sends its request right after
        // connecting, so a request that never finishes is a hang.
        sock.set_read_timeout(Some(std::time::Duration::new(10, 0)))
            .expect("arm the request watchdog");

        let mut request: Vec<u8> = Vec::new();
        let mut buf = [0u8; 512];
        while request.windows(4).all(|w| w != b"\r\n\r\n") {
            match sock.read(&mut buf) {
                Ok(0) => {
                    return Err(
                        "the reader closed the connection before sending the request".to_owned(),
                    )
                }
                Ok(n) => request.extend_from_slice(&buf[..n]),
                Err(e) => return Err(format!("reading the request failed: {e}")),
            }
        }
        let head_end = request
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("the blank line the read loop stopped on");
        let head =
            String::from_utf8(request[..head_end + 4].to_vec()).expect("an ascii request head");
        let lines: Vec<&str> = head.lines().collect();
        let host_line = format!("Host: {authority}");
        let want: [&str; 4] = [
            "GET /api/v1/events/stream?project=alpha HTTP/1.1",
            &host_line,
            "Authorization: Bearer tok-1",
            "Last-Event-ID: 7",
        ];
        if lines.first().copied() != Some(want[0]) {
            return Err(format!(
                "the request line must open the request; got:\n{head}"
            ));
        }
        let missing: Vec<&str> = want
            .iter()
            .copied()
            .filter(|line| !lines.contains(line))
            .collect();
        if !missing.is_empty() {
            return Err(format!("the request is missing {missing:?}; got:\n{head}"));
        }

        sock.write_all(
            b"HTTP/1.1 200 OK\r\n\
             Content-Type: text/event-stream\r\n\
             Cache-Control: no-cache\r\n\
             Transfer-Encoding: chunked\r\n\
             \r\n",
        )
        .expect("write the 200 head");

        // The first frame as a single chunk.
        let one = frame_one.as_bytes();
        sock.write_all(format!("{:x}\r\n", one.len()).as_bytes())
            .expect("chunk one size");
        sock.write_all(one).expect("chunk one body");
        sock.write_all(b"\r\n").expect("chunk one end");

        // The second frame split across two chunks.
        let two = frame_two.as_bytes();
        let cut = two.len() / 2;
        sock.write_all(format!("{:x}\r\n", cut).as_bytes())
            .expect("chunk two size");
        sock.write_all(&two[..cut]).expect("chunk two body");
        sock.write_all(b"\r\n").expect("chunk two end");
        let rest = two.len() - cut;
        sock.write_all(format!("{:x}\r\n", rest).as_bytes())
            .expect("chunk three size");
        sock.write_all(&two[cut..]).expect("chunk three body");
        sock.write_all(b"\r\n").expect("chunk three end");

        // The terminating chunk, then the connection closes.
        sock.write_all(b"0\r\n\r\n").expect("the terminating chunk");
        Ok(())
    });

    // The reader: connect, send the stream request, and run the bridge
    // reader with a channel-based emit callback.
    let client_subscription = subscription.clone();
    let client = thread::spawn(move || {
        let mut sock = TcpStream::connect(authority).expect("connect to the loopback remote");
        let request = fabricate_desktop::stream_request(
            &authority.to_string(),
            "",
            "alpha",
            Some("Bearer tok-1"),
            Some("7"),
        );
        sock.write_all(request.as_bytes())
            .expect("send the stream request");
        let emit = |name: &str, payload: Value| {
            tx.send((name.to_owned(), payload))
                .expect("the test is still draining the events")
        };
        fabricate_desktop::read_sse_stream(&mut sock, &client_subscription, &emit);
    });

    client.join().expect("the reader thread panicked");
    let server_result = server.join().expect("the server thread panicked");

    let mut events: Vec<(String, Value)> = Vec::new();
    for event in rx {
        events.push(event);
    }

    server_result.expect("the loopback remote saw the expected request");

    assert_eq!(
        events.len(),
        4,
        "connected, one frame per SSE frame, then closed; got: {events:?}"
    );

    let (connected_name, connected) = &events[0];
    assert_eq!(connected_name, "fabricate://sse-connected");
    assert_eq!(keys(connected), vec!["subscription"]);
    assert_eq!(
        connected["subscription"].clone(),
        subscription,
        "the connected payload carries the exact subscription object"
    );

    let (first_name, first) = &events[1];
    assert_eq!(first_name, "fabricate://sse-frame");
    assert_eq!(keys(first), vec!["frame", "subscription"]);
    assert_eq!(first["subscription"].clone(), subscription);
    assert_eq!(
        first["frame"].as_str(),
        Some(frame_one),
        "the first frame is the raw text, trailing blank line included"
    );

    let (second_name, second) = &events[2];
    assert_eq!(second_name, "fabricate://sse-frame");
    assert_eq!(keys(second), vec!["frame", "subscription"]);
    assert_eq!(second["subscription"].clone(), subscription);
    assert_eq!(
        second["frame"].as_str(),
        Some(frame_two),
        "the second frame is reassembled from two chunks"
    );

    let (closed_name, closed) = &events[3];
    assert_eq!(closed_name, "fabricate://sse-closed");
    assert_eq!(keys(closed), vec!["error", "subscription"]);
    assert_eq!(closed["subscription"].clone(), subscription);
    assert!(
        closed["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "the closed payload names why the stream ended: {closed:?}"
    );
}
