//! Model Context Protocol adapter for the CleanSync application API.

use cleansync_api::{ErrorCode, SCHEMA_VERSION, SyncError, VERSION};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::{QuitReason, RequestContext},
    transport::stdio_pipes,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const GET_CAPABILITIES: &str = "get_capabilities";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CapabilitiesInput {}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Access {
    ReadOnly,
}

/// Only currently callable tools and the permissions effective in this server.
#[derive(Serialize, JsonSchema)]
pub struct Capabilities {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    schema_version: u8,
    version: &'static str,
    access: Access,
    tools: &'static [&'static str],
}

pub fn capabilities() -> Capabilities {
    Capabilities {
        schema_version: SCHEMA_VERSION,
        version: VERSION,
        access: Access::ReadOnly,
        tools: &[GET_CAPABILITIES],
    }
}

fn capabilities_tool() -> Tool {
    Tool::new(
        GET_CAPABILITIES,
        "Report the CleanSync version, effective MCP access and available tools. Takes no arguments.",
        serde_json::Map::new(),
    )
    .with_input_schema::<CapabilitiesInput>()
    .with_output_schema::<Capabilities>()
    .with_annotations(ToolAnnotations::new().read_only(true).destructive(false).idempotent(true).open_world(false))
}

fn invalid_params(message: &'static str) -> ErrorData {
    let error = SyncError::new(ErrorCode::InvalidArguments, message);
    ErrorData::invalid_params(message, Some(json!(error)))
}

struct CleanSync;

impl ServerHandler for CleanSync {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("cleansync", VERSION))
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if request.is_some_and(|p| p.cursor.is_some()) {
            return Err(invalid_params("Unknown tool list cursor"));
        }
        Ok(ListToolsResult::with_all_items(vec![capabilities_tool()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if request.name != GET_CAPABILITIES {
            return Err(invalid_params(
                "Unknown tool. Use tools/list for available tools.",
            ));
        }
        let args = Value::Object(request.arguments.unwrap_or_default());
        if serde_json::from_value::<CapabilitiesInput>(args).is_err() {
            let error = SyncError::new(
                ErrorCode::InvalidArguments,
                "get_capabilities takes no arguments",
            );
            return Ok(CallToolResult::structured_error(json!(error)).into());
        }
        Ok(CallToolResult::structured(json!(capabilities())).into())
    }
}

/// Keep the async runtime local to MCP. Only rmcp may write to stdout.
pub fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let service = CleanSync.serve(stdio_pipes()).await?;
        if let QuitReason::JoinError(error) = service.waiting().await? {
            return Err(error.into());
        }
        Ok(())
    })
}
