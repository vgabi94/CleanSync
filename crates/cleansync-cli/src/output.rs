//! CLI responses. The published schema and the actual records share these types.
use std::{
    io::{self, Write},
    process::ExitCode,
};

use cleansync_api::{
    ErrorCode, PortableState, SCHEMA_VERSION, SETTINGS_VERSION, SyncError, VERSION,
};
use schemars::{JsonSchema, Schema};
use serde::Serialize;
use serde_json::{Map, Value};

const EXIT_CODES: [(ErrorCode, u8); 10] = [
    (ErrorCode::Unexpected, 1),
    (ErrorCode::InvalidArguments, 2),
    (ErrorCode::PermissionDenied, 3),
    (ErrorCode::PathUnavailable, 4),
    (ErrorCode::Conflict, 5),
    (ErrorCode::PartialCompletion, 6),
    (ErrorCode::SafetyCheckFailed, 7),
    (ErrorCode::Cancelled, 8),
    (ErrorCode::VerificationFailed, 9),
    (ErrorCode::StalePlan, 10),
];

#[derive(JsonSchema, Serialize)]
#[schemars(rename = "CleanSync CLI response")]
struct Report {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    schema_version: u8,
    success: bool,
    #[serde(flatten)]
    body: Body,
    warnings: Vec<SyncError>,
    errors: Vec<SyncError>,
}

#[derive(JsonSchema, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Version {
        version: &'static str,
    },
    Help {
        text: String,
    },
    Schema {
        #[schemars(with = "Map<String, Value>")]
        schema: Schema,
    },
    Doctor {
        version: &'static str,
        os: &'static str,
        arch: &'static str,
        data_dir: String,
        settings_schema_version: i64,
        check_for_updates_on_startup: bool,
        mcp: cleansync_mcp::Capabilities,
    },
    Scan {
        result: cleansync_api::inspection::ScanResult,
    },
    Compare {
        result: cleansync_api::inspection::CompareResult,
    },
    Verify {
        result: cleansync_api::inspection::VerifyResult,
    },
    Explain {
        result: cleansync_api::inspection::Explanation,
    },
    Plan {
        result: cleansync_api::inspection::PlanSummary,
    },
    PlanChanges {
        result: cleansync_api::inspection::PlanChangesResult,
    },
    Execute {
        result: cleansync_api::inspection::ExecutionResult,
    },
    JobStatus {
        result: Box<cleansync_api::inspection::JobStatusResult>,
    },
    JobsList {
        result: cleansync_api::inspection::JobsListResult,
    },
    CancelJob {
        result: cleansync_api::inspection::CancelJobResult,
    },
    ProfileList {
        result: cleansync_api::inspection::ProfileListResult,
    },
    ProfileDetail {
        result: cleansync_api::inspection::ProfileDetailResult,
    },
    ProfileDeleted {
        result: cleansync_api::inspection::ProfileDeletedResult,
    },
    HistoryList {
        result: cleansync_api::inspection::SyncHistoryResult,
    },
    Config {
        result: cleansync_api::inspection::ConfigResult,
    },
    Error,
}

impl Body {
    pub fn version() -> Self {
        Self::Version { version: VERSION }
    }

    pub fn schema() -> Self {
        let mut schema = schemars::generate::SchemaSettings::draft2020_12()
            .for_serialize()
            .into_generator()
            .into_root_schema_for::<Report>();
        let mut codes = Map::new();
        codes.insert("success".into(), 0.into());
        for (code, number) in EXIT_CODES {
            let name = serde_json::to_value(code).expect("error codes are serializable");
            codes.insert(name.as_str().unwrap().into(), number.into());
        }
        schema.insert("x-cleansync-exit-codes".into(), Value::Object(codes));
        schema.insert(
            "allOf".into(),
            serde_json::json!([
                {
                    "if": {"properties": {"kind": {"const": "error"}}},
                    "then": {"properties": {"success": {"const": false}}}
                },
                {
                    "if": {"properties": {"success": {"const": false}}},
                    "then": {"properties": {"errors": {"minItems": 1}}},
                    "else": {"properties": {"errors": {"maxItems": 0}}}
                }
            ]),
        );
        Self::Schema { schema }
    }

    pub fn doctor(state: &PortableState) -> Result<Self, SyncError> {
        let path = state.root.to_str().ok_or_else(|| {
            SyncError::new(
                ErrorCode::InvalidArguments,
                "The data directory cannot be represented as UTF-8",
            )
        })?;
        Ok(Self::Doctor {
            version: VERSION,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            data_dir: path.to_owned(),
            settings_schema_version: SETTINGS_VERSION,
            check_for_updates_on_startup: state.settings.check_for_updates_on_startup,
            mcp: cleansync_mcp::capabilities(&state.settings.mcp),
        })
    }

