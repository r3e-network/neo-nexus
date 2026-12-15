//! The node editor: one form serving both add and edit.
//!
//! Every interaction is a plain form post. Changing the client re-renders with
//! that client's storage choices, "Suggest free ports" asks the planner for a
//! block nothing else claims, and a rejected save comes back with the operator's
//! own text still in the boxes and the reason beside the field it belongs to.

mod fields;
mod presets;

pub use fields::*;
pub use presets::role_presets_picker;

use std::collections::BTreeMap;

use anyhow::Context;
use axum::{
    extract::{Form, Path, Query, State},
    response::{Html, IntoResponse, Redirect, Response},
};

#[derive(Default, serde::Deserialize)]
pub struct NewNodeQuery {
    #[serde(default)]
    pub from: String,
}

use crate::{
    catalog::{PluginCatalog, PluginId},
    core::{
        node::{NewNode, NodeType},
        operations::{EventKind, EventSeverity, NewRuntimeEvent},
    },
    runtime::RuntimeInstallation,
    signing::{SignerBackendProfile, SignerKeyRef},
    types::NodeConfig,
    web::{
        html,
        node_form::{DraftOutcome, FieldErrors, NodeDraft},
        WebState,
    },
};

/// Where the form posts, and what its primary button says.
pub enum EditorMode {
    Create,
    Edit { id: String },
}

impl EditorMode {
    fn post_target(&self) -> String {
        match self {
            Self::Create => "/nodes/new".to_string(),
            Self::Edit { id } => format!("/nodes/{}/edit", html::urlencoding_lite(id)),
        }
    }

    fn cancel_target(&self) -> String {
        match self {
            Self::Create => "/nodes".to_string(),
            Self::Edit { id } => format!("/nodes/{}", html::urlencoding_lite(id)),
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Create => "Add node",
            Self::Edit { .. } => "Edit node",
        }
    }

    fn submit_label(&self) -> &'static str {
        match self {
            Self::Create => "Add node",
            Self::Edit { .. } => "Save changes",
        }
    }

    fn current_id(&self) -> Option<&str> {
        match self {
            Self::Create => None,
            Self::Edit { id } => Some(id),
        }
    }
}

/// What the editor needs to render itself, read once per request.
///
/// These four were threaded through `render`, `submit`, `save_new` and
/// `save_edit` as separate parameters, and every new one the form needed —
/// the fleet, so a lease can be reported by instance name rather than by
/// uuid — widened five signatures at once.
pub struct EditorContext {
    pub(super) installations: Vec<RuntimeInstallation>,
    pub(super) profiles: Vec<SignerBackendProfile>,
    /// Every signer lease in the workspace, as `(node id, key)`.
    pub(super) leases: Vec<(String, SignerKeyRef)>,
    pub(super) fleet: Vec<NodeConfig>,
    /// Backend id → the one key it owns, where the workspace knows it without
    /// asking a custody service.
    pub(super) sole_keys: BTreeMap<String, String>,
    /// Loaded backend ids that cannot dispatch signing yet (their restricted
    /// signing identity is missing).
    pub(super) unready: Vec<String>,
}

impl EditorContext {
    /// Read what the editor judges a draft against.
    ///
    /// Every read is answered or refused. The fleet is what a name collision
    /// and a port already in use are judged against, so falling back to an
    /// empty fleet let every one of those checks pass. Each read names itself
    /// in the failure, because "the fleet could not be read" used to be shown
    /// when it was the runtime list or a signer lease that failed.
    fn load(state: &WebState) -> anyhow::Result<Self> {
        let registry = state.custody().registry();
        let profiles = registry.profiles().cloned().collect::<Vec<_>>();
        let unready = profiles
            .iter()
            .filter(|profile| {
                !registry
                    .backend(&profile.id)
                    .map(|backend| backend.signing_ready())
                    .unwrap_or(false)
            })
            .map(|profile| profile.id.clone())
            .collect::<Vec<_>>();
        Ok(Self {
            installations: state
                .workspace
                .list_runtime_installations()
                .context("failed to read the runtime installations")?,
            profiles,
            leases: state
                .workspace
                .list_all_signer_bindings()
                .context("failed to read the signer leases")?,
            fleet: load_nodes(state).context("failed to read the node fleet")?,
            sole_keys: registry.sole_key_ids(),
            unready,
        })
    }

