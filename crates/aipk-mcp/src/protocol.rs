//! MCP over stdio, dual-era (E3-01).
//!
//! Spec checked 2026-12-10 against <https://modelcontextprotocol.io/specification/2026-07-28>
//! (basic, basic/versioning, server/discover):
//!
//! - **Modern** (`2026-07-28`): stateless; every request carries
//!   `_meta["io.modelcontextprotocol/protocolVersion"]` and `.../clientCapabilities`; results carry
//!   `resultType: "complete"`; `server/discover` is mandatory; an unknown version gets
//!   `-32022 UnsupportedProtocolVersion` with `data: {supported, requested}`.
//! - **Legacy** (`2025-11-25` and earlier): an `initialize` handshake selects the version for the
//!   rest of the stdio process; requests have no `_meta` version.
//!
//! Most harnesses in the field speak legacy, so both are served. stdio framing: one JSON-RPC
//! message per line on stdout, nothing else on stdout; logs go to stderr only.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

pub const MODERN_VERSIONS: &[&str] = &["2026-07-28"];
pub const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const UNSUPPORTED_VERSION: i64 = -32022;

/// Methods whose results are a `CacheableResult` in MCP 2026-07-28: `ttlMs` and `cacheScope` are
/// required there, and strict clients (Codex 0.179) drop the connection without them.
const CACHEABLE: &[&str] = &[
    "server/discover",
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
    "resources/read",
];
/// The package is read once at start, so answers do not change while the process lives.
const CACHE_TTL_MS: u64 = 300_000;

/// A JSON-RPC error.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }
    /// JSON-RPC internal error (-32603).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(-32603, message)
    }
}

pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: String,
    pub input_schema: Value,
}

/// Result of a tool call: structured data plus whether it is a tool-level error.
pub struct ToolOutput {
    pub data: Value,
    pub is_error: bool,
}

pub struct PromptDef {
    pub name: String,
    pub title: String,
    pub description: String,
}

pub struct ResourceDef {
    pub uri: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub mime_type: &'static str,
}

/// What a server offers. Implemented by the twin server.
pub trait Handler {
    fn name(&self) -> String;
    fn version(&self) -> String;
    fn instructions(&self) -> String;
    fn tools(&self) -> Vec<ToolDef>;
    fn call_tool(&self, name: &str, args: &Value) -> Result<ToolOutput, RpcError>;
    fn prompts(&self) -> Vec<PromptDef>;
    /// Returns (description, text of a single user message).
    fn get_prompt(&self, name: &str, args: &Value) -> Result<(String, String), RpcError>;
    fn resources(&self) -> Vec<ResourceDef>;
    fn read_resource(&self, uri: &str) -> Result<(String, &'static str), RpcError>;
}

/// Protocol state for one stdio process.
pub struct Server<H: Handler> {
    pub handler: H,
    /// Version chosen by a legacy `initialize`, if any.
    legacy: Option<String>,
}

impl<H: Handler> Server<H> {
    pub fn new(handler: H) -> Self {
        Self {
            handler,
            legacy: None,
        }
    }

    fn server_info(&self) -> Value {
        json!({ "name": self.handler.name(), "version": self.handler.version() })
    }

    fn capabilities() -> Value {
        json!({ "tools": {}, "prompts": {}, "resources": {} })
    }

