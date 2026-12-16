//! The operator's side of agent skills: what this node holds, and the review
//! decisions that turn a proposal into something an agent may use.
//!
//! The agent writes proposals; this module is where they become real. Nothing
//! here grants authority either — enabling a skill does not widen what the
//! agent may do, it only says that a procedure written down is one the agent
//! is allowed to follow.

use axum::{
    extract::{Form, Path, Query, RawForm, State},
    response::{IntoResponse, Redirect, Response},
};

use crate::{
    agents::hermes_skill::{
        HermesSkill, HermesSkillOrigin, HermesSkillSave, HermesSkillState, HermesSkillStep,
        MAX_SKILL_DESCRIPTION_CHARS, MAX_SKILL_NAME_CHARS, MAX_SKILL_RATIONALE_CHARS,
        MAX_SKILL_STEPS, MAX_SKILL_STEP_NOTE_CHARS,
    },
    core::node::NodeConfig,
    core::operations::{EventKind, EventSeverity, NewRuntimeEvent},
    web::{html, WebState},
};

/// What a skill's review buttons post.
#[derive(Default, serde::Deserialize)]
pub struct SkillStateForm {
    /// `enabled`, `disabled` or `rejected`. The page states it, so the
    /// handler can refuse anything else rather than guessing what a stale tab
    /// or a replayed form meant.
    #[serde(default)]
    state: String,
    /// `/skills` when the review came from the fleet-wide page; any other
    /// value returns to this node page, so a form cannot redirect elsewhere.
    #[serde(default)]
    return_to: String,
}

/// What a skill delete confirmation and its post carry.
#[derive(Default, serde::Deserialize)]
pub struct SkillDeleteForm {
    /// `/skills` when deletion started on the fleet-wide page; any other value
    /// returns to this node page, so a form cannot redirect elsewhere.
    #[serde(default)]
    return_to: String,
}

fn skill_redirect_target(id: &str, return_to: &str) -> String {
    if return_to.trim() == "/skills" {
        "/skills".to_string()
    } else {
        format!("/nodes/{}", html::urlencoding_lite(id))
    }
}

pub async fn set_hermes_skill_state(
    State(state): State<WebState>,
    Path((id, skill_id)): Path<(String, String)>,
    Form(input): Form<SkillStateForm>,
) -> Response {
    let node_back = format!("/nodes/{}", html::urlencoding_lite(&id));
    let back = if input.return_to.trim() == "/skills" {
        "/skills".to_string()
    } else {
        node_back
    };
    let (wanted, kind, verb) = match input.state.trim().to_ascii_lowercase().as_str() {
        "enabled" => (
            HermesSkillState::Enabled,
            EventKind::AgentSkillEnabled,
            "enabled",
        ),
        "disabled" => (
            HermesSkillState::Disabled,
            EventKind::AgentSkillDisabled,
            "disabled",
        ),
        "rejected" => (
            HermesSkillState::Rejected,
            EventKind::AgentSkillRejected,
            "rejected",
        ),
        _ => {
            return Redirect::to(
                &html::Flash::danger(
                    "This control was submitted without saying what it should do. Use the review buttons on the node or agent skills page.",
                )
                .redirect(&back),
            )
            .into_response();
        }
    };
    let skill = match state.workspace.load_hermes_skill(&id, &skill_id) {
        Ok(Some(skill)) => skill,
        Ok(None) => {
            return Redirect::to(
                &html::Flash::danger(
                    "This node holds no skill by that id, so nothing was changed.",
                )
                .redirect(&back),
            )
            .into_response();
        }
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The skill could not be read ({error}), so nothing was changed."
                ))
                .redirect(&back),
            )
            .into_response();
        }
    };
    if skill.state == wanted {
        return Redirect::to(
            &html::Flash::ok(format!("Skill \"{}\" is already {verb}", skill.name)).redirect(&back),
        )
        .into_response();
    }
    // Checked again at the moment of enabling, against the catalogue this build
    // offers rather than the one the proposal was accepted under: a tool removed
    // since then leaves a step that can no longer run, and an operator should
    // hear that here instead of an agent failing later with a procedure that
    // cannot be followed.
    //
    // It is the catalogue a credential confined to this instance is offered, not
    // the widest one. A skill is followed by this node's guest agent, and the
    // credential the console tells operators to issue for it holds only this
    // instance's grant; a procedure whose steps reach the whole workspace would
    // be approved here and then refused at every step the agent takes.
    if wanted == HermesSkillState::Enabled {
        let catalogue = crate::web::api::hermes_tools::catalogue(true);
        if let Some(reason) = crate::web::api::hermes_skills::blocked_reason(&catalogue, &skill) {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "Skill \"{}\" cannot be enabled: {reason}. Every step has to be a \
                     tool this instance's own agent credential may call and the procedure \
                     has to satisfy the rules this build enforces, because a procedure \
                     the agent cannot follow is not a procedure.",
                    skill.name
                ))
                .redirect(&back),
            )
            .into_response();
        }
    }
    let now = i64::try_from(crate::web::time::now_unix()).unwrap_or_default();
    match state
        .commands
        .set_hermes_skill_state(&id, &skill.id, wanted, now)
    {
        Ok(true) => {
            // The review is already written. A journal entry that fails is
            // logged rather than reported as a failed review: telling the
            // operator the change did not happen would be false.
            let mut message = format!("Skill \"{}\" {verb}", skill.name);
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(id.clone()),
                node_name: None,
                kind,
                severity: EventSeverity::Info,
                message: format!("Skill \"{}\" {verb} by an operator", skill.name),
            }) {
                log::error!("Skill review journal entry could not be written: {error:#}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error:#}"
                ));
            }
            Redirect::to(&html::Flash::ok(message).redirect(&back)).into_response()
        }
        Ok(false) => Redirect::to(
            &html::Flash::danger("This node holds no skill by that id, so nothing was changed.")
                .redirect(&back),
        )
        .into_response(),
        Err(error) => Redirect::to(
            &html::Flash::danger(format!(
                "The skill state could not be written ({error}), so nothing was changed."
            ))
            .redirect(&back),
        )
        .into_response(),
    }
}

