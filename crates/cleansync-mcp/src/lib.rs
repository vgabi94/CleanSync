//! Model Context Protocol adapter for the CleanSync application API.

use rmcp::{
    ServerHandler, ServiceExt,
    model::{Implementation, ServerConfig},
    service::QuitReason,
    transport::stdio_pipes,
};

struct CleanSync;

impl ServerHandler for CleanSync {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::default()
            .with_server_info(Implementation::new("cleansync", env!("CARGO_PKG_VERSION")))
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