    /// Name an instance the way the operator does.
    pub(super) fn name_of(&self, node_id: &str) -> String {
        crate::web::fleet::instance_namer(&self.fleet)(node_id)
    }

    /// Fill in the key a chosen backend owns, when the operator left it blank
    /// and there is only one it could be.
    ///
    /// A local wallet and a local signer each hold exactly one key, and the
    /// save path already compared what was typed against it and refused a
    /// mismatch. Asking for a value we hold, in order to reject it, is work the
    /// operator should never have been given.
    fn with_resolved_signer_key(&self, mut draft: NodeDraft) -> NodeDraft {
        let backend = draft.signer_backend.trim();
        if backend.is_empty() || !draft.signer_key.trim().is_empty() {
            return draft;
        }
        if let Some(key_id) = self.sole_keys.get(backend) {
            draft.signer_key = key_id.clone();
        }
        draft
    }
}

pub async fn new_form(
    State(state): State<WebState>,
    Query(query): Query<NewNodeQuery>,
) -> Response {
    let context = match EditorContext::load(&state) {
        Ok(context) => context,
        Err(error) => return context_unreadable(&error),
    };
    let source_id = query.from.trim();
    let mut source_notice = String::new();
    let draft = if !source_id.is_empty() {
        if let Some(source) = context.fleet.iter().find(|node| node.id == source_id) {
            match clone_draft(&state, source, &context.fleet) {
                Ok(draft) => draft,
                Err(error) => return unreadable_form("The source node settings", &error),
            }
        } else {
            // A clone source that is gone used to fall through to a blank form
            // with nothing saying the copy had not happened.
            source_notice = html::notice(
                "warn",
                &format!(
                    "No instance named {source_id} is registered in this workspace. It may have been deleted, or the link may be out of date, so this form starts blank instead of copying its settings."
                ),
            );
            NodeDraft::blank_with_installations_and_fleet(&context.installations, &context.fleet)
        }
    } else {
        NodeDraft::blank_with_installations_and_fleet(&context.installations, &context.fleet)
    };
    render_with_notice(
        &draft,
        &EditorMode::Create,
        &FieldErrors::new(),
        &context,
        &source_notice,
    )
}

fn clone_draft(
    state: &WebState,
    source: &NodeConfig,
    fleet: &[NodeConfig],
) -> anyhow::Result<NodeDraft> {
    // A clone takes its settings from the source. A read that failed used to
    // clone as no duty, no plugins and no guest agent, so the copy silently
    // dropped what the source was running with.
    let role = state
        .workspace
        .load_node_role(&source.id)
        .with_context(|| format!("failed to read the duty of node {}", source.id))?;
    let plugins = state
        .workspace
        .list_plugin_states(&source.id)
        .with_context(|| format!("failed to read the plugin state of node {}", source.id))?;
    let hermes = state
        .workspace
        .load_hermes_agent(&source.id)?
        .is_some_and(|assoc| assoc.enabled);

    // Intentionally omit signer_backend/signer_key to preserve single-owner signer lease isolation.
    let mut draft = NodeDraft::from_node_with_role_and_plugins(source, role, &plugins)
        .with_hermes_enabled(hermes);
    draft.name = unique_clone_name(&source.name, fleet);

    if let Some(suggested) = draft.suggest_ports(fleet, None) {
        draft.p2p_port = suggested.p2p_port;
        if source.rpc_port == 0 {
            draft.rpc_port.clear();
            draft.ws_port.clear();
            draft.enable_rpc = "0".to_string();
        } else {
            draft.rpc_port = suggested.rpc_port;
            draft.ws_port = suggested.ws_port;
        }
    }
    Ok(draft)
}

