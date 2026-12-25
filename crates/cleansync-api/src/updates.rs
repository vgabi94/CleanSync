//! Application update checking against GitHub Releases (desktop-only, opt-outable,
//! never invoked by CLI or MCP). Uses a pluggable transport so tests run against
//! local fixture servers without external network access.

use std::{cmp::Ordering, io::Read, time::Duration};

use serde::{Deserialize, Serialize};

use crate::CancellationToken;

pub const DEFAULT_RELEASES_URL: &str =
    "https://api.github.com/repos/vgabi94/CleanSync/releases/latest";
/// Lists the SHA-256 of every file in a release, in `sha256sum` format.
pub const CHECKSUMS_NAME: &str = "SHA256SUMS.txt";

const API_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
const GITHUB_HOSTS: [&str; 5] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, pre) = match trimmed.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
            Some(_) => return None,
            None => (trimmed, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Canonical OS/architecture identifier used to match portable release assets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReleaseTarget {
    pub os: &'static str,
    pub arch: &'static str,
}

impl ReleaseTarget {
    pub const fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        }
    }

    pub fn slug(self) -> String {
        format!("{}-{}", self.os, self.arch)
    }

    /// The archive holding both executables, such as
    /// `cleansync-v1.1.0-windows-x86_64.zip`.
    pub fn archive_name(self, tag: &str) -> String {
        let extension = if self.os == "windows" {
            "zip"
        } else {
            "tar.gz"
        };
        format!("cleansync-{tag}-{}.{extension}", self.slug())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

impl From<&GitHubAsset> for ReleaseAsset {
    fn from(asset: &GitHubAsset) -> Self {
        Self {
            name: asset.name.clone(),
            url: asset.browser_download_url.clone(),
            size: asset.size,
        }
    }
}

/// One archive holds the desktop app and the CLI, so they always update together.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseOffer {
    pub version: String,
    pub current_version: String,
    pub release_notes_url: String,
    pub archive: ReleaseAsset,
    pub checksums_url: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateError {
    Offline(String),
    RateLimited(String),
    InvalidResponse(String),
    Cancelled,
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offline(m) => write!(f, "Could not reach update server: {m}"),
            Self::RateLimited(m) => write!(f, "Update service rate limit reached: {m}"),
            Self::InvalidResponse(m) => write!(f, "Invalid release metadata: {m}"),
            Self::Cancelled => write!(f, "Update cancelled."),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: String,
    },
    Available(ReleaseOffer),
    UnsupportedTarget {
        latest_version: String,
        target: String,
    },
    Error(UpdateError),
}

pub trait ReleaseTransport: Send + Sync {
    fn fetch_latest_release(&self, endpoint: &str) -> Result<GitHubRelease, UpdateError>;

    fn download_bytes(
        &self,
        url: &str,
        cancel: &CancellationToken,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, UpdateError>;
}

/// Downloads over HTTPS, from GitHub only.
#[derive(Clone, Debug, Default)]
pub struct HttpReleaseTransport {
    /// Also accept plain HTTP from this computer, for local fixture servers.
    pub allow_localhost: bool,
}

impl HttpReleaseTransport {
    fn allows(&self, url: &str) -> bool {
        let Some((scheme, rest)) = url.split_once("://") else {
            return false;
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        match scheme {
            "https" => GITHUB_HOSTS.contains(&authority),
            "http" if self.allow_localhost => authority
                .strip_prefix("127.0.0.1:")
                .is_some_and(|port| port.parse::<u16>().is_ok()),
            _ => false,
        }
    }

    fn get(
        &self,
        url: &str,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, UpdateError> {
        let cancelled = || cancel.is_some_and(|token| token.is_cancelled());
        if !self.allows(url) {
            return Err(UpdateError::InvalidResponse(format!(
                "{url} is not a GitHub address"
            )));
        }
        if cancelled() {
            return Err(UpdateError::Cancelled);
        }
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .timeout_global(Some(timeout))
                .https_only(!self.allow_localhost)
                .user_agent(format!("CleanSync/{}", crate::VERSION))
                .build(),
        );
        let mut response = agent
            .get(url)
            .header("Accept", "application/vnd.github+json, */*")
            .call()
            .map_err(|error| match error {
                ureq::Error::StatusCode(code @ (403 | 429)) => {
                    UpdateError::RateLimited(format!("HTTP {code}"))
                }
                ureq::Error::StatusCode(code) => {
                    UpdateError::InvalidResponse(format!("HTTP {code}"))
                }
                other => UpdateError::Offline(other.to_string()),
            })?;
        let total = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse().ok());
        let mut reader = response.body_mut().as_reader();
        let mut data = Vec::new();
        let mut buffer = [0; 32 * 1024];
        loop {
            if cancelled() {
                return Err(UpdateError::Cancelled);
            }
            let n = reader
                .read(&mut buffer)
                .map_err(|e| UpdateError::Offline(e.to_string()))?;
            if n == 0 {
                return Ok(data);
            }
            data.extend_from_slice(&buffer[..n]);
            if data.len() as u64 > MAX_RESPONSE_BYTES {
                return Err(UpdateError::InvalidResponse(
                    "the download is too large".into(),
                ));
            }
            on_progress(data.len() as u64, total);
        }
    }
}

impl ReleaseTransport for HttpReleaseTransport {
    fn fetch_latest_release(&self, endpoint: &str) -> Result<GitHubRelease, UpdateError> {
        let body = self.get(endpoint, API_TIMEOUT, None, &mut |_, _| {})?;
        serde_json::from_slice(&body)
            .map_err(|e| UpdateError::InvalidResponse(format!("malformed release JSON: {e}")))
    }

