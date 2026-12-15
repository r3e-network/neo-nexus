//! Adding a backend profile to the registry document the workbench loaded.
//!
//! The document is kept as text: the new `[[backends]]` table is appended
//! after checking it parses and opens, so every comment and layout choice the
//! operator wrote stays where it was.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use super::{
    document::{
        read_registry_text, BackendDocument, RegistryDocument, MAX_REGISTRY_BYTES, REGISTRY_VERSION,
    },
    SignerRegistry,
};

#[derive(Serialize)]
struct BackendBlock<'a> {
    backends: Vec<&'a BackendDocument>,
}

/// Append one validated backend to `path` and answer the registry it opens.
///
/// The existing file is never rewritten in place: the combined text is
/// staged beside it, opened as a whole registry, and moved over the target
/// only after every profile in it opened. A refusal leaves the file as it was.
pub fn add_backend(path: &Path, backend: BackendDocument) -> Result<SignerRegistry> {
    let id = backend.id.trim().to_string();
    if id.is_empty() {
        bail!("signer backend id is required");
    }
    let text = read_registry_text(path)?;
    let document: RegistryDocument = toml::from_str(&text)
        .with_context(|| format!("signer registry {} is not valid TOML", path.display()))?;
    if document.version != REGISTRY_VERSION {
        bail!(
            "signer registry {} has version {}; expected {REGISTRY_VERSION}",
            path.display(),
            document.version
        );
    }
    if document
        .backends
        .iter()
        .any(|existing| existing.id.trim() == id)
    {
        bail!(
            "signer backend {id:?} is already declared in {}",
            path.display()
        );
    }
    let rendered = toml::to_string(&BackendBlock {
        backends: vec![&backend],
    })
    .context("failed to render the new signer backend as TOML")?;
    let mut candidate = text;
    if !candidate.ends_with('\n') {
        candidate.push('\n');
    }
    if !candidate.trim_end().is_empty() {
        candidate.push('\n');
    }
    candidate.push_str(&rendered);
    if candidate.len() as u64 > MAX_REGISTRY_BYTES {
        bail!(
            "signer registry {} would exceed the {MAX_REGISTRY_BYTES}-byte limit",
            path.display()
        );
    }
    let _: RegistryDocument = toml::from_str(&candidate)
        .context("the new signer backend is not a valid registry entry")?;
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("signers.toml");
    let staging: PathBuf = directory.join(format!(
        ".{file_name}.{}.writing",
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(error) = fs::write(&staging, candidate.as_bytes()) {
        let _ = fs::remove_file(&staging);
        return Err(error)
            .with_context(|| format!("failed to stage signer registry {}", path.display()));
    }
    let opened = match SignerRegistry::from_file(&staging) {
        Ok(registry) => registry,
        Err(error) => {
            let _ = fs::remove_file(&staging);
            return Err(error).with_context(|| {
                format!(
                    "the new signer backend {id} did not validate; {} was left unchanged",
                    path.display()
                )
            });
        }
    };
    fs::rename(&staging, path)
        .inspect_err(|_| {
            let _ = fs::remove_file(&staging);
        })
        .with_context(|| format!("failed to save signer registry {}", path.display()))?;
    Ok(opened)
}