/// The confirmation step before a stored skill is deleted.
///
/// A rejected proposal is kept so the agent does not propose it again, but an
/// operator still needs a way to prune procedures that were mistyped, stale or
/// no longer wanted. Deleting is a separate page rather than a row button
/// because the use counters and the agent's visible procedure list change and
/// cannot be recovered.
pub async fn delete_hermes_skill_form(
    State(state): State<WebState>,
    Path((id, skill_id)): Path<(String, String)>,
    Query(input): Query<SkillDeleteForm>,
) -> Response {
    let back = skill_redirect_target(&id, &input.return_to);
    let node_name = match state.workspace.list_nodes() {
        Ok(nodes) => match nodes.into_iter().find(|node| node.id == id) {
            Some(node) => node.name,
            None => {
                return Redirect::to(
                    &html::Flash::danger(format!("node {id} was not found")).redirect(&back),
                )
                .into_response();
            }
        },
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The nodes could not be read ({error}), so nothing was deleted."
                ))
                .redirect(&back),
            )
            .into_response();
        }
    };
    let skill = match state.workspace.load_hermes_skill(&id, &skill_id) {
        Ok(Some(skill)) => skill,
        Ok(None) => {
            return Redirect::to(
                &html::Flash::danger(
                    "This node holds no skill by that id, so nothing was deleted.",
                )
                .redirect(&back),
            )
            .into_response();
        }
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The skill could not be read ({error}), so nothing was deleted."
                ))
                .redirect(&back),
            )
            .into_response();
        }
    };
    let node_encoded = html::urlencoding_lite(&id);
    let skill_encoded = html::urlencoding_lite(&skill.id);
    let node_link = format!("/nodes/{node_encoded}");
    let return_hidden = if input.return_to.trim() == "/skills" {
        r#"<input type="hidden" name="return_to" value="/skills">"#.to_string()
    } else {
        String::new()
    };
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 110px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Instance</dt>
    <dd>{node_name}</dd>
    <dt class="muted">Skill</dt>
    <dd>{name}</dd>
    <dt class="muted">State</dt>
    <dd>{state}</dd>
    <dt class="muted">Description</dt>
    <dd>{description}</dd>
