//! Snapshots: the fast-sync archives the workspace knows about, and how far
//! along each one is — declared, downloaded, hash-verified, applied. Verification
//! is a real hash check against the archive, so this page reports the recorded
//! result instead of offering to recompute it on a page load.

use axum::{
    extract::{Path, Query, RawQuery, State},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;

use crate::core::{
    operations::format_bytes,
    runtime::{filter_snapshots, FastSyncSnapshot, SnapshotFilter},
};
use crate::types::{Network, NodeConfig, NodeType};

use super::super::{
    form_state::{self, FieldErrors, FormDraft},
    html,
    snapshot_form::{self, SnapshotDraft},
    WebState,
};

#[derive(Default, Deserialize)]
pub struct SnapshotQuery {
    #[serde(default)]
    node: String,
    #[serde(default)]
    network: String,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    verified: String,
    #[serde(default)]
    cached: String,
    #[serde(default)]
    q: String,
}

pub async fn snapshots(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<SnapshotQuery>,
) -> Response {
    let (snapshots, nodes) = match (
        state.workspace.list_fast_sync_snapshots(),
        state.workspace.list_nodes(),
    ) {
        (Ok(snapshots), Ok(nodes)) => (snapshots, nodes),
        (Err(error), _) => {
            return Html(html::layout(
                "Fast-sync archives",
                "snapshots",
                html::flash(flash.as_deref()),
                &html::note(&format!("failed to load snapshots: {error}")),
            ))
            .into_response()
        }
        (_, Err(error)) => {
            return Html(html::layout(
                "Fast-sync archives",
                "snapshots",
                html::flash(flash.as_deref()),
                &html::note(&format!("failed to load nodes: {error}")),
            ))
            .into_response()
        }
    };

    let focused_node = find_node(&nodes, &params.node);
    let effective_params = effective_params(&params, focused_node);
    let visible = filter_snapshots(&snapshots, &snapshot_filter(&effective_params));
    let body = render_body(
        &snapshots,
        &visible,
        &nodes,
        &effective_params,
        focused_node,
        None,
        None,
    );

    Html(html::layout(
        "Fast-sync archives",
        "snapshots",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

/// The same page, drawn from what the operator posted instead of from blank
/// fields.
///
/// A refused register form comes back here: the inventory above is still what
/// the workspace holds, and the form below is what was typed, with each
/// complaint beside the control it is about. That is the whole point of a
/// redraw — the two are allowed to disagree, and the page says which is which.
pub(crate) fn render_with_draft(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    draft: &SnapshotDraft,
    errors: &FieldErrors,
) -> anyhow::Result<String> {
    let snapshots = workspace.list_fast_sync_snapshots()?;
    let nodes = workspace.list_nodes()?;
    // A redraw has no query string, so the inventory is unfiltered. Narrowing is
    // a view concern; losing it costs a click, while losing the form costs nine
    // fields.
    let params = SnapshotQuery::default();
    let visible = filter_snapshots(&snapshots, &snapshot_filter(&params));
    Ok(render_body(
        &snapshots,
        &visible,
        &nodes,
        &params,
        None,
        Some((draft, errors)),
        None,
    ))
}

/// The catalogue browse form, as posted.
///
/// `node` carries the node the page was focused on, so browsing a catalogue
/// keeps the same narrowing the inventory had.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SnapshotCatalogDraft {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub signature_source: String,
    #[serde(default)]
    pub ed25519_public_key: String,
    #[serde(default)]
    pub max_bytes: String,
    #[serde(default)]
    pub node: String,
}

/// One browse attempt: the loaded catalogue, or why it was refused.
pub type SnapshotCatalogOutcome = Result<crate::snapshots::SnapshotCatalogLoad, String>;

/// The inventory page again, with the catalogue browse form and its answer.
pub(crate) fn render_with_catalog(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    draft: &SnapshotCatalogDraft,
    outcome: &SnapshotCatalogOutcome,
) -> anyhow::Result<String> {
    let snapshots = workspace.list_fast_sync_snapshots()?;
    let nodes = workspace.list_nodes()?;
    let focused_node = find_node(&nodes, &draft.node);
    let params = SnapshotQuery {
        node: draft.node.clone(),
        ..SnapshotQuery::default()
    };
    let effective = effective_params(&params, focused_node);
    let visible = filter_snapshots(&snapshots, &snapshot_filter(&effective));
    Ok(render_body(
        &snapshots,
        &visible,
        &nodes,
        &effective,
        focused_node,
        None,
        Some((draft, outcome)),
    ))
}

fn find_node<'a>(nodes: &'a [NodeConfig], wanted: &str) -> Option<&'a NodeConfig> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    nodes
        .iter()
        .find(|node| node.id == wanted || node.name == wanted)
}

fn effective_params(params: &SnapshotQuery, focused_node: Option<&NodeConfig>) -> SnapshotQuery {
    let Some(node) = focused_node else {
        return SnapshotQuery {
            node: params.node.clone(),
            network: params.network.clone(),
            runtime: params.runtime.clone(),
            verified: params.verified.clone(),
            cached: params.cached.clone(),
            q: params.q.clone(),
        };
    };
    SnapshotQuery {
        node: params.node.clone(),
        network: if params.network.trim().is_empty() {
            node.network.to_string()
        } else {
            params.network.clone()
        },
        runtime: if params.runtime.trim().is_empty() {
            node.node_type.to_string()
        } else {
            params.runtime.clone()
        },
        verified: params.verified.clone(),
        cached: params.cached.clone(),
        q: params.q.clone(),
    }
}

/// An unparseable narrowing is simply no narrowing: the page should still show
/// the inventory rather than refuse to render.
fn snapshot_filter(params: &SnapshotQuery) -> SnapshotFilter {
    SnapshotFilter::new(
        params.network.trim().parse().ok(),
        params.runtime.trim().parse().ok(),
        tri_state(&params.verified),
        tri_state(&params.cached),
        params.q.trim(),
    )
}

fn tri_state(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" => Some(true),
        "no" | "false" => Some(false),
        _ => None,
    }
}

