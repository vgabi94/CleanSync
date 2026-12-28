use std::{
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use toml_edit::{DocumentMut, value};

pub const SETTINGS_VERSION: i64 = 1;

/// Logical points, independent of the current display's scale factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesktopLayout {
    pub width: f32,
    pub height: f32,
    pub sidebar_width: f32,
    pub collapsed: bool,
    pub pairs_height: f32,
    pub column_offset: f32,
}

impl Default for DesktopLayout {
    fn default() -> Self {
        Self {
            width: 1120.,
            height: 660.,
            sidebar_width: 288.,
            collapsed: false,
            pairs_height: 62.,
            column_offset: 0.,
        }
    }
}

impl DesktopLayout {
    fn read(doc: &DocumentMut) -> Self {
        let defaults = Self::default();
        let Some(table) = doc.get("desktop") else {
            return defaults;
        };
        let points = |name: &str, fallback| {
            table
                .get(name)
                .and_then(|v| v.as_integer())
                .map_or(fallback, |n| n as f32)
        };
        Self {
            width: points("width", defaults.width).clamp(520., 32768.),
            height: points("height", defaults.height).clamp(440., 32768.),
            sidebar_width: points("sidebar_width", defaults.sidebar_width).clamp(256., 380.),
            collapsed: table
                .get("collapsed")
                .and_then(|v| v.as_bool())
                .unwrap_or_default(),
            pairs_height: points("pairs_height", defaults.pairs_height).clamp(28., 32768.),
            column_offset: points("column_offset", 0.).clamp(-16384., 16384.),
        }
    }

    fn write(self, doc: &mut DocumentMut) -> io::Result<()> {
        let desktop = doc
            .entry("desktop")
            .or_insert(toml_edit::Item::Table(Default::default()));
        let table = desktop
            .as_table_like_mut()
            .ok_or_else(|| invalid("expected desktop table"))?;
        for (key, n) in [
            ("width", self.width),
            ("height", self.height),
            ("sidebar_width", self.sidebar_width),
            ("pairs_height", self.pairs_height),
            ("column_offset", self.column_offset),
        ] {
            table.insert(key, value(n.round() as i64));
        }
        table.insert("collapsed", value(self.collapsed));
        Ok(())
    }
}

#[derive(Debug)]
pub struct Settings {
    pub respect_gitignore: bool,
    pub check_for_updates_on_startup: bool,
    /// Write a readable file list for each synchronization run.
    pub keep_sync_logs: bool,
    /// Remove expired synchronization plans and unused temporary files.
    pub auto_cleanup: bool,
    pub copy_concurrency: crate::CopyConcurrency,
    /// Small files saved to the drive together.
    pub batch_files: usize,
    pub desktop: DesktopLayout,
    pub mcp: crate::McpPolicy,
}

impl Settings {
    pub fn filter_options(&self, run_override: Option<bool>) -> crate::FilterOptions {
        crate::FilterOptions {
            default_respect_gitignore: self.respect_gitignore,
            respect_gitignore: run_override,
            ..Default::default()
        }
    }
}

#[derive(Debug)]
pub struct PortableState {
    pub root: PathBuf,
    pub settings: Settings,
}

impl PortableState {
    /// Always bind user-facing scans to this instance's runtime protection.
    pub fn filter_options(&self) -> crate::FilterOptions {
        crate::FilterOptions {
            data_dir: Some(self.root.clone()),
            ..self.settings.filter_options(None)
        }
    }

    /// Resolve and open the data directory at startup, with an error that tells
    /// the user what to do. Shared by the desktop app and the CLI.
    pub fn start(data_dir: Option<PathBuf>) -> Result<(Self, File), crate::SyncError> {
        let (state, log) = Self::start_for_config(data_dir)?;
        crate::maintain_cache(&state.root, state.settings.auto_cleanup)?;
        Ok((state, log))
    }

