//! Release fixtures in the layout that .github/workflows/release.yml publishes.
//! Shared with the desktop and CLI tests.

use std::io::{Cursor, Write};

use cleansync_api::{ReleaseAsset, ReleaseOffer, ReleaseTarget};
use sha2::{Digest, Sha256};

/// Pack files into the archive type for this platform.
pub fn archive(target: ReleaseTarget, files: &[(&str, &[u8])]) -> Vec<u8> {
    if target.os == "windows" {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, bytes) in files {
            zip.start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    } else {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gzip);
        for (path, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            tar.append_data(&mut header, path, *bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }
}

/// An archive as published: both executables beside other files.
pub fn release(target: ReleaseTarget, desktop: &[u8], cli: &[u8]) -> Vec<u8> {
    let extension = if target.os == "windows" { ".exe" } else { "" };
    archive(
        target,
        &[
            ("cleansync/README.md", b"readme"),
            (&format!("cleansync/cleansync{extension}"), desktop),
            (&format!("cleansync/cleansync-cli{extension}"), cli),
        ],
    )
}

/// A checksum list in `sha256sum` format, with other files around the archive.
pub fn checksums(name: &str, bytes: &[u8]) -> Vec<u8> {
    let hash: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let other = "0".repeat(64);
    format!("{other}  cleansync-other.zip\n{hash}  {name}\n{other}  {name}.sig\n").into_bytes()
}

/// Expects the archive at `mem://archive` and the list at `mem://checksums`.
#[allow(dead_code)]
pub fn offer(target: ReleaseTarget, version: &str, archive: &[u8]) -> ReleaseOffer {
    ReleaseOffer {
        version: version.into(),
        current_version: "1.0.0".into(),
        release_notes_url: "https://example.invalid/notes".into(),
        archive: ReleaseAsset {
            name: target.archive_name(&format!("v{version}")),
            url: "mem://archive".into(),
            size: archive.len() as u64,
        },
        checksums_url: "mem://checksums".into(),
    }
}
