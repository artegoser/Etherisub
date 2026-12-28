pub mod agents;
mod bridge;
pub mod edit;
pub mod media;

use std::io::{self, Write};

use anyhow::Result;
use serde_json::{Value, json};

pub use bridge::{Access, Request};

pub enum Reply {
    Text(Value),
    Media(media::Source, String, Value),
}

impl Reply {
    fn content(self) -> Result<Value> {
        match self {
            Self::Text(value) => Ok(json!({"content":[{"type":"text","text":value.to_string()}]})),
            Self::Media(source, name, args) => source.read(&name, args),
        }
    }
}

fn tools() -> Vec<Value> {
    let mut list = vec![
        json!({
            "name":"project", "description":"Inspect the active Etherisub project. Times are seconds.",
            "inputSchema":{"type":"object","properties":{"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}},"additionalProperties":false}
        }),
        edit::tool(),
    ];
    list.extend(media::tools());
    list
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn response(request: Value) -> Option<Value> {
    let id = &request["id"];
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0" || method.is_none() {
        return Some(error(id, -32600, "Invalid request"));
    }
    request.get("id")?;
    let params = &request["params"];
    let result = match method? {
        "initialize" => {
            let version = match params["protocolVersion"].as_str() {
                Some(v @ ("2025-11-25" | "2025-06-18" | "2025-03-26")) => v,
                _ => "2025-11-25",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},
                "serverInfo":{"name":"etherisub","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(error(id, -32602, "Missing tool name"));
            };
            if !tools().iter().any(|tool| tool["name"] == name) {
                return Some(error(id, -32602, "Unknown tool"));
            }
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return Some(error(id, -32602, "Expected an arguments object"));
            }
            bridge::call(name, args).unwrap_or_else(|e| failure(format!("{e:#}")))
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn failure(message: String) -> Value {
    json!({"isError":true,"content":[{"type":"text","text":message}]})
}

pub fn serve() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(line) = bridge::line(&mut input, 1024 * 1024)? {
        let reply = match serde_json::from_slice(&line) {
            Ok(request) => response(request),
            Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)?;
            writeln!(output)?;
            output.flush()?;
        }
    }
    Ok(())
}
