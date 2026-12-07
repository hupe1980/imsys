//! A desk's read operations as MCP tools, generated from its OpenAPI document.
//!
//! Each operation that declares `x-mcp {tool, level: read}` becomes one tool,
//! with its parameters as the input schema and its `200` body as the output
//! schema. A call is answered by sending the operation's `GET` through the
//! desk's own API router with the caller's `Authorization` and `Cookie`, so a
//! tool and its REST twin cannot answer differently and every call passes the
//! caller's grant. A declaration on anything but a routed `GET`, or at another
//! level, is refused at start: on a GWA desk, anything that wakes a gateway in
//! someone's home stays with people, and no model runs in the BSI scope.
//!
//! The service is stateless Streamable HTTP answering in JSON, for the stack's
//! two MCP revisions ([`REVISIONS`]).
//!
//! ```
//! use axum::{Json, Router, routing::get};
//! use gwa_service::mcp::{Server, Tools};
//! use serde_json::json;
//!
//! let openapi = json!({
//!     "paths": {"/gateways": {"get": {
//!         "summary": "List gateways",
//!         "x-mcp": {"tool": "list_gateways", "level": "read"},
//!         "responses": {"200": {"content": {"application/json": {"schema":
//!             {"$ref": "#/components/schemas/Page"}}}}}}}},
//!     "components": {"schemas": {"Page": {"type": "object"}}}
//! });
//! let tools = Tools::from_openapi(&openapi, "/v1")?;
//! assert_eq!(tools.names().collect::<Vec<_>>(), ["list_gateways"]);
//! let api = Router::new().route("/v1/gateways", get(|| async { Json(json!({})) }));
//! let server = Server::new(tools, api).named("my-gwa", "0.1.0", "A GWA desk's gateways.");
//! let mcp: Router = server.router(None);
//! # Ok::<(), gwa_service::mcp::Error>(())
//! ```
use axum::http::{HeaderMap, Request, header, request::Parts};
use axum::{Router, body::Body, http::StatusCode};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        InitializeResult, ListToolsResult, MetaObject, PaginatedRequestParams, ProtocolVersion,
        ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use serde_json::{Map, Value, json};
use std::{borrow::Cow, sync::Arc};
use tower::ServiceExt;

/// Errors carry no request content.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

/// The MCP revisions a desk speaks, newest first: the stack's pair.
pub const REVISIONS: &[ProtocolVersion] =
    &[ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25];
/// JSON-RPC bodies are small; a larger one is refused before it is parsed.
const BODY_LIMIT: usize = 16 * 1024;
/// A tool answer the REST route would page; larger bodies are refused.
const ANSWER_LIMIT: usize = 4 << 20;

/// One tool: an OpenAPI `GET` the desk serves.
#[derive(Clone, Debug)]
struct Operation {
    tool: Tool,
    /// The route template in the API router, such as `/v1/orders/{id}`.
    path: String,
    path_parameters: Vec<String>,
    query_parameters: Vec<String>,
}

/// The tools an OpenAPI document declares, sorted by name.
#[derive(Clone, Debug)]
pub struct Tools(Vec<Operation>);

impl Tools {
    /// Collect every `x-mcp` operation. `prefix` is where the router mounts the
    /// document's paths, such as `/v1`.
    pub fn from_openapi(openapi: &Value, prefix: &str) -> Result<Self> {
        operations(openapi, prefix).map(Self)
    }

    /// The tool names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|o| o.tool.name.as_ref())
    }

    /// The MCP tool definitions, as `tools/list` returns them.
    pub fn definitions(&self) -> impl Iterator<Item = &Tool> {
        self.0.iter().map(|o| &o.tool)
    }

    /// Refuse a tool whose route `api` does not serve for `GET`. An anonymous
    /// probe is answered `401` by a routed path before any work, and `404` or
    /// `405` by one the router does not serve.
    pub async fn verify(&self, api: &Router) -> Result<()> {
        verify(api, &self.0).await
    }
}

/// Rewrite `#/components/schemas/X` to `#/$defs/X`, so an output schema is a
/// self-contained JSON Schema.
fn rehome(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(target)) = map.get_mut("$ref")
                && let Some(name) = target.strip_prefix("#/components/schemas/")
            {
                *target = format!("#/$defs/{name}");
            }
            map.values_mut().for_each(rehome);
        }
        Value::Array(items) => items.iter_mut().for_each(rehome),
        _ => {}
    }
}

fn object(value: Value) -> Arc<Map<String, Value>> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => unreachable!("schemas are built as objects"),
    }
}

