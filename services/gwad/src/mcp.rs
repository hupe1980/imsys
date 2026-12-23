//! The desk's read operations as MCP tools, at `/mcp` with `gwad ui --mcp`.
//!
//! `gwa_service::mcp` builds the tools from the published OpenAPI document's
//! `x-mcp` declarations and answers each call through the desk's own API with
//! the caller's credential (AUT-1). This module names the desk and pins which
//! tools it has. No model runs here and no tool changes anything: submitting,
//! dispatching and superseding wake a gateway in someone's home and stay with
//! people.
use crate::Result;
use axum::Router;
use gwa_service::mcp::{Server, Tools};

const INSTRUCTIONS: &str = "The orders and gateways of a smart meter gateway administrator's \
desk, with exactly the reach of the credential you hold. A delivery order makes a gateway send \
its readings to the metering data system (EMT); the desk records only whether the gateway \
accepted, never a value. State and log orders fill what `get_gateway_state` and \
`list_gateway_log` show: both answer from the desk's last read, so check `read_at`. A gateway is \
named by its 18-digit recipient. Lists are paged: pass `next` back as `before` (orders, log) or \
`after` (gateways). Nothing here contacts a gateway or changes an order; people do that in the \
desk.";

/// The tools the published OpenAPI document declares.
pub(crate) fn tools() -> Result<Tools> {
    Tools::from_openapi(&serde_json::from_str(crate::ui::OPENAPI)?, "/v1")
}

/// The desk's MCP server over its API router.
pub(crate) fn server(tools: Tools, api: Router) -> Server {
    Server::new(tools, api).named("gwad", env!("CARGO_PKG_VERSION"), INSTRUCTIONS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn document() -> Value {
        serde_json::from_str(crate::ui::OPENAPI).unwrap()
    }

    #[test]
    fn the_tools_are_exactly_the_read_operations() {
        let tools = tools().unwrap();
        assert_eq!(
            tools.names().collect::<Vec<_>>(),
            [
                "get_dispatch",
                "get_gateway",
                "get_gateway_state",
                "get_order",
                "get_queues",
                "list_gateway_log",
                "list_gateways",
                "list_orders"
            ]
        );
    }

    #[tokio::test]
    async fn every_tool_is_routed_and_a_write_declaration_stops_the_desk() {
        tools()
            .unwrap()
            .verify(&crate::ui::test_api())
            .await
            .unwrap();
        let mut write = document();
        write["paths"]["/orders"]["post"]["x-mcp"] =
            json!({"tool": "submit_order", "level": "read"});
        assert!(Tools::from_openapi(&write, "/v1").is_err());
    }
}
