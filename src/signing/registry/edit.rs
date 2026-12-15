//! Adding and removing backend profiles in the registry document the
//! workbench loaded.
//!
//! The document is kept as text: an added table is appended and a removed
//! table is cut out at its own boundaries, so every comment and layout choice
//! the operator wrote stays where it was.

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
    let document = parse_document(&text, path)?;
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
    let _: RegistryDocument = toml::from_str(&candidate)
        .context("the new signer backend is not a valid registry entry")?;
    commit_registry(path, candidate, &format!("the new signer backend {id}"))
}

/// Cut the table declaring `id` out of `path` and answer the registry the
/// remaining document opens.
///
/// Refused when the table is a console or relay route, when it is the last
/// declared backend, or when the remaining document would not parse or open.
pub fn remove_backend(path: &Path, id: &str) -> Result<SignerRegistry> {
    let id = id.trim();
    if id.is_empty() {
        bail!("signer backend id is required");
    }
    let text = read_registry_text(path)?;
    let document = parse_document(&text, path)?;
    if !document
        .backends
        .iter()
        .any(|existing| existing.id.trim() == id)
    {
        bail!(
            "signer backend {id:?} is not declared in {}",
            path.display()
        );
    }
    if document.backends.len() == 1 {
        bail!(
            "signer backend {id:?} is the only backend declared in {}; the registry document must keep at least one",
            path.display()
        );
    }
    if document.console_backend.as_deref().map(str::trim) == Some(id) {
        bail!(
            "signer backend {id:?} is the console route in {}; move the console route before removing it",
            path.display()
        );
    }
    if document.relay_backend.as_deref().map(str::trim) == Some(id) {
        bail!(
            "signer backend {id:?} is the public relay route in {}; move the relay route before removing it",
            path.display()
        );
    }
    let mut target = None;
    for (start, end) in backend_table_ranges(&text) {
        let block = &text[start..end];
        let Ok(parsed) =
            toml::from_str::<RegistryDocument>(&format!("version = {REGISTRY_VERSION}\n{block}"))
        else {
            continue;
        };
        if parsed.backends.len() == 1 && parsed.backends[0].id.trim() == id {
            target = Some((start, end));
            break;
        }
    }
    let Some((start, end)) = target else {
        bail!(
            "the table declaring signer backend {id:?} could not be located in {}",
            path.display()
        );
    };
    // Comments and blank lines after the table key block belong to the file,
    // not to the table being removed: a trailing note at the end of the
    // document, or a comment introducing the next table, must stay.
    let end = table_cut_end(&text, start, end);
    let mut candidate = format!("{}{}", &text[..start], &text[end..]);
    if !candidate.ends_with('\n') {
        candidate.push('\n');
    }
    let _: RegistryDocument = toml::from_str(&candidate)
        .context("the remaining signer registry is not a valid registry entry")?;
    commit_registry(path, candidate, &format!("the registry without {id}"))
}

/// Set or clear one control-plane route in the registry document.
///
/// Only the two top-level route keys are accepted. The preamble keeps every
/// comment and ordering choice; the candidate is parsed and opened before it
/// replaces the document, so an invalid route (a local signer as console, an
/// unknown backend) leaves the file and the loaded registry unchanged.
pub fn set_route(path: &Path, key: &str, value: Option<&str>) -> Result<SignerRegistry> {
    if !matches!(key, "console_backend" | "relay_backend") {
        bail!("unsupported signer registry route {key:?}");
    }
    let value = value.map(str::trim).filter(|value| !value.is_empty());
    let text = read_registry_text(path)?;
    let document = parse_document(&text, path)?;
    let line = match value {
        Some(id) => {
            if !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                || !document
                    .backends
                    .iter()
                    .any(|existing| existing.id.trim() == id)
            {
                bail!(
                    "signer backend {id:?} is not declared in {}",
                    path.display()
                );
            }
            format!("{key} = \"{id}\"")
        }
        None => String::new(),
    };
    let mut prefix = String::new();
    let mut body = String::new();
    let mut in_prefix = true;
    for text_line in text.split_inclusive('\n') {
        if in_prefix && text_line.trim_start().starts_with('[') {
            in_prefix = false;
        }
        if in_prefix {
            prefix.push_str(text_line);
        } else {
            body.push_str(text_line);
        }
    }
    let mut kept = Vec::new();
    let mut replaced = false;
    for existing in prefix.split_inclusive('\n') {
        let trimmed = existing.trim_start();
        let matches_key = !trimmed.starts_with('#')
            && trimmed.contains('=')
            && trimmed.split('=').next().map(str::trim) == Some(key);
        if matches_key {
            if value.is_some() && !replaced {
                let ending = if existing.ends_with('\n') { "\n" } else { "" };
                let comment = existing
                    .find('#')
                    .map(|index| format!(" {}", existing[index..].trim_end()))
                    .unwrap_or_default();
                kept.push(format!("{line}{comment}{ending}"));
                replaced = true;
            }
        } else {
            kept.push(existing.to_string());
        }
    }
    let mut updated_prefix = kept.concat();
    if value.is_some() && !replaced {
        if !updated_prefix.is_empty() && !updated_prefix.ends_with('\n') {
            updated_prefix.push('\n');
        }
        updated_prefix.push_str(&line);
        updated_prefix.push('\n');
    }
    let candidate = format!("{updated_prefix}{body}");
    let _: RegistryDocument = toml::from_str(&candidate)
        .context("the updated signer registry is not a valid registry entry")?;
    commit_registry(path, candidate, &format!("the {key} route change"))
}

fn parse_document(text: &str, path: &Path) -> Result<RegistryDocument> {
    let document: RegistryDocument = toml::from_str(text)
        .with_context(|| format!("signer registry {} is not valid TOML", path.display()))?;
    if document.version != REGISTRY_VERSION {
        bail!(
            "signer registry {} has version {}; expected {REGISTRY_VERSION}",
            path.display(),
            document.version
        );
    }
    Ok(document)
}

/// Where the cut of one table ends, leaving trailing blank lines and comment
/// lines in the document.
fn table_cut_end(text: &str, start: usize, end: usize) -> usize {
    let mut cut = start;
    for line in text[start..end].split_inclusive('\n') {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            cut += line.len();
        }
    }
    cut
}

/// Byte ranges of every `[[backends]]` table in the document text.
fn backend_table_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut headers = Vec::new();
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let code = line.split('#').next().unwrap_or("").trim();
        if code.starts_with('[') && code.ends_with(']') {
            headers.push((offset, code == "[[backends]]"));
        }
        offset += line.len();
    }
    headers
        .iter()
        .enumerate()
        .filter(|(_, (_, is_backends))| *is_backends)
        .map(|(index, (start, _))| {
            let end = headers.get(index + 1).map_or(text.len(), |(next, _)| *next);
            (*start, end)
        })
        .collect()
}

fn commit_registry(path: &Path, candidate: String, subject: &str) -> Result<SignerRegistry> {
    if candidate.len() as u64 > MAX_REGISTRY_BYTES {
        bail!(
            "signer registry {} would exceed the {MAX_REGISTRY_BYTES}-byte limit",
            path.display()
        );
    }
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
            let cause = format!("{error:#}");
            return Err(error).with_context(|| {
                format!(
                    "{subject} did not validate: {cause}; {} was left unchanged",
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