</dl>
<form method="post" action="/nodes/{node_encoded}/hermes/skills/{skill_encoded}/delete">
{return_hidden}
<div class="form-actions">
<button class="danger" type="submit">Delete skill</button>
<a class="btn" href="{back}">Cancel</a>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[
            ("Fleet", "/nodes"),
            (node_name.as_str(), node_link.as_str()),
            ("Delete skill", ""),
        ]),
        head = html::page_head(
            &format!("Delete skill \"{}\"?", skill.name),
            "This removes the stored procedure from this instance. It cannot be recovered.",
            "",
        ),
        detail = html::notice(
            "danger",
            "The guest agent will no longer see or follow this procedure. Deleting also discards its use and helped counters and its review history; disable or reject a procedure instead when you want to keep that evidence.",
        ),
        node_name = html::escape(&node_name),
        name = html::escape(&skill.name),
        state = html::escape(skill.state.as_str()),
        description = html::escape(&skill.description),
        node_encoded = node_encoded,
        skill_encoded = skill_encoded,
        return_hidden = return_hidden,
        back = back,
    );
    axum::response::Html(html::layout(
        "Delete agent skill",
        "skills",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// POST /nodes/{id}/hermes/skills/{skill_id}/delete — remove the stored skill.
pub async fn delete_hermes_skill(
    State(state): State<WebState>,
    Path((id, skill_id)): Path<(String, String)>,
    Form(input): Form<SkillDeleteForm>,
) -> Response {
    let back = skill_redirect_target(&id, &input.return_to);
    let skill = match state.workspace.load_hermes_skill(&id, &skill_id) {
        Ok(Some(skill)) => skill,
        Ok(None) => {
            return Redirect::to(
                &html::Flash::danger(
                    "This node holds no skill by that id, so nothing was deleted.",
                )
                .redirect(&back),
            )
            .into_response();
        }
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The skill could not be read ({error}), so nothing was deleted."
                ))
                .redirect(&back),
            )
            .into_response();
        }
    };
    match state.commands.delete_hermes_skill(&id, &skill_id) {
        Ok(true) => {
            let mut message = format!("Skill \"{}\" deleted", skill.name);
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(id.clone()),
                node_name: None,
                kind: EventKind::AgentSkillDeleted,
                severity: EventSeverity::Info,
                message: format!("Skill \"{}\" deleted by an operator", skill.name),
            }) {
                log::error!("Skill deletion journal entry could not be written: {error:#}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error:#}"
                ));
            }
            Redirect::to(&html::Flash::ok(message).redirect(&back)).into_response()
        }
        Ok(false) => Redirect::to(
            &html::Flash::danger("This node holds no skill by that id, so nothing was deleted.")
                .redirect(&back),
        )
        .into_response(),
        Err(error) => Redirect::to(
            &html::Flash::danger(format!(
                "The skill could not be deleted ({error}), so nothing was changed."
            ))
            .redirect(&back),
        )
        .into_response(),
    }
}