/// Read every setting the edit form shows, or refuse to show it.
///
/// The form is the whole submitted state: a plugin the form did not tick
/// comes back unticked, and a blank signer pair is read as a release. Each of
/// these used to fall back to none when its read failed, so the form looked
/// ordinary and saving it — even with only the name changed — wrote those
/// defaults over the stored duty, plugin state, signer lease and guest agent.
fn edit_draft(state: &WebState, node: &NodeConfig) -> anyhow::Result<NodeDraft> {
    let role = state
        .workspace
        .load_node_role(&node.id)
        .with_context(|| format!("failed to read the duty of node {}", node.id))?;
    let plugins = state
        .workspace
        .list_plugin_states(&node.id)
        .with_context(|| format!("failed to read the plugin state of node {}", node.id))?;
    let signer = state.workspace.load_node_signer_key(&node.id)?;
    let hermes = state
        .workspace
        .load_hermes_agent(&node.id)?
        .is_some_and(|assoc| assoc.enabled);
    Ok(
        NodeDraft::from_node_with_role_plugins_and_signer(node, role, &plugins, signer.as_ref())
            .with_hermes_enabled(hermes),
    )
}

fn unique_clone_name(source_name: &str, fleet: &[NodeConfig]) -> String {
    let base = source_name.trim();
    let candidate = format!("{base}-copy");
    let exists = |name: &str| {
        fleet
            .iter()
            .any(|node| node.name.eq_ignore_ascii_case(name))
    };
    if !exists(&candidate) {
        return candidate;
    }
    for suffix in 2..=1_000 {
        let numbered = format!("{base}-copy-{suffix}");
        if !exists(&numbered) {
            return numbered;
        }
    }
    candidate
}

pub async fn edit_form(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let context = match EditorContext::load(&state) {
        Ok(context) => context,
        Err(error) => return context_unreadable(&error),
    };
    match context.fleet.iter().find(|node| node.id == id) {
        Some(node) => {
            let draft = match edit_draft(&state, node) {
                Ok(draft) => draft,
                Err(error) => return unreadable_form("The stored settings of this node", &error),
            };
            render(
                &draft,
                &EditorMode::Edit {
                    id: node.id.clone(),
                },
                &FieldErrors::new(),
                &context,
            )
        }
        None => Redirect::to("/nodes").into_response(),
    }
}

pub async fn create(State(state): State<WebState>, Form(form): Form<NodeDraft>) -> Response {
    submit(&state, form, &EditorMode::Create)
}

pub async fn update(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(form): Form<NodeDraft>,
) -> Response {
    match find_node(&state, &id) {
        Ok(Some(_)) => submit(&state, form, &EditorMode::Edit { id }),
        Ok(None) => Redirect::to("/nodes").into_response(),
        Err(error) => context_unreadable(&error),
    }
}

/// Handle a post. The two non-saving intents are answered before any field is
/// judged, because a half-filled form is not a mistake while the operator is
/// still choosing a client.
fn submit(state: &WebState, form: NodeDraft, mode: &EditorMode) -> Response {
    let context = match EditorContext::load(state) {
        Ok(context) => context,
        Err(error) => return context_unreadable(&error),
    };

    // Read the intent before the draft is normalised, which consumes it.
    let wants_client_defaults = form.wants_client_defaults();
    let wants_suggested_ports = form.wants_suggested_ports();
    let draft = context.with_resolved_signer_key(form.with_client_defaults());

    if wants_client_defaults {
        return render(&draft, mode, &FieldErrors::new(), &context);
    }
    if wants_suggested_ports {
        let suggested = draft
            .suggest_ports(&context.fleet, mode.current_id())
            .unwrap_or_else(|| draft.clone());
        return render(&suggested, mode, &FieldErrors::new(), &context);
    }

    // One key, one instance — the same rule and the same wording the detail page
    // and the repository write use, rather than a third phrasing of it.
    if let Some(key) = draft.resolved_signer_key() {
        if let Err(violation) = crate::signing::check_signer_binding_allowed(
            mode.current_id().unwrap_or_default(),
            &key,
            &context.leases,
            |node_id| context.name_of(node_id),
        ) {
            let mut errors = FieldErrors::new();
            errors.insert("signer_backend", violation.to_string());
            return render(&draft, mode, &errors, &context);
        }
    }

    // `validate` excludes the node being edited by id, so it is given the whole
    // fleet and does the exclusion itself.
    match draft.validate(&context.fleet, mode.current_id()) {
        DraftOutcome::Invalid(errors) => render(&draft, mode, &errors, &context),
        DraftOutcome::Valid(input) => {
            // The duty rides a hidden input, so every save re-posts it. Asking
            // the same two gates `/roles` asks, before anything is written, is
            // what stops an unrelated edit from persisting a duty the launch
            // path refuses.
            let prospective = prospective_node(mode, &input, &context.fleet);
            if let Some(reason) = duty_refusal(state, &prospective, draft.resolved_role()) {
                let mut errors = FieldErrors::new();
                errors.insert(crate::web::form_state::GENERAL, reason);
                return render(&draft, mode, &errors, &context);
            }
            match mode {
                EditorMode::Create => save_new(state, draft, input, &context),
                EditorMode::Edit { id } => save_edit(state, draft, id, input, &context),
            }
        }
    }
}

