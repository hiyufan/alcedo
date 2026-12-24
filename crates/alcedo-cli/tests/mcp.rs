//! 起真的 `alcedo mcp` 进程，按客户端的方式收发。全部离线：用的是不发请求就能出结果的输入。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_alcedo"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("不是协议消息 {line:?}: {e}"))
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.send(
            &json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}).to_string(),
        );
        let reply = self.receive();
        assert_eq!(reply["id"], 7);
        reply
    }

    fn call(&mut self, name: &str, arguments: &Value) -> Value {
        self.request("tools/call", &json!({"name": name, "arguments": arguments}))["result"].take()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn meta(version: &str) -> Value {
    json!({"_meta": {
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientCapabilities": {},
    }})
}

#[test]
fn legacy_handshake() {
    let mut mcp = Mcp::start();
    let init = mcp.request("initialize", &json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    // 通知不回复：下一条收到的必须是 ping 的结果
    mcp.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(mcp.request("ping", &json!({}))["result"], json!({}));

    let list = mcp.request("tools/list", &json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 3);
    assert!(list["result"].get("resultType").is_none());

    let init = mcp.request("initialize", &json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
}

#[test]
fn stateless_protocol() {
    let mut mcp = Mcp::start();
    let found = mcp.request("server/discover", &meta("2026-07-28"));
    assert_eq!(found["result"]["supportedVersions"], json!(["2026-07-28"]));
    let list = mcp.request("tools/list", &meta("2026-07-28"));
    assert_eq!(list["result"]["resultType"], "complete");
    assert!(list["result"]["ttlMs"].is_u64());

    let old = mcp.request("tools/list", &meta("1900-01-01"));
    assert_eq!(old["error"]["code"], -32022);
    assert_eq!(old["error"]["data"]["requested"], "1900-01-01");
    let missing = mcp.request(
        "tools/list",
        &json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(missing["error"]["code"], -32602);
}

#[test]
fn malformed_input_does_not_kill_the_server() {
    let mut mcp = Mcp::start();
    mcp.send("{oops");
    assert_eq!(mcp.receive()["error"]["code"], -32700);
    mcp.send("[]");
    mcp.send(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#);
    assert_eq!(mcp.receive()["error"]["code"], -32600);
    assert_eq!(mcp.request("nope", &json!({}))["error"]["code"], -32601);
}

#[test]
fn tool_errors_are_results_the_model_can_read() {
    let mut mcp = Mcp::start();
    let failed = mcp.call("parse_share_link", &json!({"share_text": "没有链接"}));
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["structuredContent"]["reason"], "unsupported");
    assert_eq!(failed["structuredContent"]["retryable"], false);

    let failed = mcp.call("parse_share_link", &json!({"url": "https://example.com"}));
    assert_eq!(failed["structuredContent"]["reason"], "invalid_arguments");
    let failed = mcp.call(
        "download_media",
        &json!({"share_text": "https://example.com", "dir": "../out"}),
    );
    assert_eq!(failed["structuredContent"]["reason"], "invalid_arguments");

    let all = mcp.call("list_platforms", &json!({}));
    assert_eq!(all["isError"], false);
    let unknown = mcp.request("tools/call", &json!({"name": "rm"}));
    assert_eq!(unknown["error"]["code"], -32602);
}

#[test]
fn exits_when_stdin_closes() {
    let mut mcp = Mcp::start();
    mcp.request("ping", &json!({}));
    mcp.stdin = None;
    assert!(mcp.child.wait().unwrap().success());
}