    fn print(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Version { version } => writeln!(out, "CleanSync {version}"),
            Self::Help { text } => write!(out, "{text}"),
            Self::Schema { schema } => {
                serde_json::to_writer_pretty(&mut *out, schema)?;
                writeln!(out)
            }
            Self::Doctor {
                version,
                os,
                arch,
                data_dir,
                settings_schema_version,
                ..
            } => {
                writeln!(out, "CleanSync {version} ({os}, {arch})")?;
                writeln!(out, "Using portable directory {data_dir}")?;
                writeln!(
                    out,
                    "Settings schema {settings_schema_version} loaded. Startup log opened for writing."
                )
            }
            Self::Scan { result } => crate::inspection::print_scan(out, result),
            Self::Compare { result } => crate::inspection::print_compare(out, result),
            Self::Verify { result } => crate::inspection::print_verify(out, result),
            Self::Explain { result } => {
                let path = result.path.as_path().display();
                match &result.exclusion {
                    Some(reason) => writeln!(
                        out,
                        "{path} ignored ({})",
                        crate::inspection::reason(reason)
                    ),
                    None => writeln!(out, "{path} included"),
                }
            }
            Self::Plan { result } => crate::inspection::print_plan_summary(out, result),
            Self::PlanChanges { result } => crate::inspection::print_plan_changes(out, result),
            Self::Execute { result } => crate::inspection::print_execution(out, result),
            Self::JobStatus { result } => crate::inspection::print_job_status(out, result),
            Self::JobsList { result } => crate::inspection::print_jobs_list(out, result),
            Self::CancelJob { result } => writeln!(
                out,
                "Job {} ({:?}, cancelled={})",
                result.job_id, result.state, result.cancelled
            ),
            Self::ProfileList { result } => crate::inspection::print_profile_list(out, result),
            Self::ProfileDetail { result } => crate::inspection::print_profile_detail(out, result),
            Self::ProfileDeleted { result } => {
                writeln!(out, "Deleted profile {}", result.profile_id)
            }
            Self::HistoryList { result } => crate::inspection::print_history_list(out, result),
            Self::Config { result } => writeln!(out, "{} = {}", result.key, result.value),
            Self::Error => Ok(()),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Format {
    Text,
    Quiet,
    Json,
    Jsonl,
}

impl Format {
    pub fn finish(self, result: Result<Body, SyncError>) -> ExitCode {
        let (body, errors, status) = match result {
            Ok(Body::Verify { result }) if !result.verified => {
                let message = if result.mismatches > 0 {
                    format!(
                        "Verification failed: {} mismatched {}",
                        result.mismatches,
                        if result.mismatches == 1 {
                            "path"
                        } else {
                            "paths"
                        }
                    )
                } else {
                    "Verification failed: destination folder does not exist".into()
                };
                let error = SyncError::new(ErrorCode::VerificationFailed, message);
                (Body::Verify { result }, vec![error], ExitCode::from(9))
            }
            Ok(Body::Execute { result }) if result.state == cleansync_api::JobState::Cancelled => {
                let error = SyncError::new(ErrorCode::Cancelled, "Synchronization cancelled");
                (Body::Execute { result }, vec![error], ExitCode::from(8))
            }
            Ok(Body::Execute { result }) if result.failed_count > 0 => {
                let error = SyncError::new(
                    ErrorCode::PartialCompletion,
                    format!(
                        "Synchronization finished with {} failed {}",
                        result.failed_count,
                        if result.failed_count == 1 {
                            "item"
                        } else {
                            "items"
                        }
                    ),
                );
                (Body::Execute { result }, vec![error], ExitCode::from(6))
            }
            Ok(body) => (body, Vec::new(), ExitCode::SUCCESS),
            Err(error) => {
                let code = EXIT_CODES
                    .iter()
                    .find(|(code, _)| *code == error.code)
                    .map_or(1, |(_, number)| *number);
                (Body::Error, vec![error], ExitCode::from(code))
            }
        };
        let report = Report {
            schema_version: SCHEMA_VERSION,
            success: errors.is_empty(),
            body,
            warnings: Vec::new(),
            errors,
        };
        if let Err(error) = self.write(&report) {
            eprintln!("CleanSync could not write the result. {error}");
            return ExitCode::FAILURE;
        }
        status
    }

    fn write(self, report: &Report) -> io::Result<()> {
        let mut out = io::stdout().lock();
        match self {
            Self::Json | Self::Jsonl => {
                if matches!(self, Self::Jsonl) {
                    serde_json::to_writer(&mut out, report)?;
                } else {
                    serde_json::to_writer_pretty(&mut out, report)?;
                }
                writeln!(out)?;
            }
            Self::Text => {
                report.body.print(&mut out)?;
                if let Some(error) = report.errors.first() {
                    eprintln!("CleanSync: {error}");
                }
            }
            Self::Quiet => {
                if let Some(error) = report.errors.first() {
                    eprintln!("CleanSync: {error}");
                }
            }
        }
        out.flush()
    }
}