    /// Configuration must be accessible before cleanup so an opt-out can prevent the first sweep.
    pub fn start_for_config(data_dir: Option<PathBuf>) -> Result<(Self, File), crate::SyncError> {
        use crate::{ErrorCode, SyncError};
        let root = Self::resolve(data_dir).map_err(|error| {
            let code = if error.kind() == io::ErrorKind::InvalidInput {
                ErrorCode::InvalidArguments
            } else {
                ErrorCode::PathUnavailable
            };
            SyncError::new(code, error.to_string())
        })?;
        Self::open(root.clone()).map_err(|error| {
            let code = match error.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                    ErrorCode::PermissionDenied
                }
                io::ErrorKind::InvalidData => ErrorCode::SafetyCheckFailed,
                _ => ErrorCode::PathUnavailable,
            };
            let advice = if code == ErrorCode::SafetyCheckFailed {
                "Check settings.toml before restarting."
            } else {
                "Use --data-dir with a writable absolute path."
            };
            SyncError::new(
                code,
                format!(
                    "Cannot open portable data in {}. {error}. {advice}",
                    root.display()
                ),
            )
        })
    }

    /// Resolve once at startup. Never fall back to the working directory or a user profile.
    pub fn resolve(data_dir: Option<PathBuf>) -> io::Result<PathBuf> {
        match data_dir {
            Some(path) if path.is_absolute() => Ok(path),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--data-dir must be absolute",
            )),
            None => Ok(env::current_exe()?.with_file_name(".usrdata")),
        }
    }

    /// Check that logging is writable before changing settings.
    pub fn open(root: PathBuf) -> io::Result<(Self, File)> {
        if !root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected absolute data directory",
            ));
        }
        let logs = root.join("logs");
        fs::create_dir_all(&logs)?;
        let log = File::options()
            .create(true)
            .append(true)
            .open(logs.join("cleansync.log"))?;
        let settings = load_settings(&root)?;
        Ok((Self { root, settings }, log))
    }

    pub fn save_layout(&self, layout: DesktopLayout) -> io::Result<()> {
        if self.settings.desktop != layout {
            // Merge with the current document under the same lock as startup.
            settings_transaction(&self.root, Some(layout), None, None)?;
        }
        Ok(())
    }

    pub fn save_mcp_policy(&self, policy: crate::McpPolicy) -> io::Result<()> {
        settings_transaction(&self.root, None, Some(policy), None)?;
        Ok(())
    }

    /// Leaves every other setting as it is.
    pub fn save_general_settings(
        &self,
        respect_gitignore: bool,
        check_for_updates_on_startup: bool,
        keep_sync_logs: bool,
        auto_cleanup: bool,
    ) -> io::Result<()> {
        settings_transaction(
            &self.root,
            None,
            None,
            Some(GeneralUpdate {
                respect_gitignore: Some(respect_gitignore),
                check_for_updates_on_startup: Some(check_for_updates_on_startup),
                keep_sync_logs: Some(keep_sync_logs),
                auto_cleanup: Some(auto_cleanup),
                ..Default::default()
            }),
        )?;
        Ok(())
    }

    pub fn config_get(&self, key: &str) -> Result<String, crate::SyncError> {
        let s = load_settings(&self.root).map_err(|e| {
            crate::SyncError::new(crate::ErrorCode::SafetyCheckFailed, e.to_string())
        })?;
        match key {
            "respect_gitignore" => Ok(s.respect_gitignore.to_string()),
            "check_for_updates_on_startup" => Ok(s.check_for_updates_on_startup.to_string()),
            "keep_sync_logs" => Ok(s.keep_sync_logs.to_string()),
            "auto_cleanup" => Ok(s.auto_cleanup.to_string()),
            "copy_concurrency" => Ok(format_copy_concurrency(s.copy_concurrency)),
            "batch_files" => Ok(s.batch_files.to_string()),
            "mcp.access" => Ok(s.mcp.access.as_str().to_owned()),
            _ => Err(crate::SyncError::new(
                crate::ErrorCode::InvalidArguments,
                format!(
                    "Unknown config key \"{key}\" (supported: respect_gitignore, check_for_updates_on_startup, keep_sync_logs, auto_cleanup, copy_concurrency, batch_files)"
                ),
            )),
        }
    }

    pub fn config_set(&self, key: &str, raw: &str) -> Result<String, crate::SyncError> {
        let update = match key {
            "respect_gitignore" => {
                let v = raw.parse::<bool>().map_err(|_| {
                    crate::SyncError::new(
                        crate::ErrorCode::InvalidArguments,
                        "Expected boolean true or false for respect_gitignore",
                    )
                })?;
                GeneralUpdate {
                    respect_gitignore: Some(v),
                    ..Default::default()
                }
            }
            "check_for_updates_on_startup" => {
                let v = raw.parse::<bool>().map_err(|_| {
                    crate::SyncError::new(
                        crate::ErrorCode::InvalidArguments,
                        "Expected boolean true or false for check_for_updates_on_startup",
                    )
                })?;
                GeneralUpdate {
                    check_for_updates_on_startup: Some(v),
                    ..Default::default()
                }
            }
            "keep_sync_logs" => GeneralUpdate {
                keep_sync_logs: Some(raw.parse::<bool>().map_err(|_| {
                    crate::SyncError::new(
                        crate::ErrorCode::InvalidArguments,
                        "Expected boolean true or false for keep_sync_logs",
                    )
                })?),
                ..Default::default()
            },
            "auto_cleanup" => GeneralUpdate {
                auto_cleanup: Some(raw.parse::<bool>().map_err(|_| {
                    crate::SyncError::new(
                        crate::ErrorCode::InvalidArguments,
                        "Expected boolean true or false for auto_cleanup",
                    )
                })?),
                ..Default::default()
            },
            "copy_concurrency" => {
                let v = parse_copy_concurrency_str(raw)?;
                GeneralUpdate {
                    copy_concurrency: Some(v),
                    ..Default::default()
                }
            }
            "batch_files" => GeneralUpdate {
                batch_files: Some(parse_batch_files_str(raw)?),
                ..Default::default()
            },
            _ => {
                return Err(crate::SyncError::new(
                    crate::ErrorCode::InvalidArguments,
                    format!(
                        "Cannot set config key \"{key}\" (supported: respect_gitignore, check_for_updates_on_startup, keep_sync_logs, auto_cleanup, copy_concurrency, batch_files)"
                    ),
                ));
            }
        };
        let saved = settings_transaction(&self.root, None, None, Some(update)).map_err(|e| {
            let code = match e.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                    crate::ErrorCode::PermissionDenied
                }
                _ => crate::ErrorCode::SafetyCheckFailed,
            };
            crate::SyncError::new(code, e.to_string())
        })?;
        Ok(match key {
            "respect_gitignore" => saved.respect_gitignore.to_string(),
            "check_for_updates_on_startup" => saved.check_for_updates_on_startup.to_string(),
            "keep_sync_logs" => saved.keep_sync_logs.to_string(),
            "auto_cleanup" => saved.auto_cleanup.to_string(),
            "copy_concurrency" => format_copy_concurrency(saved.copy_concurrency),
            "batch_files" => saved.batch_files.to_string(),
            _ => unreachable!(),
        })
    }

    /// Reload effective MCP policy directly from `settings.toml` so permission
    /// changes take effect immediately, including for plans created earlier.
    pub fn load_mcp_policy(root: &Path) -> io::Result<crate::McpPolicy> {
        Ok(settings_transaction(root, None, None, None)?.mcp)
    }

    pub fn load_settings(root: &Path) -> io::Result<Settings> {
        load_settings(root)
    }
}

