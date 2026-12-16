//! The MCP tools that let a guest agent propose stored skills and report on them.
//!
//! A skill is a procedure, not a permission. Every step names a tool the
//! caller can already call, so a proposal cannot reach anything the agent
//! could not reach by calling that tool itself — the autonomous-healing grant,
//! an operator's restart hold, the hourly budgets and the confinement of a
//! credential to one instance all still apply when a step runs.
//!
//! That is what makes it safe for the agent to write. It may put a procedure
//! into the workspace, but only in the Proposed state, where nothing can run
//! it; an operator decides whether it becomes real.

use axum::{
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::agents::hermes_skill::{
    HermesSkill, HermesSkillOrigin, HermesSkillSave, HermesSkillState, HermesSkillStep,
    MAX_SKILL_DESCRIPTION_CHARS, MAX_SKILL_NAME_CHARS, MAX_SKILL_RATIONALE_CHARS, MAX_SKILL_STEPS,
    MAX_SKILL_STEP_NOTE_CHARS,
};
use crate::core::node::NodeConfig;
use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};
use crate::web::WebState;

use super::hermes_mcp::McpRequest;

/// The tools that manage skills rather than the node.
///
/// A skill may not contain one. A procedure that proposes a procedure is not
/// a procedure an operator can review, and a skill that counts its own uses
/// would be a counter the agent can move without running anything.
const SKILL_MANAGEMENT_TOOLS: &[&str] = &["list_skills", "propose_skill", "record_skill_outcome"];

/// How many proposals one node's journal may carry in an hour.
///
/// Counted from the journal, so an operator's own review actions do not count
/// against it — only proposals are limited, because a proposal is the one
/// thing an agent can write on its own.
const PROPOSE_KINDS: &[EventKind] = &[EventKind::AgentSkillProposed];
const PROPOSE_LIMIT: usize = 5;

/// How many outcome reports one node's journal may carry in an hour.
const USE_KINDS: &[EventKind] = &[EventKind::AgentSkillUsed];
const USE_LIMIT: usize = 20;

/// The three skill tools, as they appear in the catalogue.
///
/// Node-scoped: they read and write this instance's own procedure list, so a
/// credential confined to one instance is still offered them.
pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_skills",
            "description": "Read this node's stored skills: the ones an operator has enabled, and the ones proposed, disabled or rejected. A skill only orchestrates tools you can already call, so reading one grants nothing. Every entry carries runnable and blocked_reason: a procedure an operator enabled against an earlier build can name a tool this one no longer offers, and runnable false means following it would fail at that step. Both are judged against the credential this console issues for the instance — the one an operator switches a procedure on for — not against your own catalogue, so a workspace-wide caller is never told a procedure is runnable that the instance page refuses to enable.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "name": "propose_skill",
            "description": "Propose a reusable procedure for this node. Every step must name a tool from your own catalogue and pass only arguments that tool accepts. A proposal does nothing until an operator enables it, and enabling it grants no authority you do not already have. At most 5 proposals per hour.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "maxLength": MAX_SKILL_NAME_CHARS},
                    "description": {"type": "string", "maxLength": MAX_SKILL_DESCRIPTION_CHARS},
                    "rationale": {"type": "string", "maxLength": MAX_SKILL_RATIONALE_CHARS},
                    "steps": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_SKILL_STEPS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": {"type": "string"},
                                "arguments": {"type": "object"},
                                "note": {"type": "string", "maxLength": MAX_SKILL_STEP_NOTE_CHARS}
                            },
                            "required": ["tool"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["name", "description", "steps"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "record_skill_outcome",
            "description": "Report that you used an enabled skill and whether it helped. Only an enabled skill is counted: a proposal nobody approved is not in use. At most 20 reports per hour.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "skill_id": {"type": "string"},
                    "helped": {"type": "boolean"}
                },
                "required": ["skill_id", "helped"],
                "additionalProperties": false
            }
        }),
    ]
}

