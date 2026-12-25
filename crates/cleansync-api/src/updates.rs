//! Application update checking against GitHub Releases (desktop-only, opt-outable,
//! never invoked by CLI or MCP). Uses a pluggable transport so tests run against
//! local fixture servers without external network access.

use std::{
    cmp::Ordering,
    io::{Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::CancellationToken;

/// Default official GitHub Releases API endpoint (placeholder until live publish).
pub const DEFAULT_RELEASES_URL: &str =
    "https://api.github.com/repos/cleansync/cleansync/releases/latest";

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

    pub fn expected_asset_suffix(self) -> String {
        match self.os {
            "windows" => format!("{}-{}.exe", self.os, self.arch),
            _ => format!("{}-{}", self.os, self.arch),
        }
    }

    /// Whether this is the desktop app for this platform.
    pub fn matches_desktop_asset(self, name: &str) -> bool {
        !is_cli(name) && self.matches(name)
    }

    /// Whether this is the command-line program for this platform.
    pub fn matches_cli_asset(self, name: &str) -> bool {
        is_cli(name) && self.matches(name)
    }

    fn matches(self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.starts_with("cleansync-") && lower.ends_with(&self.expected_asset_suffix())
    }
}

fn is_cli(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("cleansync-cli-")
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

/// The desktop app and the CLI are always offered and installed together.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseOffer {
    pub version: String,
    pub current_version: String,
    pub release_notes_url: String,
    pub desktop: ReleaseAsset,
    pub cli: ReleaseAsset,
    pub manifest_url: Option<String>,
}

impl ReleaseOffer {
    pub fn total_size(&self) -> u64 {
        self.desktop.size.saturating_add(self.cli.size)
    }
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

/// Pure-std HTTP/1.1 transport supporting local `http://` fixture servers
/// directly and returning clean `Offline`/`RateLimited` errors without external
/// crate dependencies.
#[derive(Clone, Debug)]
pub struct HttpReleaseTransport {
    pub timeout: Duration,
}

impl Default for HttpReleaseTransport {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
        }
    }
}

impl HttpReleaseTransport {
    fn parse_http_url(url: &str) -> Result<(String, u16, String), UpdateError> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            UpdateError::Offline(
                "HTTPS live updates require a published release endpoint".to_owned(),
            )
        })?;
        let (host_port, path) = match rest.split_once('/') {
            Some((hp, p)) => (hp, format!("/{p}")),
            None => (rest, "/".to_owned()),
        };
        let (host, port) = match host_port.rsplit_once(':') {
            Some((h, p)) => (
                h.to_owned(),
                p.parse::<u16>()
                    .map_err(|_| UpdateError::InvalidResponse("invalid port".into()))?,
            ),
            None => (host_port.to_owned(), 80),
        };
        Ok((host, port, path))
    }

    fn http_get(
        &self,
        url: &str,
        cancel: Option<&CancellationToken>,
        mut on_progress: Option<&mut dyn FnMut(u64, Option<u64>)>,
    ) -> Result<Vec<u8>, UpdateError> {
        if let Some(tok) = cancel
            && tok.is_cancelled()
        {
            return Err(UpdateError::Cancelled);
        }
        let (host, port, path) = Self::parse_http_url(url)?;
        let addrs: Vec<SocketAddr> = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| UpdateError::Offline(e.to_string()))?
            .collect();
        let addr = *addrs
            .first()
            .ok_or_else(|| UpdateError::Offline("no address resolved".into()))?;
        let mut stream = TcpStream::connect_timeout(&addr, self.timeout)
            .map_err(|e| UpdateError::Offline(e.to_string()))?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));

        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: CleanSync/{}\r\nAccept: application/vnd.github+json\r\nConnection: close\r\n\r\n",
            crate::VERSION
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| UpdateError::Offline(e.to_string()))?;

        let mut raw = Vec::new();
        let mut header_end = None;
        let mut content_length: Option<u64> = None;
        let mut buf = [0u8; 16 * 1024];

        loop {
            if let Some(tok) = cancel
                && tok.is_cancelled()
            {
                return Err(UpdateError::Cancelled);
            }
            let n = stream
                .read(&mut buf)
                .map_err(|e| UpdateError::Offline(e.to_string()))?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let head_str = String::from_utf8_lossy(&raw[..pos]);
                let mut lines = head_str.lines();
                let status_line = lines.next().unwrap_or_default();
                let status_code = status_line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u16>().ok())
                    .unwrap_or(0);
                for line in lines {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_length = v.trim().parse::<u64>().ok();
                    }
                }
                header_end = Some(pos + 4);
                if status_code == 403 || status_code == 429 {
                    return Err(UpdateError::RateLimited(format!("HTTP {status_code}")));
                }
                if !(200..300).contains(&status_code) {
                    return Err(UpdateError::InvalidResponse(format!("HTTP {status_code}")));
                }
            }
            if let (Some(hend), Some(cb)) = (header_end, on_progress.as_mut()) {
                let downloaded = raw.len().saturating_sub(hend) as u64;
                cb(downloaded, content_length);
            }
        }

        let hend = header_end
            .ok_or_else(|| UpdateError::InvalidResponse("incomplete HTTP response".into()))?;
        Ok(raw[hend..].to_vec())
    }
}

impl ReleaseTransport for HttpReleaseTransport {
    fn fetch_latest_release(&self, endpoint: &str) -> Result<GitHubRelease, UpdateError> {
        let body = self.http_get(endpoint, None, None)?;
        serde_json::from_slice(&body)
            .map_err(|e| UpdateError::InvalidResponse(format!("malformed release JSON: {e}")))
    }

    fn download_bytes(
        &self,
        url: &str,
        cancel: &CancellationToken,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, UpdateError> {
        self.http_get(url, Some(cancel), Some(on_progress))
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
    let find = |matches: &dyn Fn(&str) -> bool| {
        release
            .assets
            .iter()
            .find(|a| matches(&a.name))
            .map(ReleaseAsset::from)
    };
    // A release with only one of the two files would leave them out of step.
    let (Some(desktop), Some(cli)) = (
        find(&|name| target.matches_desktop_asset(name)),
        find(&|name| target.matches_cli_asset(name)),
    ) else {
        return UpdateCheckOutcome::UnsupportedTarget {
            latest_version: clean_ver,
            target: target.slug(),
        };
    };
    let manifest_url = release
        .assets
        .iter()
        .find(|a| {
            a.name
                .eq_ignore_ascii_case("cleansync-release-manifest.json")
        })
        .map(|a| a.browser_download_url.clone());
    UpdateCheckOutcome::Available(ReleaseOffer {
        version: clean_ver,
        current_version: installed_version.to_owned(),
        release_notes_url: release.html_url,
        desktop,
        cli,
        manifest_url,
    })
}