#[derive(Default)]
struct GeneralUpdate {
    respect_gitignore: Option<bool>,
    check_for_updates_on_startup: Option<bool>,
    keep_sync_logs: Option<bool>,
    auto_cleanup: Option<bool>,
    copy_concurrency: Option<crate::CopyConcurrency>,
    batch_files: Option<usize>,
}

pub fn parse_batch_files_str(raw: &str) -> Result<usize, crate::SyncError> {
    // Zero is out of range, so it also covers text that is not a number.
    crate::validate_batch_files(raw.trim().parse().unwrap_or(0))
}

pub fn format_copy_concurrency(value: crate::CopyConcurrency) -> String {
    match value {
        crate::CopyConcurrency::Auto => "auto".into(),
        crate::CopyConcurrency::Fixed(n) => n.get().to_string(),
    }
}

pub fn parse_copy_concurrency_str(raw: &str) -> Result<crate::CopyConcurrency, crate::SyncError> {
    let trimmed = raw.trim();
    let parsed = if trimmed.eq_ignore_ascii_case("auto") {
        crate::CopyConcurrency::Auto
    } else if let Ok(n) = trimmed.parse::<usize>()
        && let Some(nz) = std::num::NonZeroUsize::new(n)
    {
        crate::CopyConcurrency::Fixed(nz)
    } else {
        return Err(crate::SyncError::new(
            crate::ErrorCode::InvalidArguments,
            format!(
                "Invalid copy concurrency \"{trimmed}\" (supported: \"auto\" or 1..={})",
                crate::MAX_FIXED_COPY_CONCURRENCY
            ),
        ));
    };
    crate::validate_copy_concurrency(parsed)
}

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("settings.toml: {message}"),
    )
}