/// Every step must name a tool this credential could call, with arguments that
/// tool accepts.
///
/// The catalogue is the same one the tools are offered from, so a procedure
/// cannot name something the agent was never handed, cannot smuggle a key into
/// a tool that would refuse it, and cannot store a value outside the bounds
/// that tool publishes. Re-run whenever a skill is switched on: a tool removed
/// in a later build leaves a stored step that can no longer run, and that has
/// to surface at review rather than at execution.
/// Why a stored procedure cannot be followed on this build, if it cannot.
///
/// A procedure is checked when it is written and again when an operator
/// switches it on, but both the build and the catalogue move: a tool a later
/// build no longer offers leaves an enabled procedure whose step can never
/// run, and a stored row may predate the shape rules this build enforces (no
/// steps at all, more steps than it accepts, or an overlong note). Nothing
/// re-reads either, so the check covers the shape first and then every
/// step's tool and arguments against the live catalogue. Every surface that
/// offers a procedure therefore says whether it can still be followed,
/// rather than letting an agent find out by running a procedure that cannot
/// work.
pub(crate) fn blocked_reason(catalogue: &[Value], skill: &HermesSkill) -> Option<String> {
    skill
        .check_shape()
        .and_then(|()| validate_steps(catalogue, &skill.steps))
        .err()
        .map(|error| error.to_string())
}

pub(crate) fn validate_steps(catalogue: &[Value], steps: &[HermesSkillStep]) -> anyhow::Result<()> {
    for (index, step) in steps.iter().enumerate() {
        let position = index + 1;
        if SKILL_MANAGEMENT_TOOLS.contains(&step.tool.as_str()) {
            anyhow::bail!(
                "Step {position} names \"{}\", which manages skills rather than the node; a skill cannot contain one",
                step.tool
            );
        }
        let Some(entry) = catalogue
            .iter()
            .find(|tool| tool.get("name").and_then(Value::as_str) == Some(step.tool.as_str()))
        else {
            anyhow::bail!(
                "Step {position} names \"{}\", which is not a tool this credential may call",
                step.tool
            );
        };
        let schema = entry.get("inputSchema");
        let arguments = step.arguments.as_object().ok_or_else(|| {
            anyhow::anyhow!(
                "Step {position} must pass an object of arguments to \"{}\"",
                step.tool
            )
        })?;
        let properties = schema
            .and_then(|schema| schema.get("properties"))
            .and_then(Value::as_object);
        for (key, value) in arguments {
            let Some(property) = properties.and_then(|properties| properties.get(key)) else {
                anyhow::bail!(
                    "Step {position} passes \"{key}\" to \"{}\", which that tool does not accept",
                    step.tool
                );
            };
            check_argument(position, &step.tool, key, value, property)?;
        }
        if let Some(required) = schema
            .and_then(|schema| schema.get("required"))
            .and_then(Value::as_array)
        {
            for name in required.iter().filter_map(Value::as_str) {
                anyhow::ensure!(
                    arguments.contains_key(name),
                    "Step {position} is missing the argument \"{name}\" that \"{}\" requires",
                    step.tool
                );
            }
        }
        check_step_semantics(position, &step.tool, arguments)?;
    }
    Ok(())
}

/// Constraints the dispatchers enforce beyond the JSON schema a step is
/// checked against.
///
/// `get_workspace_events` rejects an event kind label this build does not
/// know, `query_node_rpc` refuses any method outside the read-only console
/// allowlist, and `plan_runtime_change` needs exactly one of `package_id` or
/// `rollback: true`. None of those is expressible in the published input
/// schema without listing every value or hand-writing a schema subset, so a
/// step can pass the schema check and still fail the moment it runs. Checking
/// them here keeps the list, the panel and the review gate from calling such
/// a procedure runnable or enabling it.
///
/// The RPC method is checked against both families' read-only allowlists; the
/// family of the node is still enforced by the dispatcher, because a stored
/// procedure does not carry it here.
fn check_step_semantics(
    position: usize,
    tool: &str,
    arguments: &serde_json::Map<String, Value>,
) -> anyhow::Result<()> {
    match tool {
        "get_workspace_events" => {
            if let Some(kind) = arguments.get("kind").and_then(Value::as_str) {
                anyhow::ensure!(
                    kind.parse::<EventKind>().is_ok(),
                    "Step {position} passes \"kind\" = \"{kind}\" to \"get_workspace_events\", which is not an event kind this build knows"
                );
            }
        }
        "query_node_rpc" => {
            if let Some(method) = arguments.get("method").and_then(Value::as_str) {
                let method = method.trim();
                let allowed = crate::core::node_chain::NEO_N3_READ_ONLY_RPC_METHODS
                    .contains(&method)
                    || crate::core::node_chain::NEOX_READ_ONLY_RPC_METHODS.contains(&method);
                anyhow::ensure!(
                    allowed,
                    "Step {position} passes \"method\" = \"{method}\" to \"query_node_rpc\", which is not a read-only RPC method this console allows"
                );
            }
        }
        "plan_runtime_change" => {
            let package = arguments.get("package_id").and_then(Value::as_str);
            let rollback = arguments
                .get("rollback")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            anyhow::ensure!(
                package.is_some() != rollback,
                "Step {position} must give \"plan_runtime_change\" exactly one of \"package_id\" or \"rollback\": true"
            );
        }
        _ => {}
    }
    Ok(())
}