/// The tools the OpenAPI document declares.
fn operations(openapi: &Value, prefix: &str) -> Result<Vec<Operation>> {
    let mut components = openapi["components"]["schemas"].clone();
    rehome(&mut components);
    let mut found = Vec::new();
    let paths = openapi["paths"]
        .as_object()
        .ok_or("the OpenAPI document has no paths")?;
    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        for (method, operation) in item {
            let Some(declared) = operation.get("x-mcp") else {
                continue;
            };
            let name = declared["tool"]
                .as_str()
                .ok_or_else(|| format!("x-mcp on {method} {path} names no tool"))?;
            if method != "get" || declared["level"] != "read" {
                return Err(format!(
                    "MCP tool {name} ({method} {path}) is not a read; a desk exposes reads only"
                )
                .into());
            }
            let mut properties = Map::new();
            let (mut path_parameters, mut query_parameters, mut required) =
                (Vec::new(), Vec::new(), Vec::new());
            for parameter in operation["parameters"].as_array().into_iter().flatten() {
                let pname = parameter["name"]
                    .as_str()
                    .ok_or_else(|| format!("{path}: a parameter has no name"))?
                    .to_owned();
                let mut schema = parameter["schema"].clone();
                if let Some(text) = parameter["description"].as_str() {
                    schema["description"] = json!(text);
                }
                properties.insert(pname.clone(), schema);
                match parameter["in"].as_str() {
                    Some("path") => {
                        required.push(pname.clone());
                        path_parameters.push(pname);
                    }
                    Some("query") => query_parameters.push(pname),
                    other => return Err(format!("{path}: parameter in {other:?}").into()),
                }
            }
            let input = json!({
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            });
            let reference = operation["responses"]["200"]["content"]["application/json"]["schema"]
                ["$ref"]
                .as_str()
                .and_then(|r| r.strip_prefix("#/components/schemas/"))
                .ok_or_else(|| format!("{name}: the 200 answer names no component schema"))?;
            let mut output = components[reference].clone();
            // MCP output schemas are objects; a composed answer (`allOf`) says so at its root.
            match output.get("type") {
                None => output["type"] = json!("object"),
                Some(kind) if kind == "object" => {}
                Some(_) => return Err(format!("{name}: the 200 answer is not an object").into()),
            }
            output["$defs"] = components.clone();
            let summary = operation["summary"].as_str().unwrap_or(name);
            let description = operation["description"].as_str().unwrap_or(summary);
            let mut meta = Map::new();
            meta.insert("x-mcp".into(), json!({"level": "read"}));
            let meta = MetaObject(meta);
            let tool = Tool::new_with_raw(
                name.to_owned(),
                Some(description.to_owned().into()),
                object(input),
            )
            .with_title(summary)
            .with_raw_output_schema(object(output))
            .with_annotations(
                ToolAnnotations::with_title(summary)
                    .read_only(true)
                    .destructive(false)
                    .idempotent(true)
                    .open_world(false),
            )
            .with_meta(meta);
            found.push(Operation {
                tool,
                path: format!("{prefix}{path}"),
                path_parameters,
                query_parameters,
            });
        }
    }
    found.sort_by(|a, b| a.tool.name.cmp(&b.tool.name));
    Ok(found)
}

/// Refuse to start when a tool's route is not served for `GET` (AUT-1). An
/// anonymous probe is answered `401` by a routed path before any database
/// work, and `404` or `405` by one the router does not serve.
async fn verify(api: &Router, operations: &[Operation]) -> Result<()> {
    for operation in operations {
        let mut path = operation.path.clone();
        for name in &operation.path_parameters {
            path = path.replace(&format!("{{{name}}}"), "1");
        }
        let request = Request::get(path).body(Body::empty())?;
        let status = api.clone().oneshot(request).await?.status();
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ) {
            return Err(format!(
                "MCP tool {} names {}, which the desk does not serve",
                operation.tool.name, operation.path
            )
            .into());
        }
    }
    Ok(())
}

/// The MCP server: the tools, answered through the desk's API router.
#[derive(Clone)]
pub struct Server {
    operations: Arc<Vec<Operation>>,
    api: Router,
    name: &'static str,
    version: &'static str,
    instructions: &'static str,
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

impl Server {
    /// Serve `tools` through `api`, the router that serves the OpenAPI paths.
    pub fn new(tools: Tools, api: Router) -> Self {
        Self {
            operations: Arc::new(tools.0),
            api,
            name: "gwa-desk",
            version: env!("CARGO_PKG_VERSION"),
            instructions: "",
        }
    }