fn load_settings(root: &Path) -> io::Result<Settings> {
    settings_transaction(root, None, None, None)
}

fn read_copy_concurrency(doc: &DocumentMut) -> io::Result<crate::CopyConcurrency> {
    let Some(perf) = doc.get("performance") else {
        return Ok(crate::CopyConcurrency::Auto);
    };
    let table = perf
        .as_table_like()
        .ok_or_else(|| invalid("expected [performance] table"))?;
    let Some(item) = table.get("copy_concurrency") else {
        return Ok(crate::CopyConcurrency::Auto);
    };
    if let Some(s) = item.as_str() {
        if s == "auto" {
            return Ok(crate::CopyConcurrency::Auto);
        }
        return Err(invalid(format!(
            "unsupported performance.copy_concurrency \"{s}\""
        )));
    }
    if let Some(n) = item.as_integer() {
        let Ok(u) = usize::try_from(n) else {
            return Err(invalid(
                "expected positive integer performance.copy_concurrency",
            ));
        };
        let Some(nz) = std::num::NonZeroUsize::new(u) else {
            return Err(invalid(
                "expected positive integer performance.copy_concurrency",
            ));
        };
        return crate::validate_copy_concurrency(crate::CopyConcurrency::Fixed(nz))
            .map_err(|e| invalid(e.message));
    }
    Err(invalid(
        "expected \"auto\" or positive integer performance.copy_concurrency",
    ))
}

fn read_batch_files(doc: &DocumentMut) -> io::Result<usize> {
    let Some(item) = doc.get("performance").and_then(|p| p.get("batch_files")) else {
        return Ok(crate::DEFAULT_BATCH_FILES);
    };
    let value = item.as_integer().and_then(|n| usize::try_from(n).ok());
    crate::validate_batch_files(value.unwrap_or(0))
        .map_err(|e| invalid(format!("performance.batch_files: {}", e.message)))
}

fn write_copy_concurrency(doc: &mut DocumentMut, val: crate::CopyConcurrency) -> io::Result<()> {
    let perf = doc
        .entry("performance")
        .or_insert(toml_edit::Item::Table(Default::default()));
    let table = perf
        .as_table_like_mut()
        .ok_or_else(|| invalid("expected [performance] table"))?;
    match val {
        crate::CopyConcurrency::Auto => {
            table.insert("copy_concurrency", value("auto"));
        }
        crate::CopyConcurrency::Fixed(n) => {
            table.insert("copy_concurrency", value(n.get() as i64));
        }
    }
    Ok(())
}