    fn download_bytes(
        &self,
        url: &str,
        cancel: &CancellationToken,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, UpdateError> {
        self.get(url, DOWNLOAD_TIMEOUT, Some(cancel), on_progress)
    }
}

/// Evaluate whether a newer compatible stable release is available for the current platform.
pub fn check_for_updates(
    installed_version: &str,
    target: ReleaseTarget,
    endpoint: &str,
    transport: &dyn ReleaseTransport,
) -> UpdateCheckOutcome {
    let Some(current) = SemVer::parse(installed_version) else {
        return UpdateCheckOutcome::Error(UpdateError::InvalidResponse(format!(
            "unrecognized installed version: {installed_version}"
        )));
    };
    let release = match transport.fetch_latest_release(endpoint) {
        Ok(r) => r,
        Err(e) => return UpdateCheckOutcome::Error(e),
    };
    if release.draft || release.prerelease {
        return UpdateCheckOutcome::UpToDate {
            current_version: installed_version.to_owned(),
        };
    }
    let Some(latest) = SemVer::parse(&release.tag_name) else {
        return UpdateCheckOutcome::Error(UpdateError::InvalidResponse(format!(
            "invalid release version tag: {}",
            release.tag_name
        )));
    };
    if latest.pre.is_some() || latest <= current {
        return UpdateCheckOutcome::UpToDate {
            current_version: installed_version.to_owned(),
        };
    }
    let clean_ver = format!("{}.{}.{}", latest.major, latest.minor, latest.patch);
    let find = |name: &str| release.assets.iter().find(|a| a.name == name);
    let Some(archive) = find(&target.archive_name(&release.tag_name)) else {
        return UpdateCheckOutcome::UnsupportedTarget {
            latest_version: clean_ver,
            target: target.slug(),
        };
    };
    let Some(checksums) = find(CHECKSUMS_NAME) else {
        return UpdateCheckOutcome::Error(UpdateError::InvalidResponse(format!(
            "release {clean_ver} has no {CHECKSUMS_NAME}"
        )));
    };
    UpdateCheckOutcome::Available(ReleaseOffer {
        version: clean_ver,
        current_version: installed_version.to_owned(),
        archive: archive.into(),
        checksums_url: checksums.browser_download_url.clone(),
        release_notes_url: release.html_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_come_from_github_over_https_only() {
        let live = HttpReleaseTransport::default();
        let local = HttpReleaseTransport {
            allow_localhost: true,
        };
        assert!(live.allows(DEFAULT_RELEASES_URL));
        assert!(live.allows("https://github.com/vgabi94/CleanSync/releases/download/v1/x.zip"));
        for url in [
            "http://github.com/x",
            "https://github.com.example.com/x",
            "https://github.com@example.com/x",
            "https://example.com/github.com",
            "file:///github.com/x",
            "",
        ] {
            assert!(!live.allows(url) && !local.allows(url), "{url}");
        }
        assert!(!live.allows("http://127.0.0.1:80/x"));
        assert!(local.allows("http://127.0.0.1:80/x"));
        assert!(!local.allows("http://127.0.0.1:80@example.com/x"));
    }
}