    /// The name, version and instructions `initialize` reports. Tell an
    /// agent what the desk holds and that people make every change.
    pub fn named(
        mut self,
        name: &'static str,
        version: &'static str,
        instructions: &'static str,
    ) -> Self {
        self.name = name;
        self.version = version;
        self.instructions = instructions;
        self
    }

    /// The `/mcp` route: the stateless Streamable HTTP service, for `POST`
    /// only. `origin` is the desk's HTTPS origin behind its proxy, the one
    /// browser origin it accepts.
    pub fn router(self, origin: Option<&str>) -> Router {
        router(self, origin)
    }

    /// The REST request a call stands for, or the reason the arguments do not fit.
    fn request(
        operation: &Operation,
        arguments: &Map<String, Value>,
        credential: &HeaderMap,
    ) -> std::result::Result<Request<Body>, String> {
        if let Some(unknown) = arguments.keys().find(|k| {
            !operation.path_parameters.contains(k) && !operation.query_parameters.contains(k)
        }) {
            return Err(format!("Unknown argument `{unknown}`."));
        }
        let mut path = operation.path.clone();
        for name in &operation.path_parameters {
            let value = arguments
                .get(name)
                .and_then(scalar)
                .ok_or_else(|| format!("`{name}` is required."))?;
            let encoded =
                url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
            path = path.replace(&format!("{{{name}}}"), &encoded);
        }
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for name in &operation.query_parameters {
            if let Some(value) = arguments.get(name).filter(|v| !v.is_null()) {
                let text = scalar(value)
                    .ok_or_else(|| format!("`{name}` must be a string or a number."))?;
                query.append_pair(name, &text);
            }
        }
        let query = query.finish();
        let uri = if query.is_empty() {
            path
        } else {
            format!("{path}?{query}")
        };
        let mut request = Request::get(uri)
            .body(Body::empty())
            .map_err(|e| e.to_string())?;
        for name in [header::AUTHORIZATION, header::COOKIE] {
            for value in credential.get_all(&name) {
                request.headers_mut().append(name.clone(), value.clone());
            }
        }
        Ok(request)
    }

    async fn call(
        &self,
        name: &str,
        arguments: &Map<String, Value>,
        credential: &HeaderMap,
    ) -> std::result::Result<CallToolResult, ErrorData> {
        let Some(operation) = self.operations.iter().find(|o| o.tool.name == name) else {
            return Err(ErrorData::invalid_params(
                format!("No tool named `{name}`."),
                None,
            ));
        };
        let request = match Self::request(operation, arguments, credential) {
            Ok(request) => request,
            Err(reason) => return Ok(CallToolResult::error(vec![ContentBlock::text(reason)])),
        };
        let unavailable =
            || ErrorData::internal_error("The desk could not answer. Retry shortly.", None);
        let response = self
            .api
            .clone()
            .oneshot(request)
            .await
            .map_err(|_| unavailable())?;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), ANSWER_LIMIT)
            .await
            .map_err(|_| unavailable())?;
        // A server error's text could be internal; only its fact leaves (SR-005).
        if status.is_server_error() {
            return Err(unavailable());
        }
        let answer: Value = serde_json::from_slice(&body).map_err(|_| unavailable())?;
        if status.is_success() {
            return Ok(CallToolResult::structured(answer));
        }
        let detail = answer["detail"]
            .as_str()
            .unwrap_or_else(|| status.canonical_reason().unwrap_or("Refused"));
        Ok(CallToolResult::error(vec![ContentBlock::text(detail)]))
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(self.name, self.version))
            .with_instructions(self.instructions)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(REVISIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.operations.iter().map(|o| o.tool.clone()).collect(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.operations
            .iter()
            .find(|o| o.tool.name == name)
            .map(|o| o.tool.clone())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let credential = context
            .extensions
            .get::<Parts>()
            .map(|parts| parts.headers.clone())
            .unwrap_or_default();
        let arguments = request.arguments.unwrap_or_default();
        Ok(self
            .call(&request.name, &arguments, &credential)
            .await?
            .into())
    }
}

fn router(desk: Server, origin: Option<&str>) -> Router {
    let mut config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(BODY_LIMIT)
        // The shell's guard checks Host; behind the operator's proxy rmcp's
        // loopback allowlist would refuse every caller.
        .disable_allowed_hosts();
    if let Some(origin) = origin {
        config = config.with_allowed_origins([origin]);
    }
    let service: StreamableHttpService<Server, NeverSessionManager> = StreamableHttpService::new(
        move || Ok(desk.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    Router::new().route_service("/mcp", axum::routing::post_service(service))
}

#[cfg(test)]
mod tests;