/// What the form an operator writes a procedure with posts.
///
/// The step rows arrive as three repeated fields, so they are read in the
/// order the page wrote them rather than through a struct: a form whose rows
/// do not line up is refused instead of being paired up by guesswork.
pub async fn write_hermes_skill(
    State(state): State<WebState>,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let back = format!("/nodes/{}", html::urlencoding_lite(&id));
    let mut name = String::new();
    let mut description = String::new();
    let mut rationale = String::new();
    let mut tools: Vec<String> = Vec::new();
    let mut arguments: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (field, value) in url::form_urlencoded::parse(&body) {
        match field.as_ref() {
            "name" => name = value.into_owned(),
            "description" => description = value.into_owned(),
            "rationale" => rationale = value.into_owned(),
            "tool" => tools.push(value.into_owned()),
            "arguments" => arguments.push(value.into_owned()),
            "note" => notes.push(value.into_owned()),
            other => {
                let message = format!(
                    "This form carries a field it does not have ({other}), so nothing was written."
                );
                return refuse(&back, message);
            }
        }
    }
    if tools.len() != arguments.len() || tools.len() != notes.len() {
        return refuse(
            &back,
            "The step rows did not arrive together, so nothing was written.",
        );
    }

    let mut steps: Vec<HermesSkillStep> = Vec::new();
    for (index, ((tool, given), note)) in tools.iter().zip(&arguments).zip(&notes).enumerate() {
        let position = index + 1;
        let tool = tool.trim();
        let note = note.trim();
        let given = given.trim();
        if tool.is_empty() && given.is_empty() && note.is_empty() {
            continue;
        }
        if tool.is_empty() {
            return refuse(
                &back,
                format!(
                    "Step {position} passes arguments but names no tool, so nothing was written."
                ),
            );
        }
        let parsed = if given.is_empty() {
            serde_json::json!({})
        } else {
            match serde_json::from_str::<serde_json::Value>(given) {
                Ok(value) => value,
                Err(error) => {
                    return refuse(
                        &back,
                        format!(
                            "Step {position} does not pass its arguments as JSON ({error}), so nothing was written."
                        ),
                    )
                }
            }
        };
        if !parsed.is_object() {
            return refuse(
                &back,
                format!("Step {position} must pass an object of arguments to {tool}, so nothing was written."),
            );
        }
        steps.push(HermesSkillStep {
            tool: tool.to_string(),
            arguments: parsed,
            note: note.to_string(),
        });
    }

    let node = match state.workspace.list_nodes() {
        Ok(nodes) => nodes.into_iter().find(|node| node.id == id),
        Err(error) => {
            return refuse(
                &back,
                format!("The instances could not be read ({error}), so nothing was written."),
            )
        }
    };
    let Some(node) = node else {
        return refuse(
            &back,
            "This instance no longer exists, so nothing was written.",
        );
    };

    let now = i64::try_from(crate::web::time::now_unix()).unwrap_or_default();
    let skill = HermesSkill {
        id: format!("skill-{}", uuid::Uuid::new_v4().simple()),
        node_id: node.id.clone(),
        name: name.trim().to_string(),
        description: description.trim().to_string(),
        steps,
        origin: HermesSkillOrigin::Operator,
        // Writing a procedure is not switching one on. It lands where an
        // agent proposal lands, so the one review that decides what the
        // agent on this node may follow stays the only one.
        state: HermesSkillState::Proposed,
        rationale: rationale.trim().to_string(),
        created_at_unix: now,
        updated_at_unix: now,
        use_count: 0,
        helped_count: 0,
        last_used_at_unix: None,
    };
    if let Err(error) = skill.check_shape() {
        return refuse(&back, format!("{error}, so nothing was written."));
    }
    // The catalogue a credential confined to this instance is offered, the
    // same one the enable path checks against: a procedure that credential
    // may not follow would be written here and refused at review.
    let catalogue = crate::web::api::hermes_tools::catalogue(true);
    if let Err(error) = crate::web::api::hermes_skills::validate_steps(&catalogue, &skill.steps) {
        return refuse(&back, format!("{error}, so nothing was written."));
    }
    match state.commands.save_hermes_skill(&skill) {
        Ok(HermesSkillSave::Saved) => {
            let mut message = format!(
                "Skill \"{}\" was written. It does nothing until you enable it here.",
                skill.name
            );
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::OperatorSkillAuthored,
                severity: EventSeverity::Info,
                message: format!(
                    "Operator wrote skill \"{}\" with {} step(s); it does nothing until it is enabled",
                    skill.name,
                    skill.steps.len()
                ),
            }) {
                log::error!("Operator skill journal entry could not be written: {error:#}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error:#}"
                ));
            }
            Redirect::to(&html::Flash::ok(message).redirect(&back)).into_response()
        }
        Ok(HermesSkillSave::NameTaken { existing }) => refuse(
            &back,
            format!(
                "This instance already holds a skill named \"{existing}\". Give this one another name; nothing was written."
            ),
        ),
        Err(error) => refuse(
            &back,
            format!("The skill could not be written ({error}), so nothing was written."),
        ),
    }
}

/// Send an operator back to the instance page carrying why nothing was
/// written.
fn refuse(back: &str, message: impl Into<String>) -> Response {
    let message: String = message.into();
    Redirect::to(&html::Flash::danger(message).redirect(back)).into_response()
}