fn render_body(
    all: &[FastSyncSnapshot],
    visible: &[FastSyncSnapshot],
    nodes: &[NodeConfig],
    params: &SnapshotQuery,
    focused_node: Option<&NodeConfig>,
    refused: Option<(&SnapshotDraft, &FieldErrors)>,
    catalog: Option<(&SnapshotCatalogDraft, &SnapshotCatalogOutcome)>,
) -> String {
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Fast-sync archives", "")]);
    let head = html::page_head(
        "Fast-sync archives",
        "Point-in-time block archive checkpoints, SHA-256 integrity verification, and node fast-sync application.",
        r#"<a class="btn" href="/config">Configuration</a> <a class="btn primary" href="/nodes">Nodes</a>"#,
    );
    let node_banner = focused_node.map_or_else(String::new, |node| {
        format!(
            r#"<div class="notice info" style="margin-bottom: 12px;">Showing snapshots compatible with <strong>{}</strong> ({} / {}) — <a href="/nodes/{}">Back to node</a> · <a href="/snapshots">Show all snapshots</a></div>"#,
            html::escape(&node.name),
            html::escape(&node.node_type.to_string()),
            html::escape(&node.network.to_string()),
            html::urlencoding_lite(&node.id),
        )
    });
    let hidden_node: Vec<(&str, &str)> = if params.node.trim().is_empty() {
        Vec::new()
    } else {
        vec![("node", params.node.trim())]
    };
    format!(
        r#"{breadcrumb}
{head}
{tiles}
{register}
{catalog}
{node_banner}
{filters}
<h2>Snapshot inventory</h2>
{table}"#,
        breadcrumb = breadcrumb,
        head = head,
        node_banner = node_banner,
        tiles = html::cards(&[
            ("Known Snapshots", all.len().to_string()),
            (
                "Cached on Disk",
                count(all, |snapshot| snapshot.cached_path.is_some())
            ),
            (
                "Verified (SHA-256)",
                count(all, |snapshot| snapshot.verified_sha256.is_some()),
            ),
            ("Matching", visible.len().to_string()),
        ]),
        register = register_form(refused),
        catalog = catalog_panel(catalog, all, focused_node),
        filters = html::typed_filter_form(
            "/snapshots",
            &hidden_node,
            &[
                html::FilterControl::Select {
                    label: "Network",
                    name: "network",
                    selected: &params.network,
                    options: &[
                        ("", "All networks"),
                        ("mainnet", "mainnet"),
                        ("testnet", "testnet"),
                        ("private", "private"),
                    ],
                },
                html::FilterControl::Select {
                    label: "Runtime",
                    name: "runtime",
                    selected: &params.runtime,
                    options: &[
                        ("", "All runtimes"),
                        ("neo-cli", "neo-cli"),
                        ("neo-go", "neo-go"),
                        ("neo-rs", "neo-rs"),
                        ("neox-geth", "neox-geth"),
                        ("neox-rs", "neox-rs"),
                    ],
                },
                html::FilterControl::Select {
                    label: "Verification",
                    name: "verified",
                    selected: &params.verified,
                    options: &[
                        ("", "Any verification"),
                        ("yes", "Verified"),
                        ("no", "Not verified")
                    ],
                },
                html::FilterControl::Select {
                    label: "Cache",
                    name: "cached",
                    selected: &params.cached,
                    options: &[
                        ("", "Any cache state"),
                        ("yes", "Cached"),
                        ("no", "Not cached")
                    ],
                },
                html::FilterControl::Search {
                    label: "Search",
                    name: "q",
                    value: &params.q,
                    placeholder: "Snapshot, source, or checksum",
                },
            ],
        ),
        table = snapshot_table(visible, all, nodes),
    )
}

fn count(snapshots: &[FastSyncSnapshot], wanted: impl Fn(&FastSyncSnapshot) -> bool) -> String {
    snapshots
        .iter()
        .filter(|snapshot| wanted(snapshot))
        .count()
        .to_string()
}

