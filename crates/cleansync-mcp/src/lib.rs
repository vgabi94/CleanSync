//! Model Context Protocol adapter for the CleanSync application API.

use std::path::PathBuf;

use cleansync_api::{
    ActiveJobRegistry, ErrorCode, FilterOptions, McpAccess, McpPolicy, PortableState,
    SCHEMA_VERSION, SyncError, VERSION, audit_mcp_tool,
    inspection::{
        self, ApplyPlanInput, CancelJobInput, CancelJobResult, CompareInput, CompareResult,
        CreatePlanInput, ExecutionResult, ExplainInput, Explanation, GetPlanInput, GetProfileInput,
        GetSyncHistoryInput, JobStatusInput, JobStatusResult, ListChangesInput, ListProfilesInput,
        PlanChangesResult, PlanSummary, ProfileDetailResult, ProfileListResult, SaveProfileInput,
        ScanInput, ScanResult, SyncHistoryResult, VerifyInput, VerifyResult,
    },
};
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

const SCAN: &str = "scan_folder";
const COMPARE: &str = "compare_folders";
const EXPLAIN: &str = "explain_ignore";
const VERIFY: &str = "verify_sync";
const CREATE_PLAN: &str = "create_sync_plan";
const GET_PLAN: &str = "get_sync_plan";
const LIST_CHANGES: &str = "list_changes";
const APPLY_PLAN: &str = "apply_sync_plan";
const GET_JOB_STATUS: &str = "get_job_status";
const CANCEL_JOB: &str = "cancel_job";
const LIST_PROFILES: &str = "list_profiles";
const GET_PROFILE: &str = "get_profile";
const SAVE_PROFILE: &str = "save_profile";
const GET_SYNC_HISTORY: &str = "get_sync_history";
const GET_CAPABILITIES: &str = "get_capabilities";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CapabilitiesInput {}

/// Only currently callable tools and the permissions effective in this server.
#[derive(Serialize, JsonSchema)]
pub struct Capabilities {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    schema_version: u8,
    version: &'static str,
    access: McpAccess,
    tools: &'static [&'static str],
}

