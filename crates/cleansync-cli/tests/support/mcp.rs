use std::{
    io::{self, BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

// Keep stdin open until each response arrives, so buffering until EOF fails this test.
pub fn mcp_session(command: &mut Command, requests: &[(&str, Value)]) -> io::Result<Vec<Value>> {
    let mut child = command
        .args(["mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let response = || -> io::Result<Value> {
        let line = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(io::Error::other)??;
        Ok(serde_json::from_str(&line)?)
    };
    let exchange = (|| -> io::Result<_> {
        writeln!(
            input,
            "{}",
            json!({
                "jsonrpc":"2.0", "id":1, "method":"initialize",
                "params":{"protocolVersion":"2025-11-25","capabilities":{},
                          "clientInfo":{"name":"startup-test","version":"1"}}
            })
        )?;
        let init = response()?;
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )?;
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":2,"method":"ping"}))?;
        let ping = response()?;
        let mut replies = Vec::new();
        let mut after_cancel = false;
        for (index, (method, params)) in requests.iter().enumerate() {
            let id = index + 3;
            let (method, cancel) = match *method {
                "cancel_call" => ("tools/call", true),
                name => (name, false),
            };
            let call_id = if cancel { id + 1000 } else { id };
            let call = json!({"jsonrpc":"2.0", "id":call_id, "method":method, "params":params});
            if cancel {
                let notification = json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                    "params":{"requestId":call_id,"reason":"test cancellation"}});
                // rmcp drops responses for cancelled requests. A fresh ping
                // must be the next message and must bypass the running worker.
                let ping = json!({"jsonrpc":"2.0","id":id,"method":"ping"});
                input.write_all(format!("{call}\n{notification}\n{ping}\n").as_bytes())?;
            } else {
                writeln!(input, "{call}")?;
            }
            let mut reply = response()?;
            // A cancelled inspection keeps its slot until its worker stops.
            // Until then the server asks the client to retry.
            while after_cancel && reply["result"]["structuredContent"]["code"] == "conflict" {
                thread::sleep(Duration::from_millis(10));
                writeln!(input, "{call}")?;
                reply = response()?;
            }
            after_cancel = cancel;
            replies.push(reply);
        }
        Ok((init, ping, replies))
    })();
    drop(input);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            panic!("MCP process failed to exit on EOF");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output()?;
    reader.join().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let (init, ping, replies) = exchange?;
    assert_eq!(init["id"], 1);
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["serverInfo"]["name"], "cleansync");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(init["result"]["capabilities"], json!({"tools":{}}));
    assert_eq!(ping, json!({"jsonrpc":"2.0","id":2,"result":{}}));
    for (index, reply) in replies.iter().enumerate() {
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], index + 3);
    }
    assert!(receive.try_recv().is_err(), "unexpected MCP stdout");
    Ok(replies)
}