fn snapshot_table(
    snapshots: &[FastSyncSnapshot],
    all: &[FastSyncSnapshot],
    nodes: &[NodeConfig],
) -> String {
    if snapshots.is_empty() {
        if all.is_empty() {
            return html::empty_state(
                "No snapshots registered",
                "No fast-sync snapshot is registered in this workspace. Register one to attach it to \
                 a compatible instance.",
                "",
            );
        }
        // A filtered view that matches nothing is not an empty inventory.
        return html::empty_state(
            "No snapshot matches these filters",
            "Fast-sync snapshots are registered in this workspace, but none match the filters \
             above. Clear the filters to see them.",
            r#"<a class="btn" href="/snapshots">Clear the filters</a>"#,
        );
    }
    let rows = snapshots
        .iter()
        .map(|snapshot| {
            // Find nodes that can use this snapshot (matching both runtime and network)
            let compatible_nodes: Vec<&NodeConfig> = nodes
                .iter()
                .filter(|node| {
                    node.node_type == snapshot.node_type && node.network == snapshot.network
                })
                .collect();

            // A record that says "cached" is a row in a table, and the path
            // it names can be gone, be something that is not a regular file,
            // or be unreadable for another reason. Offering Apply on any of
            // those sends the operator to a page that fails after they have
            // read it, so the row says which of them it found.
            let cached_state = snapshot_cached_file_state(snapshot);

            // Build apply controls for compatible nodes
            let apply_actions = if compatible_nodes.is_empty() {
                "<span class='badge badge-muted'>No compatible nodes</span>".to_string()
            } else if crate::snapshots::snapshot_apply_mode(snapshot)
                == crate::snapshots::SnapshotImportMode::RawFile
            {
                format!(
                    "<span class='muted'>{}</span>",
                    html::escape(&unapplicable_reason(snapshot))
                )
            } else if let Some(note) = cached_file_inventory_note(&cached_state) {
                format!("<span class='muted'>{}</span>", html::escape(&note))
            } else if snapshot.verified_sha256.is_some() && snapshot.cached_path.is_some() {
                let buttons: Vec<String> = compatible_nodes
                    .iter()
                    .map(|node| {
                        if !crate::snapshots::node_data_dir_is_known(node) {
                            return format!(
                                "<span class='muted'>{} — its arguments carry a config file NeoNexus did not write, so where it keeps chain data is unknown</span>",
                                html::escape(&node.name)
                            );
                        }
                        // The apply refuses a running node, so the row says so
                        // rather than offering a control that cannot work.
                        if node.status.is_active() || node.pid.is_some() {
                            return format!(
                                "<span class='muted'>{} is running — stop it before applying a snapshot</span>",
                                html::escape(&node.name)
                            );
                        }
                        format!(
                            "<a class='btn btn-sm' href='/snapshots/{}/apply/{}'>Apply to {}</a>",
                            html::urlencoding_lite(&snapshot.id),
                            html::urlencoding_lite(&node.id),
                            // Visible text, not a URL: percent-encoding it
                            // rendered a node named "node 01" as "node%2001".
                            html::escape(&node.name)
                        )
                    })
                    .collect();
                format!("<div class='actions'>{}</div>", buttons.join(" "))
            } else {
                "<span class='badge badge-warning'>Not ready</span>".to_string()
            };

            html::row(&[
                html::cell(&snapshot.label),
                html::cell(&snapshot.network.to_string()),
                html::cell(&snapshot.node_type.to_string()),
                html::cell(&snapshot.source_path.display().to_string()),
                html::cell(snapshot.source_url.as_deref().unwrap_or("local only")),
                html::cell(stage(snapshot)),
                html::cell(
                    &snapshot
                        .expected_sha256
                        .chars()
                        .take(12)
                        .collect::<String>(),
                ),
                html::cell(
                    &snapshot
                        .verified_sha256
                        .as_deref()
                        .map_or("—".to_string(), |hash| {
                            hash.chars().take(12).collect::<String>()
                        }),
                ),
                html::cell(&snapshot.bytes.map_or("—".to_string(), format_bytes)),
                html::raw_cell(&format!(
                    "{}{}{}",
                    lifecycle_actions(snapshot, &cached_state),
                    apply_actions,
                    remove_link(snapshot)
                )),
            ])
        })
        .collect::<Vec<_>>();
    html::table(
        &[
            "Label",
            "Network",
            "Runtime",
            "Source path",
            "Download",
            "Stage",
            "Expected",
            "Verified",
            "Size",
            "Actions",
        ],
        &rows,
    )
}

/// The most advanced stage a snapshot has reached. Order matters: a cached file
/// that has not been hashed is not the same as one that has.
fn stage(snapshot: &FastSyncSnapshot) -> &'static str {
    if snapshot.verified_sha256.is_some() {
        "verified"
    } else if snapshot.cached_path.is_some() {
        "cached"
    } else if snapshot.source_url.is_some() {
        "downloadable"
    } else {
        "declared"
    }
}

