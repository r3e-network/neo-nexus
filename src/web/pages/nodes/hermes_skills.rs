//! The operator's side of agent skills: what this node holds, and the review
//! decisions that turn a proposal into something an agent may use.
//!
//! The agent writes proposals; this module is where they become real. Nothing
//! here grants authority either — enabling a skill does not widen what the
//! agent may do, it only says that a procedure written down is one the agent
//! is allowed to follow.

use axum::{
    extract::{Form, Path, State},
    response::{IntoResponse, Redirect, Response},
};

use crate::{
    agents::hermes_skill::{HermesSkill, HermesSkillOrigin, HermesSkillState},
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
}

pub async fn set_hermes_skill_state(
    State(state): State<WebState>,
    Path((id, skill_id)): Path<(String, String)>,
    Form(input): Form<SkillStateForm>,
) -> Response {
    let back = format!("/nodes/{}", html::urlencoding_lite(&id));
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
                    "This control was submitted without saying what it should do. Use the buttons on the node page.",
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
        if let Err(error) = crate::web::api::hermes_skills::validate_steps(&catalogue, &skill.steps)
        {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "Skill \"{}\" cannot be enabled: {error}. Every step has to be a \
                     tool this instance's own agent credential may call, because a procedure \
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
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(id.clone()),
                node_name: None,
                kind,
                severity: EventSeverity::Info,
                message: format!("Skill \"{}\" {verb} by an operator", skill.name),
            }) {
                log::error!("Skill review journal entry could not be written: {error:#}");
            }
            Redirect::to(
                &html::Flash::ok(format!("Skill \"{}\" {verb}", skill.name)).redirect(&back),
            )
            .into_response()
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
    let body = if skills.is_empty() {
        "<p class=\"muted\" style=\"font-size: 13px; margin: 0;\">This node has no stored skills. An enrolled agent can propose one; a proposal does nothing until you enable it here.</p>".to_string()
    } else {
        skills
            .iter()
            .map(|skill| skill_panel(&encoded_id, skill))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        r#"<div class="panel" style="margin-top: 12px;">
            <h3>🧩 Agent skills</h3>
            <p class="muted" style="font-size: 13px;">
                A skill is a stored procedure: an ordered list of tool calls the guest agent wrote down for itself. It grants nothing. Every step is an ordinary tool call, so the autonomous-healing grant, a restart hold and the hourly budgets still apply when a step runs.
            </p>
            {body}
        </div>"#
    )
}

fn skill_panel(encoded_id: &str, skill: &HermesSkill) -> String {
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
    format!(
        r#"<div style="border-top: 1px solid var(--line); padding-top: 10px; margin-top: 10px;">
            <div style="display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap;">
                <strong>{name}</strong>
                <span>{badge}</span>
            </div>
            <p style="margin: 6px 0;">{description}</p>
            {rationale}
            <ol style="margin: 6px 0 6px 20px; font-size: 13px;">{steps}</ol>
            <p class="muted" style="font-size: 12px; margin: 4px 0 8px 0;">{origin}; {usage}.</p>
            <div style="display: flex; gap: 8px; flex-wrap: wrap;">{buttons}</div>
        </div>"#,
        name = html::escape(&skill.name),
        badge = state_badge(skill.state),
        description = html::escape(&skill.description),
        rationale = rationale,
        steps = steps,
        origin = origin,
        usage = html::escape(&usage),
        buttons = review_buttons(encoded_id, skill),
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