/// Whether one stored argument is something the tool's published schema accepts.
///
/// The catalogue is the document a client validates against, so a step that
/// would be refused when it runs is refused when it is written — and again when
/// an operator switches the skill on. Only the keywords the catalogue uses
/// today are read: a schema that grows a constraint this does not understand
/// must not invalidate every procedure already reviewed.
fn check_argument(
    position: usize,
    tool: &str,
    key: &str,
    value: &Value,
    property: &Value,
) -> anyhow::Result<()> {
    let Some(declared) = property.get("type").and_then(Value::as_str) else {
        return Ok(());
    };
    let bound = |keyword: &str| property.get(keyword).and_then(Value::as_u64);
    match declared {
        "integer" => {
            let Some(number) = value.as_u64() else {
                anyhow::bail!(
                    "Step {position} passes \"{key}\" to \"{tool}\", which takes an integer"
                );
            };
            if let Some(minimum) = bound("minimum") {
                anyhow::ensure!(
                    number >= minimum,
                    "Step {position} passes \"{key}\" = {number} to \"{tool}\", which requires at least {minimum}"
                );
            }
            if let Some(maximum) = bound("maximum") {
                anyhow::ensure!(
                    number <= maximum,
                    "Step {position} passes \"{key}\" = {number} to \"{tool}\", which allows at most {maximum}"
                );
            }
        }
        "string" => {
            let Some(text) = value.as_str() else {
                anyhow::bail!(
                    "Step {position} passes \"{key}\" to \"{tool}\", which takes a string"
                );
            };
            if let Some(maximum) = bound("maxLength") {
                let length = text.chars().count() as u64;
                anyhow::ensure!(
                    length <= maximum,
                    "Step {position} passes a \"{key}\" of {length} characters to \"{tool}\", which allows at most {maximum}"
                );
            }
            if let Some(allowed) = property.get("enum").and_then(Value::as_array) {
                anyhow::ensure!(
                    allowed.iter().any(|item| item.as_str() == Some(text)),
                    "Step {position} passes \"{key}\" = \"{text}\" to \"{tool}\", which accepts only {}",
                    allowed
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        "boolean" => anyhow::ensure!(
            value.is_boolean(),
            "Step {position} passes \"{key}\" to \"{tool}\", which takes true or false"
        ),
        "array" => {
            let Some(items) = value.as_array() else {
                anyhow::bail!(
                    "Step {position} passes \"{key}\" to \"{tool}\", which takes an array"
                );
            };
            let length = items.len() as u64;
            if let Some(minimum) = bound("minItems") {
                anyhow::ensure!(
                    length >= minimum,
                    "Step {position} passes {length} \"{key}\" entries to \"{tool}\", which requires at least {minimum}"
                );
            }
            if let Some(maximum) = bound("maxItems") {
                anyhow::ensure!(
                    length <= maximum,
                    "Step {position} passes {length} \"{key}\" entries to \"{tool}\", which allows at most {maximum}"
                );
            }
        }
        "object" => anyhow::ensure!(
            value.is_object(),
            "Step {position} passes \"{key}\" to \"{tool}\", which takes an object"
        ),
        // A type this does not know is not a reason to refuse a step.
        _ => {}
    }
    Ok(())
}

/// Run one skill tool.
///
/// The name is matched here rather than in the envelope for the same reason
/// the other tools are: an unknown tool is a tool error carrying the name, not
/// a protocol error.
pub(super) fn call(
    state: &WebState,
    node: &NodeConfig,
    req: &McpRequest,
    confined: bool,
    tool: &str,
) -> Response {
    match tool {
        "list_skills" => list(state, node, req),
        "propose_skill" => propose(state, node, req, confined),
        "record_skill_outcome" => outcome(state, node, req),
        other => Json(json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "error": { "code": -32601, "message": format!("Unknown tool '{other}'") }
        }))
        .into_response(),
    }
}

fn list(state: &WebState, node: &NodeConfig, req: &McpRequest) -> Response {
    let arguments = arguments_of(req);
    if !arguments.as_object().is_some_and(|given| given.is_empty()) {
        return invalid(req.id.as_ref(), "This tool accepts no arguments");
    }
    match state.workspace.list_hermes_skills(&node.id) {
        Ok(skills) => {
            // Judged against the credential this console issues for the
            // instance, not the caller own: that is the credential an
            // operator review switches a procedure on for, and the one the
            // instance panel, the enable gate and a restore all check. A
            // workspace-wide caller used to be told a procedure was
            // runnable while the page said this build cannot run it — one
            // stored row carrying two opposite verdicts about the one
            // question `runnable` exists to answer.
            let catalogue = super::hermes_tools::catalogue(true);
            let listed: Vec<Value> = skills
                .iter()
                .map(|skill| listed(&catalogue, skill))
                .collect();
            ok(req.id.as_ref(), json!({ "skills": listed }))
        }
        Err(error) => {
            super::hermes_tools::read_failed(req.id.as_ref(), "this node's skills", &error)
        }
    }
}

/// One stored procedure, with whether the instance credential this console
/// issues could follow it.
///
/// A read changes nothing: an enabled procedure this build cannot run stays
/// enabled, and says so, because switching it off is the operator's decision
/// and the review page refuses to switch it on again until it can run.
fn listed(catalogue: &[Value], skill: &HermesSkill) -> Value {
    let blocked = blocked_reason(catalogue, skill);
    let mut value = serde_json::to_value(skill).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.insert("runnable".to_string(), Value::Bool(blocked.is_none()));
        object.insert(
            "blocked_reason".to_string(),
            blocked.map_or(Value::Null, Value::String),
        );
    }
    value
}

