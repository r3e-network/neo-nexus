use std::{fs::File, io::Read, path::Path};

use crate::snapshots::FastSyncSnapshot;

use super::SnapshotImportMode;

/// The mode a snapshot would be applied with, from the names it carries and the
/// file it has cached. `RawFile` is the one NeoNexus cannot apply: a single
/// file is not a chain data directory.
pub fn snapshot_apply_mode(snapshot: &FastSyncSnapshot) -> SnapshotImportMode {
    let cached = snapshot
        .cached_path
        .as_deref()
        .unwrap_or_else(|| Path::new(""));
    snapshot_import_mode(snapshot, cached)
}

pub(super) fn snapshot_import_mode(
    snapshot: &FastSyncSnapshot,
    cached_path: &Path,
) -> SnapshotImportMode {
    // What the file is decides; a name only says what somebody called it.
    //
    // Every name this function can fall back to is one NeoNexus had a hand in:
    // the cache file is named after the source, a download whose URL carries no
    // file name is given one, and a snapshot may declare a download name that
    // has nothing to do with what was fetched. So a name alone both refuses
    // archives and accepts files that are not archives, and the sentence the
    // page prints about it would be a claim about content nothing had read.
    // The leading bytes of the cached file are read instead, and a name is
    // consulted only for a file that is not there or does not begin with a
    // signature this product recognises.
    import_mode_from_content(cached_path)
        .or_else(|| {
            snapshot
                .download_file_name
                .as_deref()
                .and_then(import_mode_from_file_name)
        })
        .or_else(|| {
            snapshot
                .source_path
                .file_name()
                .and_then(|value| value.to_str())
                .and_then(import_mode_from_file_name)
        })
        .or_else(|| {
            cached_path
                .file_name()
                .and_then(|value| value.to_str())
                .and_then(import_mode_from_file_name)
        })
        .unwrap_or(SnapshotImportMode::RawFile)
}

/// What the first bytes of a file say it is, when they say anything this
/// product can unpack.
///
/// A file that cannot be opened, or that begins with something else, is not
/// judged here: the caller falls back to the name, and an unpack that turns
/// out to be wrong fails on its own without publishing anything.
fn import_mode_from_content(path: &Path) -> Option<SnapshotImportMode> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 512];
    let read = file.read(&mut header).ok()?;
    let header = &header[..read];

    if header.len() >= 2 && header[0] == 0x1f && header[1] == 0x8b {
        return Some(SnapshotImportMode::TarGzipArchive);
    }
    // Local file header, end-of-central-directory, and spanned-archive
    // markers. A zip whose first entry is stored rather than deflated still
    // begins with one of these.
    if header.len() >= 4 && header[0] == b'P' && header[1] == b'K' && matches!(header[2], 3 | 5 | 7)
    {
        return Some(SnapshotImportMode::ZipArchive);
    }
    // The ustar magic sits at a fixed offset in the first header block.
    if header.len() >= 262 && &header[257..262] == b"ustar" {
        return Some(SnapshotImportMode::TarArchive);
    }
    None
}

fn import_mode_from_file_name(file_name: &str) -> Option<SnapshotImportMode> {
    let name = file_name.trim().to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some(SnapshotImportMode::TarGzipArchive)
    } else if name.ends_with(".tar") {
        Some(SnapshotImportMode::TarArchive)
    } else if name.ends_with(".zip") {
        Some(SnapshotImportMode::ZipArchive)
    } else {
        None
    }
}