/// The stage-advancing controls for one row, shown only where they can do
/// something: a download needs an HTTPS source and an empty cache; a local cache
/// needs a source file and an empty cache; a verify needs a cached file whose
/// hash has not been recorded yet. This mirrors the readiness `stage()` reports.
///
/// A record whose cached path is missing is an empty cache on disk even though
/// the row still names a cache path: that is the state the row tells the
/// operator to cache again from, so the control that does it has to be here.
fn lifecycle_actions(snapshot: &FastSyncSnapshot, cached_state: &CachedFileState) -> String {
    let cached = snapshot.cached_path.is_some();
    let verified = snapshot.verified_sha256.is_some();
    let has_source_path = !snapshot.source_path.as_os_str().is_empty();
    let cache_empty = !cached || matches!(cached_state, CachedFileState::Missing);

    let mut buttons: Vec<String> = Vec::new();
    if snapshot.source_url.is_some() && cache_empty {
        buttons.push(lifecycle_button(&snapshot.id, "download", "Download"));
    }
    if has_source_path && cache_empty {
        buttons.push(lifecycle_button(&snapshot.id, "cache", "Cache"));
    }
    // Caching records the digest it computed on the way in, so a cached
    // snapshot is already verified and the control below never appeared in the
    // ordinary flow. It is still the only way to find out that the cached file
    // has since been truncated or replaced, so it stays available — and it now
    // hashes the file an apply would read rather than the source it came from.
    if cached || has_source_path {
        let label = if verified { "Re-verify" } else { "Verify" };
        buttons.push(lifecycle_button(&snapshot.id, "verify", label));
    }
    if buttons.is_empty() {
        return String::new();
    }
    format!("<div class='actions'>{}</div>", buttons.join(" "))
}

/// One stage-advancing button, styled like the apply buttons on the same row.
fn lifecycle_button(snapshot_id: &str, action: &str, label: &str) -> String {
    format!(
        "<form method='POST' action='/snapshots/{}/{action}' style='display:inline'>
            <button type='submit' class='btn btn-sm'>{label}</button>
        </form>",
        html::urlencoding_lite(snapshot_id),
    )
}

/// The way to forget a snapshot the workspace no longer wants.
///
/// A registered manifest whose source is gone, or whose digest was entered
/// wrong, stayed in the inventory for the life of the database: there was no
/// control to remove it. The link opens a confirmation page rather than
/// acting on the click.
fn remove_link(snapshot: &FastSyncSnapshot) -> String {
    format!(
        "<div class='actions'><a class='btn btn-sm' href='/snapshots/{}/remove'>Remove</a></div>",
        html::urlencoding_lite(&snapshot.id)
    )
}

/// Why this snapshot cannot be applied to a node, in words that match what was
/// actually checked.
///
/// The name alone used to decide this, and every name it can fall back to is
/// one NeoNexus had a hand in writing — the cache file is named after the
/// source, and a download whose URL carries no file name is given one. So the
/// sentence asserted a fact about the file's content that nothing had read.
/// What the filesystem says about the archive a snapshot record points at.
///
/// A record that says "cached" only names a path. Whether that path is a
/// regular file, is gone, holds something else, or cannot be inspected at all
/// are different answers, and folding the last two into "no longer on disk"
/// sends the operator looking for a missing file that is sitting where the
/// record says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedFileState {
    /// The record carries no cached path at all.
    NoPath,
    /// The path names a regular file.
    File,
    /// The path does not exist.
    Missing,
    /// The path exists and is not a regular file (a directory, for one).
    NotAFile,
    /// The path could not be inspected for a reason other than absence.
    Unreadable(String),
}

/// Classify the result of inspecting a snapshot's cached path.
///
/// Takes the metadata result rather than a path so every branch — including an
/// error other than NotFound, which a test cannot reliably produce on every
/// platform — is reachable in a unit test.
fn cached_file_state(metadata: Option<std::io::Result<std::fs::Metadata>>) -> CachedFileState {
    match metadata {
        None => CachedFileState::NoPath,
        Some(Ok(metadata)) if metadata.is_file() => CachedFileState::File,
        Some(Ok(_)) => CachedFileState::NotAFile,
        Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            CachedFileState::Missing
        }
        Some(Err(error)) => CachedFileState::Unreadable(error.to_string()),
    }
}

fn snapshot_cached_file_state(snapshot: &FastSyncSnapshot) -> CachedFileState {
    cached_file_state(snapshot.cached_path.as_deref().map(std::fs::metadata))
}

/// The inventory row's sentence for a cached path that cannot be applied as it
/// stands, or None when the path is a regular file or absent from the record.
fn cached_file_inventory_note(state: &CachedFileState) -> Option<String> {
    match state {
        CachedFileState::Missing => Some(
            "The cached file is no longer on disk — cache the snapshot again before applying it"
                .to_string(),
        ),
        CachedFileState::NotAFile => Some(
            "The cached path exists but is not a regular file, so there is no archive to apply — \
             remove whatever is at that path, then download or cache the snapshot again"
                .to_string(),
        ),
        CachedFileState::Unreadable(error) => Some(format!(
            "The cached file could not be read ({error}), so the snapshot cannot be applied until \
             its path can be read"
        )),
        CachedFileState::NoPath | CachedFileState::File => None,
    }
}

/// The confirmation page's refusal for a cached path that cannot be applied as
/// it stands. Absence keeps its own sentence; the other states say what was
/// actually found instead of calling the file gone.
fn cached_file_refusal(state: &CachedFileState) -> Option<String> {
    match state {
        CachedFileState::Missing => Some(
            "The cached file is no longer on disk. Cache the snapshot again first.".to_string(),
        ),
        CachedFileState::NotAFile => Some(
            "The cached path exists but is not a regular file, so there is no archive to apply. \
             Remove whatever is at that path, then download or cache the snapshot again."
                .to_string(),
        ),
        CachedFileState::Unreadable(error) => Some(format!(
            "The cached file could not be read ({error}), so NeoNexus cannot tell whether it is \
             there or apply it."
        )),
        CachedFileState::NoPath | CachedFileState::File => None,
    }
}

