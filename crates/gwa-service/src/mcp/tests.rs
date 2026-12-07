use super::*;
use axum::{Json, routing::get};

fn document() -> Value {
    let page = json!({"200": {"content": {"application/json": {"schema":
        {"$ref": "#/components/schemas/Page"}}}}});
    json!({
        "paths": {
            "/orders": {
                "get": {"summary": "List orders", "x-mcp": {"tool": "list_orders", "level": "read"},
                    "parameters": [{"name": "state", "in": "query", "schema": {"type": "string"}}],
                    "responses": page},
                "post": {"summary": "Submit an order", "responses": page}
            },
            "/orders/{id}": {"get": {"summary": "Read an order",
                "x-mcp": {"tool": "get_order", "level": "read"},
                "parameters": [{"name": "id", "in": "path", "description": "The order.",
                    "schema": {"type": "integer"}}],
                "responses": {"200": {"content": {"application/json": {"schema":
                    {"$ref": "#/components/schemas/Order"}}}}}}},
            "/gateways/{recipient}/dispatches/{number}": {"get": {"summary": "A dispatch",
                "x-mcp": {"tool": "get_dispatch", "level": "read"},
                "parameters": [
                    {"name": "recipient", "in": "path", "schema": {"type": "string"}},
                    {"name": "number", "in": "path", "schema": {"type": "integer"}}],
                "responses": page}}
        },
        "components": {"schemas": {
            "Page": {"type": "object", "properties": {"items": {"type": "array",
                "items": {"$ref": "#/components/schemas/Order"}}}},
            "Order": {"allOf": [{"$ref": "#/components/schemas/Page"}]}
        }}
    })
}

fn api() -> Router {
    Router::new()
        .route("/v1/orders", get(|| async { Json(json!({"items": []})) }))
        .route(
            "/v1/orders/{id}",
            get(|| async { Json(json!({"items": []})) }),
        )
        .route(
            "/v1/gateways/{recipient}/dispatches/{number}",
            get(|| async { Json(json!({})) }),
        )
}

fn tools() -> Tools {
    Tools::from_openapi(&document(), "/v1").unwrap()
}

#[test]
fn every_read_declaration_becomes_a_read_only_tool() {
    let tools = tools();
    assert_eq!(
        tools.names().collect::<Vec<_>>(),
        ["get_dispatch", "get_order", "list_orders"]
    );
    for tool in tools.definitions() {
        let hints = tool.annotations.as_ref().unwrap();
        assert_eq!(hints.read_only_hint, Some(true));
        assert_eq!(hints.destructive_hint, Some(false));
        assert_eq!(
            tool.meta.as_ref().unwrap().0.get("x-mcp"),
            Some(&json!({"level": "read"}))
        );
        assert_eq!(tool.input_schema["additionalProperties"], false);
        let output = tool.output_schema.as_ref().unwrap();
        assert_eq!(output["type"], "object");
        let text = serde_json::to_string(output.as_ref()).unwrap();
        assert!(!text.contains("#/components/"), "{text}");
    }
    let get_order = tools.0.iter().find(|o| o.tool.name == "get_order").unwrap();
    assert_eq!(get_order.path, "/v1/orders/{id}");
    assert_eq!(get_order.tool.input_schema["required"], json!(["id"]));
    assert_eq!(
        get_order.tool.input_schema["properties"]["id"]["description"],
        "The order."
    );
}

#[tokio::test]
async fn a_write_another_level_or_an_unrouted_path_is_refused() {
    let mut write = document();
    write["paths"]["/orders"]["post"]["x-mcp"] = json!({"tool": "submit_order", "level": "read"});
    let error = Tools::from_openapi(&write, "/v1").unwrap_err().to_string();
    assert!(error.contains("submit_order"), "{error}");
    let mut acting = document();
    acting["paths"]["/orders"]["get"]["x-mcp"]["level"] = json!("act");
    let error = Tools::from_openapi(&acting, "/v1").unwrap_err().to_string();
    assert!(error.contains("list_orders"), "{error}");
    let mut extra = document();
    extra["paths"]["/meters"] = json!({"get": {"summary": "x",
        "x-mcp": {"tool": "list_meters", "level": "read"},
        "responses": {"200": {"content": {"application/json": {"schema":
            {"$ref": "#/components/schemas/Page"}}}}}}});
    let error = Tools::from_openapi(&extra, "/v1")
        .unwrap()
        .verify(&api())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("list_meters"), "{error}");
    tools().verify(&api()).await.unwrap();
}

#[test]
fn arguments_become_the_rest_request_and_nothing_else() {
    let tools = tools();
    let find = |name: &str| tools.0.iter().find(|o| o.tool.name == name).unwrap();
    let mut credential = HeaderMap::new();
    credential.insert(header::AUTHORIZATION, "Bearer k".parse().unwrap());
    credential.insert("x-forwarded-for", "10.0.0.1".parse().unwrap());
    let args = |v: Value| v.as_object().unwrap().clone();
    let request = Server::request(
        find("get_dispatch"),
        &args(json!({"recipient": "../orders", "number": 2})),
        &credential,
    )
    .unwrap();
    assert_eq!(request.uri(), "/v1/gateways/..%2Forders/dispatches/2");
    assert_eq!(request.headers()[header::AUTHORIZATION], "Bearer k");
    assert!(request.headers().get("x-forwarded-for").is_none());
    let request = Server::request(
        find("list_orders"),
        &args(json!({"state": "a/b c&d"})),
        &credential,
    )
    .unwrap();
    assert_eq!(request.uri(), "/v1/orders?state=a%2Fb+c%26d");
    for wrong in [json!({}), json!({"id": 1, "x": 2})] {
        assert!(Server::request(find("get_order"), &args(wrong), &credential).is_err());
    }
    assert!(
        Server::request(
            find("list_orders"),
            &args(json!({"state": ["a"]})),
            &credential
        )
        .is_err()
    );
}

/// When the API fails, say with its database unreachable, a tool answers an
/// internal error that carries none of the API's detail.
#[tokio::test]
async fn a_server_error_leaves_as_a_bare_internal_error() {
    let failing = Router::new().fallback(|| async {
        crate::problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "error connecting to postgres://gwad@10.0.0.5",
        )
    });
    let server = Server::new(tools(), failing);
    let mut credential = HeaderMap::new();
    credential.insert(header::AUTHORIZATION, "Bearer k".parse().unwrap());
    let arguments = json!({"id": 1}).as_object().unwrap().clone();
    let error = server
        .call("get_order", &arguments, &credential)
        .await
        .unwrap_err();
    assert_eq!(error.code, rmcp::model::ErrorCode::INTERNAL_ERROR);
    assert!(error.data.is_none());
    assert_eq!(error.message, "The desk could not answer. Retry shortly.");
}

#[tokio::test]
async fn a_refusal_carries_its_detail_and_a_success_its_body() {
    let server = Server::new(tools(), api());
    let arguments = json!({"id": 1}).as_object().unwrap().clone();
    let answer = server
        .call("get_order", &arguments, &HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(answer.structured_content, Some(json!({"items": []})));
    let refusing =
        Router::new().fallback(|| async { crate::problem(StatusCode::FORBIDDEN, "Ask a person.") });
    let answer = Server::new(tools(), refusing)
        .call("get_order", &arguments, &HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(answer.is_error, Some(true));
}