/// The skills panel for an instance page.
///
/// Renders nothing at all for a node with no enrolled agent and no stored
/// skills, so the common case does not grow a dead panel. A list that cannot
/// be read is not rendered as an empty one: this panel exists to say what the
/// agent may follow, and "nothing" is a claim.
pub(crate) fn hermes_skills_card(state: &WebState, node: &NodeConfig) -> String {
    let skills = match state.workspace.list_hermes_skills(&node.id) {
        Ok(skills) => skills,
        Err(error) => {
            return format!(
                r#"<div class="panel" style="margin-top: 12px;">
            <h3>🧩 Agent skills</h3>
            {note}
        </div>"#,
                note = html::notice(
                    "warn",
                    &format!(
                        "The skills stored for this instance could not be read ({error}), so this panel cannot say which procedures exist or which of them are enabled."
                    ),
                ),
            );
        }
    };
    let enrolled = matches!(
        state.workspace.load_hermes_agent(&node.id),
        Ok(Some(association)) if association.enabled
    );
    if skills.is_empty() && !enrolled {
        return String::new();
    }
    let encoded_id = html::urlencoding_lite(&node.id);
    // The catalogue a credential confined to this instance is offered, the
    // same one the enable path checks against, so the panel says which
    // procedures this build can still run rather than only what they were
    // stored as.
    let catalogue = crate::web::api::hermes_tools::catalogue(true);
    let body = if skills.is_empty() {
        "<p class=\"muted\" style=\"font-size: 13px; margin: 0;\">This node has no stored skills. An enrolled agent can propose one, and you can write one below; either way it does nothing until you enable it here.</p>".to_string()
    } else {
        skills
            .iter()
            .map(|skill| skill_panel(&encoded_id, skill, &catalogue))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let draft = draft_form(&encoded_id);
    format!(
        r#"<div class="panel" style="margin-top: 12px;">
            <h3>🧩 Agent skills</h3>
            <p class="muted" style="font-size: 13px;">
                A skill is a stored procedure: an ordered list of tool calls the guest agent wrote down for itself, or that you write down for it. It grants nothing. Every step is an ordinary tool call, so the autonomous-healing grant, a restart hold and the hourly budgets still apply when a step runs.
            </p>
            {body}
            {draft}
        </div>"#
    )
}

fn skill_panel(encoded_id: &str, skill: &HermesSkill, catalogue: &[serde_json::Value]) -> String {
    let steps: String = skill
        .steps
        .iter()
        .map(|step| {
            let arguments = if step
                .arguments
                .as_object()
                .is_some_and(|given| given.is_empty())
            {
                String::new()
            } else {
                format!(
                    " <span class=\"mono\">{}</span>",
                    html::escape(&step.arguments.to_string())
                )
            };
            let note = if step.note.trim().is_empty() {
                String::new()
            } else {
                format!(" — {}", html::escape(&step.note))
            };
            format!(
                "<li><span class=\"mono\">{tool}</span>{arguments}{note}</li>",
                tool = html::escape(&step.tool),
            )
        })
        .collect();
    let usage = if skill.use_count == 0 {
        "never reported as used".to_string()
    } else {
        format!(
            "reported used {} times, helped {} times",
            skill.use_count, skill.helped_count
        )
    };
    let origin = match skill.origin {
        HermesSkillOrigin::Operator => "written by an operator",
        HermesSkillOrigin::Agent => "proposed by the guest agent",
    };
    let rationale = if skill.rationale.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<p class=\"muted\" style=\"font-size: 13px; margin: 4px 0;\">Why: {}</p>",
            html::escape(&skill.rationale)
        )
    };
    // A procedure is checked when it is written and again when it is switched
    // on, but a tool a later build no longer offers leaves one that cannot
    // run and that nothing re-reads. Saying so here is the difference between
    // an operator reading "enabled" as "the agent can follow this" and
    // reading what is true.
    let blocked = match crate::web::api::hermes_skills::blocked_reason(catalogue, skill) {
        Some(reason) => html::notice(
            "warn",
            &format!(
                "This build cannot run this procedure: {reason}. Enabling it again is refused until it satisfies the rules this build enforces, because a procedure the agent cannot follow is not a procedure."
            ),
        ),
        None => String::new(),
    };
    format!(
        r#"<div style="border-top: 1px solid var(--line); padding-top: 10px; margin-top: 10px;">
            <div style="display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap;">
                <strong>{name}</strong>
                <span>{badge}</span>
            </div>
            <p style="margin: 6px 0;">{description}</p>
            {blocked}
            {rationale}
            <ol style="margin: 6px 0 6px 20px; font-size: 13px;">{steps}</ol>
            <p class="muted" style="font-size: 12px; margin: 4px 0 8px 0;">{origin}; {usage}.</p>
            <div style="display: flex; gap: 8px; flex-wrap: wrap;">{buttons}</div>
        </div>"#,
        name = html::escape(&skill.name),
        badge = state_badge(skill.state),
        blocked = blocked,
        description = html::escape(&skill.description),
        rationale = rationale,
        steps = steps,
        origin = origin,
        usage = html::escape(&usage),
        buttons = review_buttons(encoded_id, skill),
    )
}