fn unapplicable_reason(snapshot: &FastSyncSnapshot) -> String {
    match snapshot_cached_file_state(snapshot) {
        CachedFileState::File => {
            "The cached file does not begin with a tar, tar.gz or zip signature and its name does not \
             identify one, so NeoNexus cannot apply it to a node."
                .to_string()
        }
        CachedFileState::NotAFile => {
            "The cached path exists but is not a regular file, and its name does not identify a \
             .tar, .tar.gz or .zip archive of the node's data directory, so NeoNexus cannot \
             apply it to a node."
                .to_string()
        }
        CachedFileState::Unreadable(error) => format!(
            "The cached file could not be read ({error}), and its name does not identify a .tar, \
             .tar.gz or .zip archive of the node's data directory, so NeoNexus cannot apply it \
             to a node."
        ),
        CachedFileState::NoPath | CachedFileState::Missing => {
            "There is no cached file to read, and the name does not identify a .tar, .tar.gz or .zip \
             archive of the node's data directory, so NeoNexus cannot apply it to a node."
                .to_string()
        }
    }
}

/// The page an apply is confirmed on.
///
/// Applying a fast-sync archive writes into a node's chain data directory and
/// cannot be undone, and the control that did it was a form on a table row: one
/// click, nothing to read, no way back. This page says what will be written,
/// where, and what is there now; the POST that follows it is what writes.
pub async fn apply_confirmation(
    State(state): State<WebState>,
    Path((snapshot_id, node_id)): Path<(String, String)>,
) -> Response {
    let page = |body: String| {
        Html(html::layout(
            "Apply snapshot",
            "snapshots",
            html::Flash::default(),
            &body,
        ))
        .into_response()
    };
    let snapshot = match state.workspace.list_fast_sync_snapshots() {
        Ok(snapshots) => snapshots.into_iter().find(|s| s.id == snapshot_id),
        Err(error) => return page(html::note(&format!("failed to load snapshots: {error}"))),
    };
    let Some(snapshot) = snapshot else {
        return page(html::note(&format!("snapshot {snapshot_id} was not found")));
    };
    let node = match state.workspace.list_nodes() {
        Ok(nodes) => nodes.into_iter().find(|n| n.id == node_id),
        Err(error) => return page(html::note(&format!("failed to load nodes: {error}"))),
    };
    let Some(node) = node else {
        return page(html::note(&format!("node {node_id} was not found")));
    };

    let workspace_dir =
        match crate::types::node_workspace_path(state.workspace_child_dir("nodes"), &node.id) {
            Ok(directory) => directory,
            Err(error) => {
                return page(html::note(&format!(
                    "the node's workspace directory could not be resolved: {error}"
                )))
            }
        };
    let data_dir = crate::snapshots::resolve_node_data_dir(&node, &workspace_dir);
    // Only NotFound says the directory is absent. A permission refusal or a
    // path that is not a directory used to be folded into the same sentence,
    // which is the one on this page that says writing there is safe.
    let present = match std::fs::read_dir(&data_dir) {
        Ok(entries) => Ok(Some(entries.count())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };

    let mode = crate::snapshots::snapshot_apply_mode(&snapshot);
    let cached_state = snapshot_cached_file_state(&snapshot);
    let refusal = if node.status.is_active() || node.pid.is_some() {
        Some(format!(
            "{} is running. Stop it first: a node reading its chain data directory cannot have it \
             rewritten underneath it.",
            node.name
        ))
    } else if !crate::snapshots::node_data_dir_is_known(&node) {
        Some(format!(
            "{} runs on a config file NeoNexus did not write, so the directory it keeps its chain \
             data in is unknown.",
            node.name
        ))
    } else if mode == crate::snapshots::SnapshotImportMode::RawFile {
        Some(unapplicable_reason(&snapshot))
    } else if let Some(reason) = cached_file_refusal(&cached_state) {
        Some(reason)
    } else if snapshot.verified_sha256.is_none() || snapshot.cached_path.is_none() {
        Some("This snapshot is not cached and hash-verified yet.".to_string())
    } else if snapshot.network != node.network || snapshot.node_type != node.node_type {
        Some(format!(
            "This snapshot is for {} on {}, and {} is {} on {}.",
            snapshot.node_type, snapshot.network, node.name, node.node_type, node.network
        ))
    } else {
        None
    };

    let action = format!(
        "/snapshots/{}/apply/{}",
        html::urlencoding_lite(&snapshot.id),
        html::urlencoding_lite(&node.id)
    );
    let control = match &refusal {
        Some(reason) => html::notice("warn", reason),
        None => format!(
            r#"<form method="post" action="{action}">
<button type="submit">Apply this snapshot</button>
</form>
<p><a href="/snapshots">Cancel</a></p>"#,
            action = action,
        ),
    };
    let digest = snapshot.verified_sha256.as_deref().map_or_else(
        || "not verified".to_string(),
        |hash| hash.chars().take(12).collect::<String>(),
    );
    let size = snapshot
        .bytes
        .map_or_else(|| "size not recorded".to_string(), format_bytes);
    let there = match present {
        Ok(Some(count)) => format!("it holds {count} entries now"),
        Ok(None) => "it does not exist yet, and the apply creates it".to_string(),
        Err(error) => format!(
            "it could not be read ({error}), so this page cannot say whether it exists or what it holds"
        ),
    };

    page(format!(
        r#"<h2>Apply snapshot to {node}</h2>
<p class="muted">This writes the archive into the node's chain data directory. It cannot be undone, and NeoNexus keeps no copy of what that directory held before.</p>
<ul>
<li><strong>Snapshot</strong>: {label} ({runtime} on {network})</li>
<li><strong>Archive</strong>: {mode}, {size}, sha256 {digest}</li>
<li><strong>Directory</strong>: <code>{directory}</code> — {there}</li>
</ul>
{control}"#,
        node = html::escape(&node.name),
        label = html::escape(&snapshot.label),
        runtime = html::escape(&snapshot.node_type.to_string()),
        network = html::escape(&snapshot.network.to_string()),
        mode = html::escape(mode.label()),
        size = html::escape(&size),
        digest = html::escape(&digest),
        directory = html::escape(&data_dir.display().to_string()),
        there = html::escape(&there),
        control = control,
    ))
}

/// The page a snapshot removal is confirmed on.
///
/// Removing the record is not deleting an archive: the source file and any
/// cached copy stay on disk, because the workspace does not own files a
/// manifest only named. Saying that on the page is the difference between an
/// operator freeing a stale inventory row and believing they erased tens of
/// gigabytes.
pub async fn remove_confirmation(
    State(state): State<WebState>,
    Path(snapshot_id): Path<String>,
) -> Response {
    let page = |body: String| {
        Html(html::layout(
            "Remove snapshot",
            "snapshots",
            html::Flash::default(),
            &body,
        ))
        .into_response()
    };
    let snapshot = match state.workspace.list_fast_sync_snapshots() {
        Ok(snapshots) => snapshots.into_iter().find(|s| s.id == snapshot_id),
        Err(error) => return page(html::note(&format!("failed to load snapshots: {error}"))),
    };
    let Some(snapshot) = snapshot else {
        return page(html::note(&format!("snapshot {snapshot_id} was not found")));
    };
    let action = format!("/snapshots/{}/remove", html::urlencoding_lite(&snapshot.id));
    let cached = snapshot.cached_path.as_ref().map_or_else(
        || "No cached copy is recorded for it.".to_string(),
        |path| format!("Its cached copy at {} stays on disk.", path.display()),
    );
    let source = if snapshot.source_path.as_os_str().is_empty() {
        String::new()
    } else {
        format!(
            " Its source path {} is untouched.",
            snapshot.source_path.display()
        )
    };
    page(format!(
        r#"<h2>Remove snapshot {label}?</h2>
<p class="muted">This forgets the workspace record of the snapshot. It removes nothing from disk, and a node's chain data is not changed.</p>
<p>{cached}{source}</p>
<form method="post" action="{action}">
<button class="danger" type="submit">Remove snapshot</button>
<a class="btn" href="/snapshots">Cancel</a>
</form>"#,
        label = html::escape(&snapshot.label),
        cached = html::escape(&cached),
        source = html::escape(&source),
        action = action,
    ))
}

/// The browser entry point for registering a snapshot manifest. It posts to
/// `snapshot_ops::save_snapshot`, which stores the snapshot and journals it as
/// saved. A source path or an HTTPS URL is required, along with the checksum.
///
/// Every control asks [`SnapshotDraft`] for its own value by the same field
/// constant it hands the browser as `name`, so a value cannot be drawn under
/// another field's label.
fn register_form(refused: Option<(&SnapshotDraft, &FieldErrors)>) -> String {
    let (values, errors) = match refused {
        Some((values, errors)) => (Some(values), Some(errors)),
        None => (None, None),
    };
    let value = |field: &str| values.map_or("", |draft| draft.value(field));
    let error = |field: &str| errors.and_then(|errors| form_state::error_for(errors, field));
    // A first visit shows the common answer rather than an empty select; a
    // redraw shows what was posted, because that is what has to be corrected.
    let network_default = Network::Mainnet.to_string();
    let runtime_default = NodeType::ALL[0].to_string();
    let network = match values {
        Some(draft) => draft.value(snapshot_form::NETWORK),
        None => network_default.as_str(),
    };
    let runtime = match values {
        Some(draft) => draft.value(snapshot_form::NODE_TYPE),
        None => runtime_default.as_str(),
    };
    let summary = match errors {
        Some(errors) if !errors.is_empty() => format!(
            "{}{}",
            form_state::banner(errors),
            html::note(
                "Nothing was saved. The inventory above is still what this workspace holds; \
                 what is in the form is what you typed and what it would not accept."
            ),
        ),
        _ => String::new(),
    };
    format!(
        r#"<h2>Register snapshot</h2>
<p class="muted">Record a fast-sync archive so it can be downloaded, cached, hash-verified and applied. Give it a source path or an HTTPS URL, and the expected SHA-256.</p>
{summary}
<form class="filters" method="post" action="/snapshots/save">
{id}
{label}
{network}
{runtime}
{source_path}
{source_url}
{file_name}
{max_bytes}
{sha256}
<button type="submit">Save snapshot</button>
</form>"#,
        summary = summary,
        id = html::TextField {
            label: "Snapshot id",
            name: snapshot_form::ID,
            value: value(snapshot_form::ID),
            required: true,
            error: error(snapshot_form::ID),
            ..html::TextField::default()
        }
        .render(),
        label = html::TextField {
            label: "Label",
            name: snapshot_form::LABEL,
            value: value(snapshot_form::LABEL),
            required: true,
            error: error(snapshot_form::LABEL),
            ..html::TextField::default()
        }
        .render(),
        // Both are closed sets the save handler parses and rejects on a typo,
        // so they are chosen rather than typed. The node editor has always
        // offered them this way; this form asked the operator to remember the
        // exact spelling and told them afterwards when it was wrong.
        network = html::ChoiceField {
            label: "Network",
            name: snapshot_form::NETWORK,
            options: &Network::ALL
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            selected: network,
            error: error(snapshot_form::NETWORK),
            ..html::ChoiceField::default()
        }
        .render(),
        runtime = html::ChoiceField {
            label: "Runtime",
            name: snapshot_form::NODE_TYPE,
            options: &NodeType::ALL
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            selected: runtime,
            error: error(snapshot_form::NODE_TYPE),
            ..html::ChoiceField::default()
        }
        .render(),
        source_path = html::TextField {
            label: "Source path",
            name: snapshot_form::SOURCE_PATH,
            value: value(snapshot_form::SOURCE_PATH),
            placeholder: Some("/path/to/snapshot.acc"),
            monospace: true,
            error: error(snapshot_form::SOURCE_PATH),
            ..html::TextField::default()
        }
        .render(),
        source_url = html::TextField {
            label: "Source URL",
            name: snapshot_form::SOURCE_URL,
            value: value(snapshot_form::SOURCE_URL),
            placeholder: Some("https://…"),
            monospace: true,
            error: error(snapshot_form::SOURCE_URL),
            ..html::TextField::default()
        }
        .render(),
        file_name = html::TextField {
            label: "Download file name",
            name: snapshot_form::DOWNLOAD_FILE_NAME,
            value: value(snapshot_form::DOWNLOAD_FILE_NAME),
            error: error(snapshot_form::DOWNLOAD_FILE_NAME),
            ..html::TextField::default()
        }
        .render(),
        max_bytes = html::TextField {
            label: "Download size limit (bytes)",
            name: snapshot_form::DOWNLOAD_MAX_BYTES,
            value: value(snapshot_form::DOWNLOAD_MAX_BYTES),
            placeholder: Some("optional"),
            // A limit of zero would refuse every download, so the domain
            // rejects it outright. The field stays optional: blank means the
            // default limit.
            input_type: html::TextInputType::Number,
            min: Some("1"),
            step: Some("1"),
            error: error(snapshot_form::DOWNLOAD_MAX_BYTES),
            ..html::TextField::default()
        }
        .render(),
        sha256 = html::TextField {
            label: "Expected SHA-256",
            name: snapshot_form::EXPECTED_SHA256,
            value: value(snapshot_form::EXPECTED_SHA256),
            monospace: true,
            full_width: true,
            // Exactly 64 hexadecimal characters, lower or upper case. The
            // domain lowercases before checking, so both are accepted.
            pattern: Some("[0-9a-fA-F]{64}"),
            maxlength: Some("64"),
            error: error(snapshot_form::EXPECTED_SHA256),
            ..html::TextField::default()
        }
        .render(),
    )
}

/// The catalogue browse form, and whatever the last attempt returned.
///
/// The catalogue loader, its signature check and the compatibility filter all
/// existed and were tested, with no surface to reach them: registering a
/// published snapshot meant typing nine fields, including a 64-character digest
/// someone else had already published.
fn catalog_panel(
    catalog: Option<(&SnapshotCatalogDraft, &SnapshotCatalogOutcome)>,
    registered: &[FastSyncSnapshot],
    focused_node: Option<&NodeConfig>,
) -> String {
    let value =
        |pick: fn(&SnapshotCatalogDraft) -> &str| catalog.map_or("", |(draft, _)| pick(draft));
    let open = if catalog.is_some() { " open" } else { "" };
    let hidden_node = focused_node.map_or_else(String::new, |node| {
        format!(
            r#"<input type="hidden" name="node" value="{}">"#,
            html::escape(&node.id)
        )
    });
    let result = match catalog {
        None => String::new(),
        Some((_, Err(message))) => {
            html::notice("warn", &format!("This catalogue was not loaded: {message}"))
        }
        Some((_, Ok(load))) => catalog_result(load, registered, focused_node),
    };
    format!(
        r#"<details{open} style="margin-top: 16px;">
    <summary style="cursor: pointer; font-size: 12px; color: var(--muted);">Browse a snapshot catalogue</summary>
    <div class="panel" style="margin-top: 10px; padding: 14px;">
        <p class="muted" style="font-size: 12px; margin-top: 0;">A catalogue is a JSON list of downloadable snapshots published by someone else. Loading one reads it and lists what it offers; nothing is registered until you press Register on an entry. A catalogue fetched over HTTPS has to come with a detached Ed25519 signature and the matching public key; a file on this host does not need one.</p>
        <form class="filters" method="post" action="/snapshots/catalog">
            {hidden_node}
            <label class="field"><span>Catalogue source</span><input class="mono" name="source" value="{source}" placeholder="/srv/snapshot-catalog.json or https://…"></label>
            <label class="field"><span>Detached signature (optional)</span><input class="mono" name="signature_source" value="{signature_source}"></label>
            <label class="field"><span>Ed25519 public key (base64, optional)</span><input class="mono" name="ed25519_public_key" value="{public_key}"></label>
            <label class="field"><span>Size limit (bytes)</span><input class="mono" name="max_bytes" value="{max_bytes}" placeholder="optional"></label>
            <button type="submit">Browse catalogue</button>{pending}
        </form>
        {result}
    </div>
</details>"#,
        open = open,
        hidden_node = hidden_node,
        source = html::escape(value(|draft| &draft.source)),
        signature_source = html::escape(value(|draft| &draft.signature_source)),
        public_key = html::escape(value(|draft| &draft.ed25519_public_key)),
        max_bytes = html::escape(value(|draft| &draft.max_bytes)),
        pending = html::pending_marker("Loading…"),
        result = result,
    )
}

/// What one loaded catalogue offers, narrowed to the focused node when there is
/// one. This is the compatibility filter's first caller.
fn catalog_result(
    load: &crate::snapshots::SnapshotCatalogLoad,
    registered: &[FastSyncSnapshot],
    focused_node: Option<&NodeConfig>,
) -> String {
    let entries: Vec<&crate::snapshots::FastSyncSnapshotCatalogEntry> = match focused_node {
        Some(node) => load
            .catalog
            .compatible_entries(node.network, node.node_type),
        None => load.catalog.snapshots.iter().collect(),
    };
    let signature = match load.signature_verified {
        Some(true) => "the detached signature verified against the public key you supplied",
        Some(false) => "the detached signature did not verify",
        None => "no signature was checked",
    };
    let scope = focused_node.map_or_else(
        || format!("{} entries in this catalogue", load.catalog.snapshots.len()),
        |node| {
            format!(
                "{} of {} entries match {} ({} / {})",
                entries.len(),
                load.catalog.snapshots.len(),
                node.name,
                node.node_type,
                node.network
            )
        },
    );
    let summary = format!(
        "{scope} · {} read from {} · {signature}",
        format_bytes(load.bytes),
        load.source
    );
    if entries.is_empty() {
        return format!(
            "{}{}",
            html::note(&summary),
            html::note("No entry in this catalogue matches that node.")
        );
    }
    let rows = entries
        .iter()
        .map(|entry| {
            let action = if registered.iter().any(|snapshot| snapshot.id == entry.id) {
                r#"<span class="muted">already registered</span>"#.to_string()
            } else {
                register_entry_form(entry)
            };
            html::row(&[
                html::cell(&entry.label),
                html::cell(&entry.network.to_string()),
                html::cell(&entry.node_type.to_string()),
                html::cell(&entry.file_name),
                html::cell(&entry.expected_sha256.chars().take(12).collect::<String>()),
                html::cell(&format_bytes(entry.max_bytes)),
                html::raw_cell(&action),
            ])
        })
        .collect::<Vec<_>>();
    format!(
        "{}{}",
        html::note(&summary),
        html::table(
            &[
                "Label",
                "Network",
                "Runtime",
                "File",
                "Expected SHA-256",
                "Size limit",
                "Action"
            ],
            &rows,
        ),
    )
}

/// One entry's Register button: the same nine fields the register form posts,
/// filled from the catalogue rather than typed. The field names come from
/// `snapshot_form`, so this form cannot drift from the handler that reads it.
fn register_entry_form(entry: &crate::snapshots::FastSyncSnapshotCatalogEntry) -> String {
    format!(
        r#"<form method="post" action="/snapshots/save" style="display:inline">
<input type="hidden" name="{id_field}" value="{id}">
<input type="hidden" name="{label_field}" value="{label}">
<input type="hidden" name="{network_field}" value="{network}">
<input type="hidden" name="{node_type_field}" value="{node_type}">
<input type="hidden" name="{url_field}" value="{url}">
<input type="hidden" name="{file_field}" value="{file_name}">
<input type="hidden" name="{max_field}" value="{max_bytes}">
<input type="hidden" name="{sha_field}" value="{sha256}">
<button type="submit" class="btn btn-sm">Register</button>
</form>"#,
        id_field = snapshot_form::ID,
        label_field = snapshot_form::LABEL,
        network_field = snapshot_form::NETWORK,
        node_type_field = snapshot_form::NODE_TYPE,
        url_field = snapshot_form::SOURCE_URL,
        file_field = snapshot_form::DOWNLOAD_FILE_NAME,
        max_field = snapshot_form::DOWNLOAD_MAX_BYTES,
        sha_field = snapshot_form::EXPECTED_SHA256,
        id = html::escape(&entry.id),
        label = html::escape(&entry.label),
        network = html::escape(&entry.network.to_string()),
        node_type = html::escape(&entry.node_type.to_string()),
        url = html::escape(&entry.url),
        file_name = html::escape(&entry.file_name),
        max_bytes = entry.max_bytes,
        sha256 = html::escape(&entry.expected_sha256),
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/web/snapshots/tests.rs"]
mod tests;