fn save_new(
    state: &WebState,
    draft: NodeDraft,
    input: NewNode,
    context: &EditorContext,
) -> Response {
    let name = input.name.clone();
    match state.commands.create_node(input) {
        Ok(node) => {
            let mut unapplied = apply_node_settings(state, &draft, &node);

            // Persist Hermes Agent association if enabled. This enrols the
            // copilot; it does not let a machine restart the node on its own.
            // That grant belongs to the instance page, and it used to arrive
            // here silently alongside a pre-checked box.
            if draft.is_hermes_enabled() {
                let assoc = crate::agents::HermesAgentAssociation::enrolled(&node.id);
                if let Err(error) = state.commands.save_hermes_agent(&assoc) {
                    unapplied.push(format!("guest agent not enabled: {error}"));
                }
            }

            let journal_note = journal(
                state,
                &node.id,
                &node.name,
                EventKind::NodeCreated,
                format!("{name} registered"),
            );
            let mut flash = outcome_message(&format!("{name} added."), &unapplied);
            if let Some(note) = journal_note {
                flash.message.push_str(&note);
            }
            Redirect::to(&redirect_to(&node.id, &flash)).into_response()
        }
        Err(error) => {
            let mut errors = FieldErrors::new();
            errors.insert("general", error.to_string());
            render(&draft, &EditorMode::Create, &errors, context)
        }
    }
}

fn save_edit(
    state: &WebState,
    draft: NodeDraft,
    id: &str,
    input: NewNode,
    context: &EditorContext,
) -> Response {
    let name = input.name.clone();
    match state.commands.update_node(id, input) {
        Ok(node) => {
            let mut unapplied = apply_node_settings(state, &draft, &node);
            // A stored association this process could not read is not an
            // instance with no agent. Saving a fresh enrolment over it would
            // drop whatever the operator granted on the instance page — the
            // healing grant, the last heartbeat and the reported version —
            // under a banner that says the node was updated. The association
            // is left exactly as it is and the flash names what was not done.
            match state.workspace.load_hermes_agent(&node.id) {
                Ok(existing_hermes) => {
                    if draft.is_hermes_enabled() {
                        let mut assoc = existing_hermes.unwrap_or_else(|| {
                            crate::agents::HermesAgentAssociation::enrolled(&node.id)
                        });
                        assoc.enabled = true;
                        if let Err(error) = state.commands.save_hermes_agent(&assoc) {
                            unapplied.push(format!("guest agent not enabled: {error}"));
                        }
                    } else if let Some(mut assoc) = existing_hermes {
                        if assoc.enabled {
                            assoc.enabled = false;
                            if let Err(error) = state.commands.save_hermes_agent(&assoc) {
                                unapplied.push(format!("guest agent not disabled: {error}"));
                            }
                        }
                    }
                }
                Err(error) => unapplied.push(format!(
                    "guest agent left unchanged: the stored association could not be read ({error})"
                )),
            }
            let journal_note = journal(
                state,
                &node.id,
                &node.name,
                EventKind::NodeUpdated,
                format!("{name} configuration updated"),
            );
            let mut flash = outcome_message(&format!("{name} updated."), &unapplied);
            if let Some(note) = journal_note {
                flash.message.push_str(&note);
            }
            Redirect::to(&redirect_to(&node.id, &flash)).into_response()
        }
        Err(error) => {
            let mut errors = FieldErrors::new();
            errors.insert("general", error.to_string());
            render(
                &draft,
                &EditorMode::Edit { id: id.to_string() },
                &errors,
                context,
            )
        }
    }
}

