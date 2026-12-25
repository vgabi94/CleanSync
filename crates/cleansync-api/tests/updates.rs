//! N27 tests: GitHub Releases update checking over local HTTP fixture servers,
//! SemVer ordering, draft/prerelease filtering, unsupported target handling,
//! rate limiting, offline failures and malformed metadata.

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use cleansync_api::{
    HttpReleaseTransport, ReleaseTarget, SemVer, UpdateCheckOutcome, UpdateError, check_for_updates,
};

fn spawn_fixture_server(status: &'static str, body: String) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = hits.clone();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}/releases/latest"), hits)
}

#[test]
fn semver_ordering_and_parsing_handle_prereleases_and_v_prefix() {
    let dev = SemVer::parse("0.1.0-dev").unwrap();
    let r010 = SemVer::parse("v0.1.0").unwrap();
    let r100 = SemVer::parse("1.0.0").unwrap();
    let r110 = SemVer::parse("v1.1.0").unwrap();
    assert!(dev < r010);
    assert!(r010 < r100);
    assert!(r100 < r110);
    assert!(SemVer::parse("not-a-version").is_none());
    assert!(SemVer::parse("1.2").is_none());
}

#[test]
fn release_checker_matches_target_filters_drafts_and_handles_http_errors() {
    let target = ReleaseTarget {
        os: "windows",
        arch: "x86_64",
    };
    let transport = HttpReleaseTransport {
        timeout: Duration::from_secs(3),
    };

    // 1. Newer stable release with matching Windows x86_64 binary + manifest.
    let body = serde_json::json!({
        "tag_name": "v1.1.0",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/cleansync/cleansync/releases/tag/v1.1.0",
        "body": "Bug fixes",
        "assets": [
            {
                "name": "cleansync-1.1.0-linux-x86_64",
                "browser_download_url": "http://127.0.0.1/linux",
                "size": 11_000_000
            },
            {
                "name": "cleansync-cli-1.1.0-windows-x86_64.exe",
                "browser_download_url": "http://127.0.0.1/cli.exe",
                "size": 8_500_000
            },
            {
                "name": "cleansync-1.1.0-windows-x86_64.exe",
                "browser_download_url": "http://127.0.0.1/win.exe",
                "size": 12_500_000
            },
            {
                "name": "cleansync-release-manifest.json",
                "browser_download_url": "http://127.0.0.1/manifest.json",
                "size": 512
            }
        ]
    })
    .to_string();
    let (url, hits) = spawn_fixture_server("200 OK", body);
    let res = check_for_updates("1.0.0", target, &url, &transport);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    match res {
        UpdateCheckOutcome::Available(offer) => {
            assert_eq!(offer.version, "1.1.0");
            assert_eq!(offer.current_version, "1.0.0");
            assert_eq!(offer.desktop.name, "cleansync-1.1.0-windows-x86_64.exe");
            assert_eq!(offer.desktop.url, "http://127.0.0.1/win.exe");
            assert_eq!(offer.cli.name, "cleansync-cli-1.1.0-windows-x86_64.exe");
            assert_eq!(offer.cli.url, "http://127.0.0.1/cli.exe");
            assert_eq!(offer.total_size(), 21_000_000);
            assert!(offer.manifest_url.is_some());
        }
        other => panic!("expected Available, got {other:?}"),
    }

    // 2. Same version or downgrade -> UpToDate.
    let same = serde_json::json!({"tag_name": "v1.0.0", "assets": []}).to_string();
    let (url, _) = spawn_fixture_server("200 OK", same);
    assert_eq!(
        check_for_updates("1.0.0", target, &url, &transport),
        UpdateCheckOutcome::UpToDate {
            current_version: "1.0.0".into()
        }
    );

    // 3. Draft or prerelease -> UpToDate (ignored).
    for flag in ["draft", "prerelease"] {
        let pre = serde_json::json!({
            "tag_name": "v2.0.0",
            flag: true,
            "assets": [{"name": "cleansync-2.0.0-windows-x86_64.exe", "browser_download_url": "http://x", "size": 1}]
        })
        .to_string();
        let (url, _) = spawn_fixture_server("200 OK", pre);
        assert_eq!(
            check_for_updates("1.0.0", target, &url, &transport),
            UpdateCheckOutcome::UpToDate {
                current_version: "1.0.0".into()
            }
        );
    }

    // 4. Unsupported target: other platforms only, or one of the two files missing.
    for names in [
        vec![
            "cleansync-1.2.0-macos-aarch64",
            "cleansync-cli-1.2.0-macos-aarch64",
        ],
        vec!["cleansync-1.2.0-windows-x86_64.exe"],
        vec!["cleansync-cli-1.2.0-windows-x86_64.exe"],
    ] {
        let assets: Vec<_> = names
            .iter()
            .map(|n| serde_json::json!({"name": n, "browser_download_url": "http://x", "size": 1}))
            .collect();
        let body = serde_json::json!({"tag_name": "v1.2.0", "assets": assets}).to_string();
        let (url, _) = spawn_fixture_server("200 OK", body);
        assert_eq!(
            check_for_updates("1.0.0", target, &url, &transport),
            UpdateCheckOutcome::UnsupportedTarget {
                latest_version: "1.2.0".into(),
                target: "windows-x86_64".into()
            },
            "{names:?}"
        );
    }

    // 5. Rate limit (HTTP 403 / 429).
    let (url, _) = spawn_fixture_server("403 Forbidden", r#"{"message":"rate limit"}"#.into());
    assert!(matches!(
        check_for_updates("1.0.0", target, &url, &transport),
        UpdateCheckOutcome::Error(UpdateError::RateLimited(_))
    ));

    // 6. Malformed JSON.
    let (url, _) = spawn_fixture_server("200 OK", "{not-json".into());
    assert!(matches!(
        check_for_updates("1.0.0", target, &url, &transport),
        UpdateCheckOutcome::Error(UpdateError::InvalidResponse(_))
    ));

    // 7. Offline / closed local port.
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    assert!(matches!(
        check_for_updates(
            "1.0.0",
            target,
            &format!("http://127.0.0.1:{closed_port}/releases/latest"),
            &transport
        ),
        UpdateCheckOutcome::Error(UpdateError::Offline(_))
    ));
}