/// The form an operator writes a procedure with.
///
/// The same shape the agent proposes with, so a procedure written here and
/// one proposed there are held to the same rules and reviewed the same way.
/// One row per step, and a row left empty is skipped.
fn draft_form(encoded_id: &str) -> String {
    let rows: String = (1..=MAX_SKILL_STEPS)
        .map(|position| {
            format!(
                r#"<tr>
                        <td style="padding: 2px;"><input type="text" name="tool" maxlength="128" aria-label="Step {position} tool"></td>
                        <td style="padding: 2px;"><input type="text" name="arguments" placeholder="{{}}" aria-label="Step {position} arguments"></td>
                        <td style="padding: 2px;"><input type="text" name="note" maxlength="{max_note}" aria-label="Step {position} note"></td>
                    </tr>"#,
                max_note = MAX_SKILL_STEP_NOTE_CHARS,
            )
        })
        .collect();
    format!(
        r#"<details style="margin-top: 12px;">
            <summary style="cursor: pointer; font-size: 13px;">Write a procedure for this instance</summary>
            <p class="muted" style="font-size: 13px; margin: 8px 0;">
                A procedure you write lands proposed, exactly like one the agent proposes, and does nothing until you enable it here. Every step must name a tool the agent credential issued for this instance may call and pass an object of arguments that tool accepts. Leave a row empty to skip it.
            </p>
            <form method="post" action="/nodes/{node}/hermes/skills">
                <label style="display: block; margin-bottom: 6px; font-size: 13px;">Name<br>
                    <input type="text" name="name" maxlength="{max_name}" required style="width: 100%;"></label>
                <label style="display: block; margin-bottom: 6px; font-size: 13px;">What it does<br>
                    <input type="text" name="description" maxlength="{max_description}" required style="width: 100%;"></label>
                <label style="display: block; margin-bottom: 6px; font-size: 13px;">Why it is worth having (optional)<br>
                    <input type="text" name="rationale" maxlength="{max_rationale}" style="width: 100%;"></label>
                <table style="width: 100%; border-collapse: collapse; font-size: 13px; margin-bottom: 8px;">
                    <thead>
                        <tr><th style="text-align: left;">Tool</th><th style="text-align: left;">Arguments (JSON object)</th><th style="text-align: left;">Note</th></tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
                <button type="submit" class="btn small primary">Write this procedure</button>
            </form>
        </details>"#,
        node = encoded_id,
        rows = rows,
        max_name = MAX_SKILL_NAME_CHARS,
        max_description = MAX_SKILL_DESCRIPTION_CHARS,
        max_rationale = MAX_SKILL_RATIONALE_CHARS,
    )
}

fn state_badge(state: HermesSkillState) -> &'static str {
    match state {
        HermesSkillState::Proposed => {
            r#"<span class="badge stopped">🟡 Proposed — not usable yet</span>"#
        }
        HermesSkillState::Enabled => r#"<span class="badge running">🟢 Enabled</span>"#,
        HermesSkillState::Disabled => r#"<span class="badge stopped">⚪ Disabled</span>"#,
        HermesSkillState::Rejected => r#"<span class="badge stopped">🔴 Rejected</span>"#,
    }
}

/// Only the transitions that would change something are offered, so a double
/// click cannot land a decision the page never presented.
fn review_buttons(encoded_id: &str, skill: &HermesSkill) -> String {
    let mut buttons = Vec::new();
    if skill.state != HermesSkillState::Enabled {
        buttons.push(review_button(
            encoded_id,
            &skill.id,
            "enabled",
            "Enable",
            "primary",
            "Let the guest agent follow this procedure",
        ));
    }
    if skill.state != HermesSkillState::Disabled {
        buttons.push(review_button(
            encoded_id,
            &skill.id,
            "disabled",
            "Disable",
            "",
            "Stop the agent following this procedure, keeping its history",
        ));
    }
    if skill.state != HermesSkillState::Rejected {
        buttons.push(review_button(
            encoded_id,
            &skill.id,
            "rejected",
            "Reject",
            "danger",
            "Decline this proposal",
        ));
    }
    buttons.push(format!(
        r#"<a class="btn small danger" href="/nodes/{node}/hermes/skills/{skill}/delete" title="Remove this stored procedure from this instance">Delete</a>"#,
        node = encoded_id,
        skill = html::urlencoding_lite(&skill.id),
    ));
    buttons.join("\n")
}

fn review_button(
    encoded_id: &str,
    skill_id: &str,
    value: &str,
    label: &str,
    class: &str,
    title: &str,
) -> String {
    format!(
        r#"<form method="post" action="/nodes/{node}/hermes/skills/{skill}/state" style="display: inline;">
                <input type="hidden" name="state" value="{value}">
                <button type="submit" class="btn small {class}" title="{title}">{label}</button>
            </form>"#,
        node = encoded_id,
        skill = html::urlencoding_lite(skill_id),
        value = value,
        class = class,
        title = title,
        label = label,
    )
}