/// Apply the settings that live beside the node row — duty, signer lease and
/// plugin state — and return whatever could not be applied.
///
/// The node itself is already saved by the time these run, so a failure here
/// cannot be reported by re-rendering the form. It used to be swallowed
/// entirely: a signer lease the workspace refused was logged at warn level and
/// the operator was told "added", leaving a node whose recorded identity was
/// not the one they had just filled in. Naming the failures in the flash is the
/// least an operator needs to know the form did not fully take.
fn apply_node_settings(state: &WebState, draft: &NodeDraft, node: &NodeConfig) -> Vec<String> {
    let mut unapplied = Vec::new();

    if let Err(error) = state
        .commands
        .set_node_role(&node.id, draft.resolved_role())
    {
        unapplied.push(format!("duty not applied: {error}"));
    }

    match draft.resolved_signer_key() {
        Some(key) => {
            if let Err(error) = state.commands.set_node_signer_key(&node.id, Some(&key)) {
                unapplied.push(format!("signer lease not applied: {error}"));
            }
        }
        // A blank pair is an instruction to release the lease, not an absence
        // of intent. A half-filled one was already rejected by validation.
        None if draft.signer_backend.trim().is_empty() && draft.signer_key.trim().is_empty() => {
            if let Err(error) = state.commands.set_node_signer_key(&node.id, None) {
                unapplied.push(format!("signer lease not cleared: {error}"));
            }
        }
        None => {}
    }

    if node.node_type == NodeType::NeoCli {
        let selected = draft.selected_plugins();
        for def in PluginCatalog.for_node_type(NodeType::NeoCli) {
            // The storage plugins follow the storage engine, not a checkbox.
            if matches!(def.id, PluginId::LevelDbStore | PluginId::RocksDbStore) {
                continue;
            }
            let should_enable =
                selected.contains(&def.id) && (def.id != PluginId::RpcServer || node.rpc_port > 0);
            if let Err(error) = state
                .commands
                .set_plugin_enabled(&node.id, def.id, should_enable)
            {
                unapplied.push(format!("{} plugin state not applied: {error}", def.id));
            }
        }
    }

    unapplied
}

/// The flash an operator sees: what happened, plus anything that did not.
fn outcome_message(saved: &str, unapplied: &[String]) -> html::Flash {
    if unapplied.is_empty() {
        return html::Flash::ok(saved);
    }
    // The node was written, but some of the settings beside it were not. That
    // is a partial success, and it has to read differently from a clean one:
    // the operator is looking at a node that is not what they asked for.
    html::Flash::danger(format!("{saved} But {}.", unapplied.join("; ")))
}

fn render(
    draft: &NodeDraft,
    mode: &EditorMode,
    errors: &FieldErrors,
    context: &EditorContext,
) -> Response {
    render_with_notice(draft, mode, errors, context, "")
}