pub fn capabilities(policy: &McpPolicy) -> Capabilities {
    Capabilities {
        schema_version: SCHEMA_VERSION,
        version: VERSION,
        access: policy.access,
        tools: &[
            GET_CAPABILITIES,
            SCAN,
            COMPARE,
            EXPLAIN,
            VERIFY,
            CREATE_PLAN,
            GET_PLAN,
            LIST_CHANGES,
            APPLY_PLAN,
            GET_JOB_STATUS,
            CANCEL_JOB,
            LIST_PROFILES,
            GET_PROFILE,
            SAVE_PROFILE,
            GET_SYNC_HISTORY,
        ],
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

struct CleanSync {
    data_dir: PathBuf,
    options: FilterOptions,
    scans: tokio::sync::Semaphore,
    jobs: ActiveJobRegistry,
}

impl CleanSync {
    fn current_policy(&self) -> McpPolicy {
        PortableState::load_mcp_policy(&self.data_dir).unwrap_or_default()
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, SyncError> {
    serde_json::from_value(args)
        .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e.to_string()))
}

impl CleanSync {
    async fn inspect(
        &self,
        name: &str,
        args: Value,
        context: RequestContext<RoleServer>,
    ) -> Result<Value, SyncError> {
        let options = self.options.clone();
        let stop = context.ct.cancelled();
        match name {
            GET_CAPABILITIES => {
                parse::<CapabilitiesInput>(args)?;
                let policy = self.current_policy();
                Ok(json!(capabilities(&policy)))
            }
            SCAN => {
                let input: ScanInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let uses_bypass = !input.overrides.bypass.is_empty()
                    || inspection::profile_has_bypasses(Some(&data_dir), input.profile.as_deref());
                if uses_bypass {
                    self.current_policy().check_filter_override(true, false)?;
                }
                // One bounded worker pool per server. Discovery and point
                // explanations remain responsive while a scan or comparison runs.
                let _permit = self.scans.try_acquire().map_err(|_| {
                    SyncError::new(
                        ErrorCode::Conflict,
                        "A folder inspection is already running. Retry after it completes.",
                    )
                })?;
                inspection::run(input.overrides.timeout, stop, move |cancel| {
                    input
                        .execute_in(Some(&data_dir), options, cancel)
                        .map(|result| json!(result))
                })
                .await
            }
            COMPARE => {
                let input: CompareInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let uses_bypass = !input.overrides.bypass.is_empty()
                    || inspection::profile_has_bypasses(Some(&data_dir), input.profile.as_deref());
                if uses_bypass {
                    self.current_policy().check_filter_override(true, false)?;
                }
                let _permit = self.scans.try_acquire().map_err(|_| {
                    SyncError::new(
                        ErrorCode::Conflict,
                        "A folder inspection is already running. Retry after it completes.",
                    )
                })?;
                inspection::run(input.overrides.timeout, stop, move |cancel| {
                    input
                        .execute_in(Some(&data_dir), options, cancel)
                        .map(|result| json!(result))
                })
                .await
            }
            VERIFY => {
                let input: VerifyInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let uses_bypass = !input.overrides.bypass.is_empty()
                    || inspection::profile_has_bypasses(Some(&data_dir), input.profile.as_deref());
                if uses_bypass {
                    self.current_policy().check_filter_override(true, false)?;
                }
                let _permit = self.scans.try_acquire().map_err(|_| {
                    SyncError::new(
                        ErrorCode::Conflict,
                        "A folder inspection is already running. Retry after it completes.",
                    )
                })?;
                inspection::run(input.overrides.timeout, stop, move |cancel| {
                    input
                        .execute_in(Some(&data_dir), options, cancel)
                        .map(|result| json!(result))
                })
                .await
            }
            CREATE_PLAN => {
                let input: CreatePlanInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let uses_bypass = !input.overrides.bypass.is_empty()
                    || inspection::profile_has_bypasses(Some(&data_dir), input.profile.as_deref());
                if uses_bypass {
                    self.current_policy().check_filter_override(true, false)?;
                }
                let _permit = self.scans.try_acquire().map_err(|_| {
                    SyncError::new(
                        ErrorCode::Conflict,
                        "A folder inspection is already running. Retry after it completes.",
                    )
                })?;
                inspection::run(input.overrides.timeout, stop, move |cancel| {
                    input
                        .execute(&data_dir, options, cancel)
                        .map(|result| json!(result))
                })
                .await
            }
            GET_PLAN => {
                let input: GetPlanInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                inspection::run(None, stop, move |_| {
                    input.execute(&data_dir).map(|result| json!(result))
                })
                .await
            }
            LIST_CHANGES => {
                let input: ListChangesInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                inspection::run(None, stop, move |_| {
                    input.execute(&data_dir).map(|result| json!(result))
                })
                .await
            }
            APPLY_PLAN => {
                let input: ApplyPlanInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let registry = self.jobs.clone();
                inspection::run(input.timeout, stop, move |cancel| {
                    input
                        .execute_mcp(&data_dir, options, &registry, cancel)
                        .map(|result| json!(result))
                })
                .await
            }
            GET_JOB_STATUS => {
                let input: JobStatusInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let registry = self.jobs.clone();
                inspection::run(None, stop, move |_| {
                    input
                        .execute(&data_dir, Some(&registry))
                        .map(|result| json!(result))
                })
                .await
            }
            CANCEL_JOB => {
                let input: CancelJobInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                let registry = self.jobs.clone();
                inspection::run(None, stop, move |_| {
                    input
                        .execute(&data_dir, Some(&registry))
                        .map(|result| json!(result))
                })
                .await
            }
            LIST_PROFILES => {
                let input: ListProfilesInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                inspection::run(None, stop, move |_| {
                    input.execute(&data_dir).map(|result| json!(result))
                })
                .await
            }
            GET_PROFILE => {
                let input: GetProfileInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                inspection::run(None, stop, move |_| {
                    input.execute(&data_dir).map(|result| json!(result))
                })
                .await
            }
            SAVE_PROFILE => {
                let input: SaveProfileInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                inspection::run(None, stop, move |_| {
                    input.execute_mcp(&data_dir).map(|result| json!(result))
                })
                .await
            }
            GET_SYNC_HISTORY => {
                let input: GetSyncHistoryInput = parse(args)?;
                let data_dir = self.data_dir.clone();
                inspection::run(None, stop, move |_| {
                    input.execute(&data_dir).map(|result| json!(result))
                })
                .await
            }
            EXPLAIN => {
                let input: ExplainInput = parse(args)?;
                if !input.overrides.bypass.is_empty() {
                    self.current_policy().check_filter_override(true, false)?;
                }
                inspection::run(input.overrides.timeout, stop, move |cancel| {
                    input.execute(options, cancel).map(|result| json!(result))
                })
                .await
            }
            _ => unreachable!("checked against registered tools"),
        }
    }
}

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
        let read_only = ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true);
        Ok(ListToolsResult::with_all_items(vec![
            capabilities_tool(),
            Tool::new(SCAN,
                "Read a folder or TOML profile without changing it. Returns counts by default. Set limit for sorted entries including ignored paths. Continue with next_cursor and limit. Each page rescans.",
                serde_json::Map::new())
                .with_input_schema::<ScanInput>()
                .with_output_schema::<ScanResult>()
                .with_annotations(read_only.clone()),
            Tool::new(COMPARE,
                "Compare two folders or a TOML profile without modifying either side. Returns summary counts by default. Set limit and optional filter for sorted differences. Continue with next_cursor and limit. Each page rescans and rechecks.",
                serde_json::Map::new())
                .with_input_schema::<CompareInput>()
                .with_output_schema::<CompareResult>()
                .with_annotations(read_only.clone()),
            Tool::new(EXPLAIN,
                "Explain an included or ignored path without scanning siblings. Pass the original scan folder as root for the same filter scope. Returns the winning exclusion and rule location when available.",
                serde_json::Map::new())
                .with_input_schema::<ExplainInput>()
                .with_output_schema::<Explanation>()
                .with_annotations(read_only.clone()),
            Tool::new(VERIFY,
                "Verify content integrity between two folders or a TOML profile using BLAKE3 or byte-by-byte reads without modifying either side. Returns verified status and counts by default. Set limit to page through mismatched entries.",
                serde_json::Map::new())
                .with_input_schema::<VerifyInput>()
                .with_output_schema::<VerifyResult>()
                .with_annotations(read_only.clone()),
            Tool::new(CREATE_PLAN,
                "Create and store an immutable expiring Update, Mirror or Two-way sync plan without modifying either folder. Returns plan_id, action_digest, operation counts, transfer bytes, approval requirements and warnings.",
                serde_json::Map::new())
                .with_input_schema::<CreatePlanInput>()
                .with_output_schema::<PlanSummary>()
                .with_annotations(read_only.clone()),
            Tool::new(GET_PLAN,
                "Retrieve the summary, expiry, warnings and approval status of a stored sync plan by plan_id.",
                serde_json::Map::new())
                .with_input_schema::<GetPlanInput>()
                .with_output_schema::<PlanSummary>()
                .with_annotations(read_only.clone()),
            Tool::new(LIST_CHANGES,
                "List bounded pages of planned actions for a stored sync plan, optionally filtered by action kind (changes, create, update, delete, skip, conflict, unchanged).",
                serde_json::Map::new())
                .with_input_schema::<ListChangesInput>()
                .with_output_schema::<PlanChangesResult>()
                .with_annotations(read_only.clone()),
            Tool::new(APPLY_PLAN,
                "Revalidate and execute a stored sync plan under live MCP policy, human approval checks and cross-process write locks. Set dry_run=true to validate without modifying files.",
                serde_json::Map::new())
                .with_input_schema::<ApplyPlanInput>()
                .with_output_schema::<ExecutionResult>()
                .with_annotations(ToolAnnotations::new().read_only(false).destructive(true).idempotent(false)),
            Tool::new(GET_JOB_STATUS,
                "Inspect a running or completed synchronization job by job_id, including transfer progress when active.",
                serde_json::Map::new())
                .with_input_schema::<JobStatusInput>()
                .with_output_schema::<JobStatusResult>()
                .with_annotations(read_only.clone()),
            Tool::new(CANCEL_JOB,
                "Request cooperative cancellation for an active synchronization job by job_id.",
                serde_json::Map::new())
                .with_input_schema::<CancelJobInput>()
                .with_output_schema::<CancelJobResult>()
                .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(true)),
            Tool::new(LIST_PROFILES,
                "List saved portable sync profiles with their last sync summary and log status.",
                serde_json::Map::new())
                .with_input_schema::<ListProfilesInput>()
                .with_output_schema::<ProfileListResult>()
                .with_annotations(read_only.clone()),
            Tool::new(GET_PROFILE,
                "Read one saved portable sync profile by name or stable profile_id.",
                serde_json::Map::new())
                .with_input_schema::<GetProfileInput>()
                .with_output_schema::<ProfileDetailResult>()
                .with_annotations(read_only.clone()),
            Tool::new(SAVE_PROFILE,
                "Create or update a saved portable sync profile. Requires mcp.allow_profile_changes=true in settings.toml.",
                serde_json::Map::new())
                .with_input_schema::<SaveProfileInput>()
                .with_output_schema::<ProfileDetailResult>()
                .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(true)),
            Tool::new(GET_SYNC_HISTORY,
                "List recent synchronization runs, optionally filtered by profile name or ID.",
                serde_json::Map::new())
                .with_input_schema::<GetSyncHistoryInput>()
                .with_output_schema::<SyncHistoryResult>()
                .with_annotations(read_only),
        ]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let policy = self.current_policy();
        if !capabilities(&policy).tools.contains(&request.name.as_ref()) {
            let err = SyncError::new(
                ErrorCode::InvalidArguments,
                "Unknown tool. Use tools/list for available tools.",
            );
            audit_mcp_tool(&self.data_dir, &request.name, policy.access, &Err(err));
            return Err(invalid_params(
                "Unknown tool. Use tools/list for available tools.",
            ));
        }
        let args = Value::Object(request.arguments.unwrap_or_default());
        let outcome = self.inspect(&request.name, args, context).await;
        audit_mcp_tool(
            &self.data_dir,
            &request.name,
            policy.access,
            &outcome.as_ref().map(|_| ()).map_err(Clone::clone),
        );
        Ok(match outcome {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => CallToolResult::structured_error(json!(error)),
        }
        .into())
    }
}

/// Keep the async runtime local to MCP. Only rmcp may write to stdout.
pub fn serve(
    data_dir: PathBuf,
    mut options: FilterOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    options.data_dir = Some(data_dir.clone());
    std::fs::create_dir_all(data_dir.join("logs"))?;
    // Create the append-only audit file before the first tool can scan this installation.
    std::fs::File::options()
        .create(true)
        .append(true)
        .open(data_dir.join("logs/mcp-audit.jsonl"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let service = CleanSync {
            data_dir,
            options,
            scans: tokio::sync::Semaphore::new(1),
            jobs: ActiveJobRegistry::default(),
        }
        .serve(stdio_pipes())
        .await?;
        if let QuitReason::JoinError(error) = service.waiting().await? {
            return Err(error.into());
        }
        Ok(())
    })
}