fn propose(state: &WebState, node: &NodeConfig, req: &McpRequest, confined: bool) -> Response {
    if let Some(refusal) = super::hermes_tools::check_action_budget(
        state,
        node,
        req.id.as_ref(),
        PROPOSE_KINDS,
        PROPOSE_LIMIT,
        "skill proposals",
    ) {
        return refusal;
    }
    let proposal: Proposal = match serde_json::from_value(arguments_of(req)) {
        Ok(proposal) => proposal,
        Err(error) => {
            return invalid(
                req.id.as_ref(),
                &format!("Expected name, description, steps and an optional rationale: {error}"),
            )
        }
    };
    let now = now_unix();
    let skill = HermesSkill {
        id: format!("skill-{}", uuid::Uuid::new_v4().simple()),
        node_id: node.id.clone(),
        name: proposal.name.trim().to_string(),
        description: proposal.description.trim().to_string(),
        steps: proposal
            .steps
            .into_iter()
            .map(|step| HermesSkillStep {
                tool: step.tool.trim().to_string(),
                arguments: step.arguments,
                note: step.note.trim().to_string(),
            })
            .collect(),
        origin: HermesSkillOrigin::Agent,
        // The only state an agent can write. Nothing runs from a proposal.
        state: HermesSkillState::Proposed,
        rationale: proposal.rationale.trim().to_string(),
        created_at_unix: now,
        updated_at_unix: now,
        use_count: 0,
        helped_count: 0,
        last_used_at_unix: None,
    };
    if let Err(error) = skill.check_shape() {
        return invalid(req.id.as_ref(), &error.to_string());
    }
    let catalogue = super::hermes_tools::catalogue(confined);
    if let Err(error) = validate_steps(&catalogue, &skill.steps) {
        return invalid(req.id.as_ref(), &error.to_string());
    }
    match state.commands.save_hermes_skill(&skill) {
        Ok(HermesSkillSave::Saved) => {
            record(
                state,
                node,
                EventKind::AgentSkillProposed,
                EventSeverity::Info,
                format!(
                    "Hermes agent proposed skill \"{}\" with {} step(s); it does nothing until an operator enables it",
                    skill.name,
                    skill.steps.len()
                ),
            );
            ok(
                req.id.as_ref(),
                json!({ "skill": skill, "state": HermesSkillState::Proposed }),
            )
        }
        // Rejecting the stored one does not free the name: a rejected
        // procedure stays on record until an operator deletes it, so advising
        // rejection sent an agent round a loop it could not finish.
        Ok(HermesSkillSave::NameTaken { existing }) => invalid(
            req.id.as_ref(),
            &format!(
                "This node already has a skill named \"{existing}\". A stored procedure keeps its name for as long as it is on record, so rejecting the one that exists does not free it: give this proposal another name."
            ),
        ),
        Err(error) => write_failed(req.id.as_ref(), "this node's skill list", &error),
    }
}