fn render_with_notice(
    draft: &NodeDraft,
    mode: &EditorMode,
    errors: &FieldErrors,
    context: &EditorContext,
    source_notice: &str,
) -> Response {
    let running_notice = mode
        .current_id()
        .and_then(|id| context.fleet.iter().find(|node| node.id == id))
        .filter(|node| node.status.is_active() || node.pid.is_some())
        .map_or_else(String::new, |_| {
            html::notice(
                "warn",
                "This node is currently running. Stop it before saving configuration changes.",
            )
        });
    let body = format!(
        r#"{breadcrumb}
{head}
{running_notice}
{source_notice}
{summary}
<form method="post" action="{target}">
<div class="aws-wizard-container" style="display: flex; flex-direction: column; gap: 16px;">
    <!-- Step 1: Name and tags -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">1. Name and tags</strong>
                <div class="muted" style="font-size: 12px;">Assign instance identification and architectural duty presets.</div>
            </div>
            <span class="badge">Required</span>
        </div>
        {role_presets}
        <div class="grid">{name}</div>
    </div>

    <!-- Step 2: Client Engine & Runtime Version -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">2. Client Engine &amp; Runtime Version</strong>
                <div class="muted" style="font-size: 12px;">Select blockchain client engine, executable binary path, and runtime version.</div>
            </div>
            <span class="badge">Runtime</span>
        </div>
        <div class="grid">{client}{binary}{version}{args}</div>
    </div>

    <!-- Step 3: Network settings & Ports -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">3. Network settings &amp; Port Bindings</strong>
                <div class="muted" style="font-size: 12px;">Configure network cluster, P2P listener port, and JSON-RPC listener rules.</div>
            </div>
            <span class="badge">Networking</span>
        </div>
        <div class="grid">
            {network}
            {p2p}
        </div>
        <div style="margin-top: 12px;">
            {rpc_section}
        </div>
    </div>

    <!-- Step 4: Configure storage -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">4. Configure storage (Local Storage Engine)</strong>
                <div class="muted" style="font-size: 12px;">Select local persistent RocksDB block store or LevelDB storage engine.</div>
            </div>
            <span class="badge">Storage Engine</span>
        </div>
        <div class="grid">{storage}</div>
    </div>

    <!-- Step 5: Signer Identity -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">5. Security &amp; Signer Identity (Cryptographic Signer Lease)</strong>
                <div class="muted" style="font-size: 12px;">Bind isolated cryptographic consensus signing keys with double-signing prevention.</div>
            </div>
            <span class="badge">Signer Lease</span>
        </div>
        {signer_section}
    </div>

    <!-- Step 6: Supervision & AI Copilot -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">6. Supervision &amp; AI Copilot (Autonomous Supervision)</strong>
                <div class="muted" style="font-size: 12px;">Enable autonomous self-healing, crash recovery, and guest copilot agent.</div>
            </div>
            <span class="badge">Guest Agent</span>
        </div>
        {hermes_section}
    </div>

    <!-- Step 7: Plugins & Ecosystem Sidecars -->
    <div class="panel aws-wizard-card" style="padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
        <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; border-bottom: 1px solid var(--line); padding-bottom: 8px;">
            <div>
                <strong style="font-size: 15px;">7. Modular Plugins &amp; Ecosystem Sidecars</strong>
                <div class="muted" style="font-size: 12px;">Select and configure native plugins for state indexing, application logs, and RPC servers.</div>
            </div>
            <span class="badge">Sidecars</span>
        </div>
        {plugins_section}
    </div>

    <!-- Sticky Launch Summary Bar -->
    <div class="panel aws-wizard-summary" style="padding: 14px 18px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px; display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 12px; position: sticky; bottom: 12px; z-index: 10; box-shadow: 0 4px 20px rgba(0,0,0,0.4);">
        <div style="display: flex; align-items: center; gap: 12px; flex-wrap: wrap;">
            <button class="primary" type="submit" style="padding: 8px 18px; font-weight: 600;">{save}</button>
            <button type="submit" name="suggest" value="1" class="btn small">Suggest free ports</button>
            <button type="submit" name="client" value="1" class="btn small">Apply client defaults</button>
        </div>
        <div>
            <a class="btn small" href="{cancel}">Cancel</a>
        </div>
    </div>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[("Nodes", "/nodes"), (mode.title(), "")]),
        head = html::page_head(
            mode.title(),
            "Provision a local blockchain node instance with managed networking, isolated signer lease, and optional guest agent supervision.",
            "",
        ),
        running_notice = running_notice,
        summary = crate::web::form_state::banner(errors),
        target = mode.post_target(),
        cancel = mode.cancel_target(),
        save = mode.submit_label(),
        role_presets = role_presets_picker(draft),
        name = name_field(draft, errors),
        client = client_field(draft, errors),
        network = network_field(draft, errors),
        storage = storage_field(draft, errors),
        binary = binary_field(draft, errors, &context.installations),
        version = version_field(draft, errors),
        args = args_field(draft, errors),
        p2p = p2p_field(draft, errors),
        rpc_section = rpc_section(draft, errors),
        plugins_section = plugins_section(draft),
        hermes_section = hermes_section(draft),
        signer_section = signer_section(draft, errors, context, mode.current_id()),
    );
    Html(html::layout("Node", "nodes", "", &body)).into_response()
}

fn load_nodes(state: &WebState) -> anyhow::Result<Vec<NodeConfig>> {
    state.workspace.list_nodes()
}

fn find_node(state: &WebState, id: &str) -> anyhow::Result<Option<NodeConfig>> {
    Ok(load_nodes(state)?.into_iter().find(|node| node.id == id))
}

