use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use uuid::Uuid;

use crate::snapshots::normalize_sha256;

use super::super::{
    catalog::{self, RuntimeCatalogLoad, RuntimeCatalogLoadRequest},
    current_unix_time, fetch_https_response,
    io::{cache_file_name, copy_reader_hashed, replace_file, safe_file_name, safe_fragment},
    validate_download_request, validate_signature_url, RuntimeDownload, RuntimeDownloadRequest,
};
use super::RuntimePackageManager;

impl RuntimePackageManager {
    /// A detached signature is tens of bytes; anything near this ceiling is
    /// not one, and the package it belongs to was already bounded separately.
    pub const SIGNATURE_MAX_BYTES: u64 = 64 * 1024;

    /// Fetch a package's detached signature and report where it landed.
    ///
    /// There is no expected digest for a signature — the key that verifies it
    /// is what authenticates it — so this only bounds and stores the bytes.
    /// A caller that cannot verify what it fetched must not install the
    /// package.
    pub fn download_signature_https(
        url: &str,
        download_dir: impl AsRef<Path>,
        file_name: &str,
    ) -> Result<PathBuf> {
        let url = validate_signature_url(url)?;
        let file_name = safe_file_name(file_name)?;
        let response = fetch_https_response(url)?;
        if let Some(content_length) = response.header("content-length") {
            let length = content_length
                .parse::<u64>()
                .context("invalid content-length header from runtime signature download")?;
            if length > Self::SIGNATURE_MAX_BYTES {
                anyhow::bail!(
                    "runtime signature is too large: {length} bytes exceeds limit {}",
                    Self::SIGNATURE_MAX_BYTES
                );
            }
        }

        let download_dir = download_dir.as_ref();
        fs::create_dir_all(download_dir).with_context(|| {
            format!(
                "failed to create runtime download directory {}",
                download_dir.display()
            )
        })?;
        let temp = download_dir.join(format!(
            "{}.{}.signature",
            safe_fragment(&file_name),
            Uuid::new_v4().simple()
        ));
        let (sha256, _bytes) =
            copy_reader_hashed(response.into_reader(), &temp, Self::SIGNATURE_MAX_BYTES)?;
        // Named by its own digest: two releases that publish the same
        // signature file name never overwrite each other's copy.
        let target = download_dir.join(cache_file_name(&format!("{file_name}.sig"), &sha256));
        if let Err(error) = replace_file(&temp, &target) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        Ok(target)
    }

    pub fn download_https(
        request: &RuntimeDownloadRequest,
        download_dir: impl AsRef<Path>,
    ) -> Result<RuntimeDownload> {
        let url = validate_download_request(request)?;
        let response = fetch_https_response(url)?;
        if let Some(content_length) = response.header("content-length") {
            let length = content_length
                .parse::<u64>()
                .context("invalid content-length header from runtime download")?;
            if length > request.max_bytes {
                anyhow::bail!(
                    "runtime download is too large: {length} bytes exceeds limit {}",
                    request.max_bytes
                );
            }
        }

        Self::cache_download_from_reader(request, download_dir, response.into_reader())
    }

    pub fn load_release_catalog(request: &RuntimeCatalogLoadRequest) -> Result<RuntimeCatalogLoad> {
        catalog::load_release_catalog(request)
    }

    pub fn cache_download_from_reader(
        request: &RuntimeDownloadRequest,
        download_dir: impl AsRef<Path>,
        reader: impl Read,
    ) -> Result<RuntimeDownload> {
        validate_download_request(request)?;
        let expected_sha256 = normalize_sha256(&request.expected_sha256)?;
        let download_dir = download_dir.as_ref();
        fs::create_dir_all(download_dir).with_context(|| {
            format!(
                "failed to create runtime download directory {}",
                download_dir.display()
            )
        })?;

        let file_name = safe_file_name(&request.file_name)?;
        let cached_name = cache_file_name(&file_name, &expected_sha256);
        let target = download_dir.join(&cached_name);
        let temp = download_dir.join(format!(
            "{cached_name}.{}.download",
            Uuid::new_v4().simple()
        ));
        let (sha256, bytes) = copy_reader_hashed(reader, &temp, request.max_bytes)?;
        if sha256 != expected_sha256 {
            let _ = fs::remove_file(&temp);
            anyhow::bail!(
                "runtime download checksum mismatch: expected {expected_sha256}, got {sha256}"
            );
        }
        if let Err(error) = replace_file(&temp, &target) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }

        Ok(RuntimeDownload {
            url: request.url.trim().to_string(),
            path: target,
            sha256,
            bytes,
            downloaded_at_unix: current_unix_time()?,
        })
    }
}