fn outcome(state: &WebState, node: &NodeConfig, req: &McpRequest) -> Response {
    if let Some(refusal) = super::hermes_tools::check_action_budget(
        state,
        node,
        req.id.as_ref(),
        USE_KINDS,
        USE_LIMIT,
        "skill outcome reports",
    ) {
        return refusal;
    }
    let report: OutcomeReport = match serde_json::from_value(arguments_of(req)) {
        Ok(report) => report,
        Err(_) => return invalid(req.id.as_ref(), "Expected skill_id and helped"),
    };
    let skill = match state
        .workspace
        .load_hermes_skill(&node.id, report.skill_id.trim())
    {
        Ok(Some(skill)) => skill,
        Ok(None) => return invalid(req.id.as_ref(), "This node holds no skill with that id"),
        Err(error) => {
            return super::hermes_tools::read_failed(req.id.as_ref(), "this node's skills", &error)
        }
    };
    if skill.state != HermesSkillState::Enabled {
        return invalid(
            req.id.as_ref(),
            &format!(
                "Skill \"{}\" is {}; only an enabled skill counts as used",
                skill.name, skill.state
            ),
        );
    }
    match state
        .commands
        .record_hermes_skill_outcome(&node.id, &skill.id, report.helped, now_unix())
    {
        Ok(Some((use_count, helped_count))) => {
            record(
                state,
                node,
                EventKind::AgentSkillUsed,
                EventSeverity::Info,
                format!(
                    "Hermes agent reports using skill \"{}\" and says it {}",
                    skill.name,
                    if report.helped {
                        "helped"
                    } else {
                        "did not help"
                    }
                ),
            );
            ok(
                req.id.as_ref(),
                json!({
                    "skill_id": skill.id,
                    "use_count": use_count,
                    "helped_count": helped_count
                }),
            )
        }
        Ok(None) => invalid(
            req.id.as_ref(),
            &format!(
                "Skill \"{}\" is no longer enabled, so this use was not counted",
                skill.name
            ),
        ),
        Err(error) => write_failed(req.id.as_ref(), "this node's skill counters", &error),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    name: String,
    description: String,
    steps: Vec<ProposalStep>,
    #[serde(default)]
    rationale: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposalStep {
    tool: String,
    #[serde(default = "empty_arguments")]
    arguments: Value,
    #[serde(default)]
    note: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OutcomeReport {
    skill_id: String,
    helped: bool,
}

/// A step that names a tool taking no arguments may leave them out; an object
/// with nothing in it is what such a tool is called with.
fn empty_arguments() -> Value {
    json!({})
}

fn arguments_of(req: &McpRequest) -> Value {
    req.params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn now_unix() -> i64 {
    i64::try_from(crate::web::time::now_unix()).unwrap_or_default()
}

fn ok(id: Option<&Value>, value: Value) -> Response {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }] }
    }))
    .into_response()
}

/// A refusal carrying the caller's own mistake.
///
/// These messages quote what the caller sent, never anything read from the
/// workspace: the caller may be a third-party model, and a correction that
/// echoed stored text would hand it that text.
fn invalid(id: Option<&Value>, message: &str) -> Response {
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32602, "message": message }
    }))
    .into_response()
}

fn write_failed(id: Option<&Value>, subject: &str, error: &anyhow::Error) -> Response {
    log::error!("Hermes skill tool could not write {subject}: {error:#}");
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": format!("Could not write {subject}") }
    }))
    .into_response()
}

/// Journal what the tool just did.
///
/// A journal entry that cannot be written is logged and not reported back as a
/// failure of the tool: the row it describes is already written, and telling
/// the agent otherwise would make it retry a proposal the workspace now
/// refuses as a duplicate name.
fn record(
    state: &WebState,
    node: &NodeConfig,
    kind: EventKind,
    severity: EventSeverity,
    message: String,
) {
    if let Err(error) = state.commands.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind,
        severity,
        message,
    }) {
        log::error!("Hermes skill journal entry could not be written: {error:#}");
    }
}