fn settings_transaction(
    root: &Path,
    layout: Option<DesktopLayout>,
    mcp_update: Option<crate::McpPolicy>,
    general: Option<GeneralUpdate>,
) -> io::Result<Settings> {
    let _lock = crate::store_lock::acquire(root, "settings.lock")?;
    let path = root.join("settings.toml");
    let (mut doc, read_only) = match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => (
            fs::read_to_string(&path)?
                .parse::<DocumentMut>()
                // TOML's Display includes the original line, which could contain
                // private data in a diagnostic forwarded to an agent.
                .map_err(|error| {
                    if let Some(span) = error.span() {
                        invalid(format!("{} at byte {}", error.message(), span.start))
                    } else {
                        invalid(error.message())
                    }
                })?,
            metadata.permissions().readonly(),
        ),
        Ok(_) => return Err(invalid("expected a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (DocumentMut::new(), false),
        Err(e) => return Err(e),
    };
    let version = match doc.get("schema_version") {
        None => 0,
        Some(item) => item
            .as_integer()
            .ok_or_else(|| invalid("expected integer schema_version"))?,
    };
    if !matches!(version, 0 | SETTINGS_VERSION) {
        return Err(invalid(format!("unsupported schema version {version}")));
    }
    let preference = |key: &str| match doc.get(key) {
        None => Ok(true),
        Some(item) => item
            .as_bool()
            .ok_or_else(|| invalid(format!("expected boolean {key}"))),
    };
    let mut check_for_updates_on_startup = preference("check_for_updates_on_startup")?;
    let mut respect_gitignore = preference("respect_gitignore")?;
    let mut keep_sync_logs = preference("keep_sync_logs")?;
    let mut auto_cleanup = preference("auto_cleanup")?;
    let mut copy_concurrency = read_copy_concurrency(&doc)?;
    let mut batch_files = read_batch_files(&doc)?;
    let mut mcp = crate::McpPolicy::read_from_doc(&doc)?;
    if version == 0 || layout.is_some() || mcp_update.is_some() || general.is_some() {
        if read_only {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "settings.toml is read-only",
            ));
        }
        if version == 0 {
            doc["schema_version"] = value(SETTINGS_VERSION);
            if !doc.contains_key("check_for_updates_on_startup") {
                doc["check_for_updates_on_startup"] = value(check_for_updates_on_startup);
            }
        }
        if let Some(layout) = layout {
            layout.write(&mut doc)?;
        }
        if let Some(policy) = mcp_update {
            policy.write_to_doc(&mut doc)?;
            mcp = policy;
        }
        if let Some(g) = general {
            if let Some(r) = g.respect_gitignore {
                doc["respect_gitignore"] = value(r);
                respect_gitignore = r;
            }
            if let Some(u) = g.check_for_updates_on_startup {
                doc["check_for_updates_on_startup"] = value(u);
                check_for_updates_on_startup = u;
            }
            if let Some(k) = g.keep_sync_logs {
                doc["keep_sync_logs"] = value(k);
                keep_sync_logs = k;
            }
            if let Some(a) = g.auto_cleanup {
                doc["auto_cleanup"] = value(a);
                auto_cleanup = a;
            }
            if let Some(c) = g.copy_concurrency {
                write_copy_concurrency(&mut doc, c)?;
                copy_concurrency = c;
            }
            if let Some(n) = g.batch_files {
                doc.entry("performance")
                    .or_insert(toml_edit::Item::Table(Default::default()))
                    .as_table_like_mut()
                    .ok_or_else(|| invalid("expected [performance] table"))?
                    .insert("batch_files", value(n as i64));
                batch_files = n;
            }
        }
        // Validate first, then replace in one step on the same filesystem.
        crate::staging::write(root, &path, doc.to_string().as_bytes())?;
    }
    Ok(Settings {
        respect_gitignore,
        check_for_updates_on_startup,
        keep_sync_logs,
        auto_cleanup,
        copy_concurrency,
        batch_files,
        desktop: DesktopLayout::read(&doc),
        mcp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_round_trip_merges_preferences_and_rejects_newer_schema() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        let (state, _) = PortableState::open(dir.path().into())?;
        let layout = DesktopLayout {
            width: 900.,
            height: 540.,
            sidebar_width: 367.,
            collapsed: true,
            pairs_height: 120.,
            column_offset: -50.,
        };
        fs::write(
            &path,
            "schema_version = 1\ncheck_for_updates_on_startup = false\n[desktop]\nzoom = 2\n",
        )?;
        state.save_layout(layout)?;
        let settings = load_settings(dir.path())?;
        assert_eq!(settings.desktop, layout);
        assert!(!settings.check_for_updates_on_startup);
        assert!(fs::read_to_string(&path)?.contains("zoom = 2"));
        fs::write(
            &path,
            "schema_version = 1\n[desktop]\nwidth = -200\nsidebar_width = 700\n",
        )?;
        let clamped = load_settings(dir.path())?.desktop;
        assert_eq!((clamped.width, clamped.sidebar_width), (520., 380.));
        fs::write(&path, "schema_version = 2\n")?;
        assert!(state.save_layout(layout).is_err());
        assert_eq!(fs::read_to_string(path)?, "schema_version = 2\n");
        Ok(())
    }

    #[test]
    fn concurrent_migration_preserves_opt_out_and_other_settings() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        fs::write(
            &path,
            "# desktop\ncheck_for_updates_on_startup = false\n[ui]\nzoom = 2\n",
        )?;
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    let (state, _) = PortableState::open(dir.path().into()).unwrap();
                    assert!(!state.settings.check_for_updates_on_startup);
                });
            }
        });
        let migrated = fs::read_to_string(&path)?;
        assert!(migrated.contains("# desktop"));
        let doc = migrated.parse::<DocumentMut>().unwrap();
        assert_eq!(doc["schema_version"].as_integer(), Some(1));
        assert_eq!(doc["ui"]["zoom"].as_integer(), Some(2));
        assert!(!load_settings(dir.path())?.check_for_updates_on_startup);
        assert_eq!(fs::read_to_string(path)?, migrated);
        Ok(())
    }

    #[test]
    fn current_settings_use_defaults_without_rewriting() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        let original = "schema_version = 1\n# retain this line\n";
        fs::write(&path, original)?;
        let settings = load_settings(dir.path())?;
        assert!(settings.check_for_updates_on_startup);
        assert!(settings.auto_cleanup);
        assert_eq!(fs::read_to_string(path)?, original);
        Ok(())
    }

    #[test]
    fn auto_cleanup_persists_in_toml_and_config_get_set() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        let (state, _) = PortableState::open(dir.path().into())?;
        assert!(state.settings.auto_cleanup);
        assert_eq!(state.config_get("auto_cleanup").unwrap(), "true");

        assert_eq!(state.config_set("auto_cleanup", "false").unwrap(), "false");
        assert_eq!(state.config_get("auto_cleanup").unwrap(), "false");
        assert!(!load_settings(dir.path())?.auto_cleanup);
        assert!(fs::read_to_string(&path)?.contains("auto_cleanup = false"));

        assert_eq!(state.config_set("auto_cleanup", "true").unwrap(), "true");
        assert!(load_settings(dir.path())?.auto_cleanup);

        let invalid_cli = state.config_set("auto_cleanup", "maybe").unwrap_err();
        assert_eq!(invalid_cli.code, crate::ErrorCode::InvalidArguments);

        state.save_general_settings(false, false, false, false)?;
        let saved = load_settings(dir.path())?;
        assert!(!saved.respect_gitignore);
        assert!(!saved.check_for_updates_on_startup);
        assert!(!saved.keep_sync_logs);
        assert!(!saved.auto_cleanup);

        fs::write(&path, "schema_version = 1\nauto_cleanup = \"yes\"\n")?;
        let err = load_settings(dir.path()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        Ok(())
    }
}
