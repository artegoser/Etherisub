use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn stdio_discovery_works_without_an_open_editor() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_etherisub"))
        .arg("mcp")
        .env("HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in [
        json!({"id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"method":"notifications/initialized"}),
        json!({"id":2,"method":"tools/list"}),
        json!({"id":"read","method":"tools/call","params":{"name":"project"}}),
        json!({"id":4,"method":"tools/call","params":{"name":"unknown"}}),
        json!({"id":5,"method":"ping"}),
    ] {
        let mut request = request;
        request["jsonrpc"] = json!("2.0");
        writeln!(input, "{request}").unwrap();
    }
    writeln!(input, "bad json").unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "project");
    assert_eq!(replies[2]["id"], "read");
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[4]["result"], json!({}));
    assert_eq!(replies[5]["error"]["code"], -32700);
}
