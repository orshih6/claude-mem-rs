//! The MCP server: newline-delimited JSON-RPC 2.0 on stdin and stdout, as
//! the MCP stdio transport defines it. A small hand-written loop instead of
//! an SDK: the server only needs `initialize`, `ping`, `tools/list` and
//! `tools/call`, and this keeps the binary small and synchronous.
//!
//! Started by Claude Code as `cmr mcp` in the project's directory. It reads
//! the database directly (no worker needed), and `save_memory` writes to it.

pub mod tools;

use std::io::{BufRead, Write};

use serde_json::{json, Value};

pub use tools::{call_tool, definitions, ToolContext, ToolResult};

/// Protocol versions this server speaks. A client asking for another one
/// gets the newest here, as the specification says.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Memory from past Claude Code sessions in this project. \
Search in three steps: search(query) for an index with IDs, timeline(anchor=ID) for context, \
then get_observations(ids=[...]) for only the records you need.";

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Handles one JSON-RPC message. Returns the response, or `None` for a
/// notification.
pub fn handle(ctx: &ToolContext, msg: &Value) -> Option<Value> {
    let Some(obj) = msg.as_object() else {
        return Some(error(Value::Null, -32600, "Invalid Request"));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response from the client (we send no requests) is ignored.
        return id
            .filter(|_| !obj.contains_key("result") && !obj.contains_key("error"))
            .map(|id| error(id, -32600, "Invalid Request"));
    };
    let Some(id) = id else {
        // Notifications (notifications/initialized, cancelled, ...).
        return None;
    };
    let params = obj.get("params").cloned().unwrap_or(json!({}));
    Some(match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .copied()
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "cmr", "version": cmr_core::VERSION},
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({"tools": definitions()})),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, -32602, "tools/call needs a tool name"));
            };
            if !definitions().iter().any(|d| d["name"] == name) {
                return Some(error(id, -32602, &format!("Unknown tool: {name}")));
            }
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            result(id, call_tool(ctx, name, &args).to_mcp())
        }
        "resources/list" => result(id, json!({"resources": []})),
        "prompts/list" => result(id, json!({"prompts": []})),
        _ => error(id, -32601, &format!("Method not found: {method}")),
    })
}

/// Serves until the input ends. One JSON value per line; a line that is not
/// JSON gets a parse error. A batch (array) gets an array of responses.
pub fn serve(
    ctx: &ToolContext,
    input: impl BufRead,
    mut output: impl Write,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Err(_) => Some(error(Value::Null, -32700, "Parse error")),
            Ok(Value::Array(batch)) => {
                let out: Vec<Value> = batch.iter().filter_map(|m| handle(ctx, m)).collect();
                (!out.is_empty()).then_some(Value::Array(out))
            }
            Ok(msg) => handle(ctx, &msg),
        };
        if let Some(r) = response {
            writeln!(output, "{r}")?;
            output.flush()?;
        }
    }
    Ok(())
}