    /// Handles one incoming line; returns the line to write back, if any.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_response(
                    Value::Null,
                    RpcError::new(PARSE_ERROR, format!("parse error: {e}")),
                ))
            }
        };
        if msg.is_array() {
            return Some(error_response(
                Value::Null,
                RpcError::new(INVALID_REQUEST, "batches are not supported"),
            ));
        }
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            // a response to something we never sent, or garbage
            return id
                .map(|id| error_response(id, RpcError::new(INVALID_REQUEST, "missing method")));
        };
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let Some(id) = id else {
            return None; // notifications (notifications/initialized, cancelled, ...) need no reply
        };
        if id.is_null() {
            return Some(error_response(
                Value::Null,
                RpcError::new(INVALID_REQUEST, "id must not be null"),
            ));
        }
        let response = match self.dispatch(method, &params) {
            Ok((mut result, modern)) => {
                if modern {
                    if let Some(obj) = result.as_object_mut() {
                        obj.insert("resultType".into(), json!("complete"));
                        if CACHEABLE.contains(&method) {
                            obj.insert("ttlMs".into(), json!(CACHE_TTL_MS));
                            obj.insert("cacheScope".into(), json!("private"));
                        }
                        obj.entry("_meta")
                            .or_insert(json!({}))
                            .as_object_mut()
                            .map(|m| m.insert(META_SERVER.into(), self.server_info()));
                    }
                }
                json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            Err(e) => return Some(error_response(id, e)),
        };
        Some(response.to_string())
    }

    /// Returns (result, served as modern).
    fn dispatch(&mut self, method: &str, params: &Value) -> Result<(Value, bool), RpcError> {
        if method == "initialize" {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if LEGACY_VERSIONS.contains(&requested) {
                requested
            } else {
                LEGACY_VERSIONS[0]
            };
            self.legacy = Some(version.to_string());
            eprintln!("aipk mcp: legacy client, protocol {version} (requested {requested:?})");
            return Ok((
                json!({
                    "protocolVersion": version,
                    "capabilities": Self::capabilities(),
                    "serverInfo": self.server_info(),
                    "instructions": self.handler.instructions(),
                }),
                false,
            ));
        }
        let meta_version = params
            .get("_meta")
            .and_then(|m| m.get(META_VERSION))
            .and_then(Value::as_str);
        let modern = match meta_version {
            Some(v) if MODERN_VERSIONS.contains(&v) => {
                if params["_meta"].get(META_CAPS).is_none() {
                    return Err(RpcError::invalid_params(format!("_meta is missing {META_CAPS}")));
                }
                true
            }
            Some(v) if self.legacy.is_some() && LEGACY_VERSIONS.contains(&v) => false,
            Some(v) => {
                let mut supported: Vec<&str> = MODERN_VERSIONS.to_vec();
                supported.extend_from_slice(LEGACY_VERSIONS);
                return Err(RpcError {
                    code: UNSUPPORTED_VERSION,
                    message: "Unsupported protocol version".into(),
                    data: Some(json!({ "supported": supported, "requested": v })),
                });
            }
            None if self.legacy.is_some() => false,
            None if method == "ping" => false,
            None => {
                return Err(RpcError::invalid_params(format!(
                    "no protocol version: send `initialize` (MCP {}) or put {META_VERSION} in _meta (MCP {})",
                    LEGACY_VERSIONS[0], MODERN_VERSIONS[0]
                )))
            }
        };
        let result = match method {
            "server/discover" => {
                let mut supported: Vec<&str> = MODERN_VERSIONS.to_vec();
                supported.extend_from_slice(LEGACY_VERSIONS);
                json!({
                    "supportedVersions": supported,
                    "capabilities": Self::capabilities(),
                    "instructions": self.handler.instructions(),
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({
                "tools": self.handler.tools().into_iter().map(|t| json!({
                    "name": t.name, "title": t.title, "description": t.description, "inputSchema": t.input_schema,
                    "annotations": { "readOnlyHint": true, "openWorldHint": false },
                })).collect::<Vec<_>>()
            }),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing tool name"))?;
                if !self.handler.tools().iter().any(|t| t.name == name) {
                    return Err(RpcError::invalid_params(format!("unknown tool `{name}`")));
                }
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let out = self.handler.call_tool(name, &args)?;
                json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&out.data).unwrap_or_default() }],
                    "structuredContent": out.data,
                    "isError": out.is_error,
                })
            }
            "prompts/list" => json!({
                "prompts": self.handler.prompts().into_iter().map(|p| json!({
                    "name": p.name, "title": p.title, "description": p.description,
                    "arguments": [{ "name": "question", "description": "Optional question to start with", "required": false }],
                })).collect::<Vec<_>>()
            }),
            "prompts/get" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing prompt name"))?;
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let (description, text) = self.handler.get_prompt(name, &args)?;
                json!({ "description": description, "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] })
            }
            "resources/list" => json!({
                "resources": self.handler.resources().into_iter().map(|r| json!({
                    "uri": r.uri, "name": r.name, "title": r.title, "description": r.description, "mimeType": r.mime_type,
                })).collect::<Vec<_>>()
            }),
            "resources/read" => {
                let uri = params
                    .get("uri")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid_params("missing uri"))?;
                let (text, mime) = self.handler.read_resource(uri)?;
                json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] })
            }
            "resources/templates/list" => json!({ "resourceTemplates": [] }),
            other => {
                return Err(RpcError::new(
                    METHOD_NOT_FOUND,
                    format!("method not found: {other}"),
                ))
            }
        };
        Ok((result, modern))
    }

    /// Serves until stdin closes.
    pub fn serve_stdio(&mut self) -> std::io::Result<()> {
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout().lock();
        for line in stdin.lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line(&line) {
                stdout.write_all(reply.as_bytes())?;
                stdout.write_all(b"\n")?;
                stdout.flush()?;
            }
        }
        Ok(())
    }
}

fn error_response(id: Value, e: RpcError) -> String {
    let mut err = json!({ "code": e.code, "message": e.message });
    if let Some(d) = e.data {
        err["data"] = d;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": err }).to_string()
}
