//! Download and cache the official prebuilt rootfs.

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

pub const ROOTFS_FILE_NAME: &str = "Trierarch-rootfs-archlinuxarm-aarch64-0.6.0.tar.xz";
pub const ROOTFS_URL: &str = "https://github.com/Beauty114514/trierarch-app/releases/download/v0.6.0/Trierarch-rootfs-archlinuxarm-aarch64-0.6.0.tar.xz";
pub const ROOTFS_SHA256: &str = "bed33bc2dbe43d43b34b6ca21cc06412038186869b530ff60ab080fcde89348b";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: u64,
}

/// Returns the cached official rootfs, downloading it first when necessary.
///
/// The download is written to a `.part` file and renamed only after its
/// SHA-256 matches the manifest. A partial or corrupt download never replaces
/// a previously valid cache entry.
pub fn ensure_prebuilt_rootfs<F>(
    files_directory: &Path,
    mut progress: F,
) -> Result<PathBuf>
where
    F: FnMut(DownloadProgress),
{
    ensure!(
        files_directory.is_dir(),
        "Trierarch files directory does not exist"
    );
    let downloads = files_directory.join("downloads");
    fs::create_dir_all(&downloads).context("create rootfs download directory")?;
    let destination = downloads.join(ROOTFS_FILE_NAME);

    if destination.is_file() {
        verify_sha256(&destination, ROOTFS_SHA256).with_context(|| {
            format!(
                "cached rootfs failed SHA-256 verification: {}",
                destination.display()
            )
        })?;
        let size = fs::metadata(&destination)?.len();
        progress(DownloadProgress {
            downloaded: size,
            total: size,
        });
        return Ok(destination);
    }

    let partial = downloads.join(format!("{ROOTFS_FILE_NAME}.part"));
    let result = download_to(&partial, &mut progress)
        .and_then(|()| verify_sha256(&partial, ROOTFS_SHA256))
        .and_then(|()| {
            fs::rename(&partial, &destination).with_context(|| {
                format!(
                    "move downloaded rootfs into cache: {}",
                    destination.display()
                )
            })
        });
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result.map(|()| destination)
}

fn download_to<F>(destination: &Path, progress: &mut F) -> Result<()>
where
    F: FnMut(DownloadProgress),
{
    let response = ureq::get(ROOTFS_URL)
        .call()
        .with_context(|| format!("download prebuilt rootfs from {ROOTFS_URL}"))?;
    let total = response
        .header("Content-Length")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = BufReader::new(response.into_reader());
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(destination)
        .with_context(|| format!("create partial rootfs download {}", destination.display()))?;
    let mut writer = std::io::BufWriter::new(file);
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut buffer = [0u8; 64 * 1024];

    progress(DownloadProgress { downloaded, total });
    loop {
        let read = reader.read(&mut buffer).context("read rootfs download")?;
        if read == 0 {
            break;
        }
        writer
            .write_all(&buffer[..read])
            .context("write rootfs download")?;
        hasher.update(&buffer[..read]);
        downloaded = downloaded.saturating_add(read as u64);
        progress(DownloadProgress { downloaded, total });
    }
    writer.flush().context("flush rootfs download")?;
    writer
        .get_ref()
        .sync_all()
        .context("sync rootfs download")?;

    let actual = format!("{:x}", hasher.finalize());
    ensure!(
        actual.eq_ignore_ascii_case(ROOTFS_SHA256),
        "downloaded rootfs SHA-256 mismatch: expected {ROOTFS_SHA256}, got {actual}"
    );
    Ok(())
}

pub fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    let file = File::open(path)
        .with_context(|| format!("open rootfs for SHA-256 verification: {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .with_context(|| format!("read rootfs for SHA-256 verification: {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = format!("{:x}", hasher.finalize());
    ensure!(
        actual.eq_ignore_ascii_case(expected),
        "rootfs SHA-256 mismatch: expected {expected}, got {actual}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn downloads_the_official_rootfs() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../setup-download-test");
        let files = base.join("files");
        fs::create_dir_all(&files).unwrap();
        let mut last = 0;
        let path = ensure_prebuilt_rootfs(&files, |progress| {
            if progress.downloaded.saturating_sub(last) >= 128 * 1024 * 1024 {
                last = progress.downloaded;
                eprintln!("downloaded {} / {}", progress.downloaded, progress.total);
            }
        })
        .unwrap();
        assert!(path.is_file());
        assert_eq!(fs::metadata(&path).unwrap().len(), 1_705_029_856);
        verify_sha256(&path, ROOTFS_SHA256).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn verifies_a_known_sha256_and_rejects_a_mismatch() {
        let base = std::env::temp_dir().join(format!(
            "trierarch-download-test-{}",
            std::process::id()
        ));
        fs::write(&base, b"hello\n").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"hello\n"));
        verify_sha256(&base, &digest).unwrap();
        let error = verify_sha256(&base, &"0".repeat(64)).unwrap_err();
        assert!(error.to_string().contains("SHA-256 mismatch"));
        fs::remove_file(base).unwrap();
    }
}
