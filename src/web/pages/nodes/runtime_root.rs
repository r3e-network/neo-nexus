//! Confirmation page for placing a neo-cli runtime tree inside a node's
//! working directory.

use axum::{
    extract::{Path, State},
    response::{Html, IntoResponse, Response},
};

use crate::{
    core::node_signer::NeoCliRuntimeRootPlan,
    types::node_workspace_path,
    web::{html, WebState},
};

/// Show what a per-node runtime copy would create, where it would come from,
/// and what blocks it, before offering the POST that performs it.
pub async fn prepare_runtime_root(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
) -> Response {
    let page = |body: String| {
        Html(html::layout(
            "Prepare per-node runtime",
            "nodes",
            html::Flash::default(),
            &body,
        ))
        .into_response()
    };
    let fleet = match state.workspace.list_nodes() {
        Ok(fleet) => fleet,
        Err(error) => {
            return page(html::note(&format!(
                "failed to load the node fleet: {error}"
            )))
        }
    };
    let Some(node) = fleet.into_iter().find(|node| node.id == node_id) else {
        return page(html::note(&format!("node {node_id} was not found")));
    };
    let role = match state.workspace.load_node_role(&node.id) {
        Ok(role) => role,
        Err(error) => {
            return page(html::note(&format!(
                "the node duty could not be read: {error}"
            )))
        }
    };
    let working_dir = match node_workspace_path(state.workspace_child_dir("nodes"), &node.id) {
        Ok(directory) => directory,
        Err(error) => {
            return page(html::note(&format!(
                "the node working directory could not be resolved: {error}"
            )))
        }
    };
    let encoded_id = html::urlencoding_lite(&node.id);
    let back = format!("/nodes/{encoded_id}?tab=tab-security");
    let mut body = format!(
        r#"<h2>Prepare a per-node neo-cli runtime for {name}?</h2>
<p class="muted">A neo-cli signing node loads its plugin assemblies from beside its binary, while NeoNexus writes its isolated plugin configuration in the node's own working directory. This copies the runtime tree beside the current binary into that directory and then points the node at the copy.</p>"#,
        name = html::escape(&node.name),
    );
    let running = node.status.is_active() || node.pid.is_some();
    if running {
        body.push_str(&super::stop_first(
            &node,
            "Stop the node before preparing its per-node runtime: its binary path and working directory can only change while the process is stopped.",
        ));
    }
    match NeoCliRuntimeRootPlan::inspect(&node, role, &working_dir) {
        Err(error) => {
            body.push_str(&html::note(&format!(
                "This node cannot prepare a per-node runtime: {error}"
            )));
            body.push_str(&format!(
                r#"<p><a class="btn" href="{back}">Back to node</a></p>"#
            ));
        }
        Ok(plan) => {
            let source = plan.source_root().display().to_string();
            let destination = plan.working_dir().display().to_string();
            let binary = plan.target_binary().display().to_string();
            let copy = format!(
                "{} files, {} bytes ({} identical files already present, {} existing non-runtime files kept untouched)",
                plan.copies, plan.copy_bytes, plan.identical, plan.preserved
            );
            let plugin = format!(
                "Plugins/{0}/{0}.dll is present in the source runtime",
                plan.plugin()
            );
            let rows = vec![
                html::row(&[html::cell("Source runtime root"), html::cell(&source)]),
                html::row(&[
                    html::cell("Node working directory"),
                    html::cell(&destination),
                ]),
                html::row(&[html::cell("Binary after the copy"), html::cell(&binary)]),
                html::row(&[html::cell("Files copied"), html::cell(&copy)]),
                html::row(&[html::cell("Required plugin assembly"), html::cell(&plugin)]),
            ];
            body.push_str(&html::table(&["Item", "Value"], &rows));
            body.push_str(
                r#"<p class="muted">The shared runtime is neither changed nor deleted. Existing runtime files with different contents are refused rather than overwritten, and existing configuration files are left untouched. The node's binary path is updated only after the copy completes.</p>"#,
            );
            if running {
                body.push_str(&format!(
                    r#"<p><a class="btn" href="{back}">Back to node</a></p>"#
                ));
            } else {
                let action = format!("/nodes/{encoded_id}/runtime-root");
                body.push_str(&format!(
                    r#"<form method="post" action="{action}"><button type="submit">Prepare per-node runtime</button> <a class="btn" href="{back}">Cancel</a></form>"#
                ));
            }
        }
    }
    page(body)
}