/// Answer a read the editor could not make with a page that says so.
///
/// The editor and its save path judge the draft against the fleet — a name
/// already used, a port already taken, an instance that does not exist — so
/// a failed read refuses the form instead of rendering one that validates
/// against nothing and saves a draft the checks never saw. The stored
/// settings the form renders are held to the same rule: a read failure must
/// not become the value the next save writes back.
fn unreadable_form(what: &str, error: &anyhow::Error) -> Response {
    let body = format!(
        r#"<div class="notice warn">{what} could not be read, so this form was not shown and nothing was saved: {}</div>"#,
        html::escape(&format!("{error:#}"))
    );
    Html(html::layout("Node", "nodes", "", &body)).into_response()
}

fn context_unreadable(error: &anyhow::Error) -> Response {
    unreadable_form("The workspace", error)
}

fn redirect_to(id: &str, flash: &html::Flash) -> String {
    flash.redirect(&format!("/nodes/{}", html::urlencoding_lite(id)))
}

/// The node the save is about to write, as the launch gates will see it.
///
/// `node_launch_support` reads the client, the version, the listeners and the
/// arguments, all of which this form is changing, so the gates are asked about
/// the row that is about to exist rather than the one on disk.
fn prospective_node(mode: &EditorMode, input: &NewNode, fleet: &[NodeConfig]) -> NodeConfig {
    let existing = mode
        .current_id()
        .and_then(|id| fleet.iter().find(|node| node.id == id));
    NodeConfig {
        id: mode.current_id().unwrap_or_default().to_string(),
        name: input.name.clone(),
        node_type: input.node_type,
        network: input.network,
        binary_path: input.binary_path.clone(),
        args: input.args.clone(),
        runtime_version: input.runtime_version.clone(),
        storage_engine: input.storage_engine,
        rpc_port: input.rpc_port,
        p2p_port: input.p2p_port,
        ws_port: input.ws_port,
        status: existing.map_or(crate::types::NodeStatus::Stopped, |node| node.status),
        pid: existing.and_then(|node| node.pid),
    }
}

/// The two gates `/roles` enforces, applied to a duty this form is about to
/// write.
///
/// `role_availability` says what the client can do and `node_launch_support`
/// says what this build can set up. `set_node_role` checks neither, so the
/// editor could persist a duty the launch path refuses, and then persist it
/// again on every later edit because the duty rides a hidden input.
///
/// A duty the node already holds is not re-gated: a node given an unsupported
/// duty before this gate existed must stay editable in every other field, or
/// the only way to fix it would be to delete the node. Clearing a duty is
/// always allowed for the same reason.
fn duty_refusal(
    state: &WebState,
    node: &NodeConfig,
    requested: Option<crate::roles::NodeRole>,
) -> Option<String> {
    let role = requested?;
    let current = match state.workspace.load_node_role(&node.id) {
        Ok(role) => role,
        Err(error) => {
            return Some(format!(
                "the stored duty could not be read, so nothing was saved: {error}"
            ));
        }
    };
    if current == requested {
        return None;
    }
    let availability = crate::roles::role_availability(node.node_type, role);
    if !availability.is_supported() {
        return Some(format!(
            "{} cannot perform {}: {}",
            node.node_type,
            role.label(),
            availability.reason().unwrap_or("duty is unavailable")
        ));
    }
    let launch = crate::roles::node_launch_support(node, role);
    if !launch.is_launchable() {
        return Some(format!(
            "{} can perform {}, but NeoNexus cannot set it up: {}",
            node.node_type,
            role.label(),
            launch
                .reason()
                .unwrap_or("the launch path has no route for it")
        ));
    }
    None
}

/// The journal is an audit trail, not a precondition: a failed write must not
/// make a completed registration look like it never happened. It answers the
/// note to append to the flash instead, so the missing entry is still named.
fn journal(
    state: &WebState,
    node_id: &str,
    node_name: &str,
    kind: EventKind,
    message: String,
) -> Option<String> {
    match state.commands.record_event(NewRuntimeEvent {
        node_id: Some(node_id.to_string()),
        node_name: Some(node_name.to_string()),
        kind,
        severity: EventSeverity::Info,
        message,
    }) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("node editor action was not journalled: {error}");
            Some(format!(
                " — the journal entry could not be recorded: {error}"
            ))
        }
    }
}
