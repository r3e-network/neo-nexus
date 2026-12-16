//! Agent skills across the fleet: every stored procedure an operator or guest
//! agent wrote, so pending proposals and procedures a later build cannot follow
//! are visible without opening each instance page.

use axum::{
    extract::{RawQuery, State},
    response::{Html, IntoResponse, Response},
};

use crate::agents::{HermesSkill, HermesSkillOrigin, HermesSkillState};

use super::super::{html, time, WebState};

pub async fn skills(State(state): State<WebState>, RawQuery(flash): RawQuery) -> Response {
    let body = match render_body(&state) {
        Ok(body) => body,
        Err(error) => html::note(&format!("failed to load agent skills: {error}")),
    };
    Html(html::layout(
        "Agent skills",
        "skills",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

fn render_body(state: &WebState) -> anyhow::Result<String> {
    let nodes = state.workspace.list_nodes()?;
    let mut stored = state.workspace.list_all_hermes_skills()?;
    let catalogue = crate::web::api::hermes_tools::catalogue(true);
    let mut proposed = 0usize;
    let mut enabled = 0usize;
    let mut blocked = 0usize;
    let mut total = 0usize;
    let mut rows = Vec::new();
    for node in &nodes {
        let Some(skills) = stored.remove(&node.id) else {
            continue;
        };
        let encoded = html::urlencoding_lite(&node.id);
        let node_cell = format!(
            r#"<a href="/nodes/{encoded}?tab=tab-security">{}</a>"#,
            html::escape(&node.name)
        );
        for skill in skills {
            total += 1;
            match skill.state {
                HermesSkillState::Proposed => proposed += 1,
                HermesSkillState::Enabled => enabled += 1,
                HermesSkillState::Disabled | HermesSkillState::Rejected => {}
            }
            let state_badge = match skill.state {
                HermesSkillState::Proposed => r#"<span class="badge stopped">Proposed</span>"#,
                HermesSkillState::Enabled => r#"<span class="badge running">Enabled</span>"#,
                HermesSkillState::Disabled => r#"<span class="badge stopped">Disabled</span>"#,
                HermesSkillState::Rejected => r#"<span class="badge error">Rejected</span>"#,
            };
            let build_cell = match crate::web::api::hermes_skills::blocked_reason(
                &catalogue, &skill,
            ) {
                None => r#"<span class="badge running">Runnable</span>"#.to_string(),
                Some(reason) => {
                    blocked += 1;
                    let reason = html::escape(&reason);
                    format!(
                        r#"<span class="badge stopped" title="{reason}">Blocked</span><div class="muted" style="font-size: 11px;">{reason}</div>"#
                    )
                }
            };
            let origin = match skill.origin {
                HermesSkillOrigin::Operator => "operator",
                HermesSkillOrigin::Agent => "agent",
            };
            let use_text = if skill.use_count == 0 {
                "never used".to_string()
            } else {
                format!("{} of {} helped", skill.helped_count, skill.use_count)
            };
            let updated = u64::try_from(skill.updated_at_unix)
                .map(time::utc_label)
                .unwrap_or_else(|_| "unknown time".to_string());
            rows.push(html::row(&[
                html::raw_cell(&node_cell),
                html::raw_cell(&format!(
                    r#"<strong>{}</strong><div class="muted" style="font-size: 11px;">{}</div>"#,
                    html::escape(&skill.name),
                    html::escape(&skill.description)
                )),
                html::raw_cell(state_badge),
                html::cell(origin),
                html::raw_cell(&build_cell),
                html::cell(&use_text),
                html::raw_cell(&review_actions(&encoded, &skill)),
                html::cell(&updated),
            ]));
        }
    }
    let breadcrumb = html::breadcrumb(&[("Fleet", "/nodes"), ("Agent skills", "")]);
    let head = html::page_head(
        "Agent skills",
        "Every stored procedure an operator or guest agent wrote, across every instance. A skill is a procedure, not a permission: enabling one on an instance grants no tool the agent did not already have.",
        "",
    );
    let tiles = html::cards(&[
        ("Procedures", total.to_string()),
        ("Proposed", proposed.to_string()),
        ("Enabled", enabled.to_string()),
        ("Blocked on this build", blocked.to_string()),
    ]);
    let notice = if total == 0 {
        html::note(
            "No stored agent skills yet. An instance guest agent can propose a procedure through its own tools, and an operator can write one on the instance page; every proposal waits there for review.",
        )
    } else {
        html::notice(
            "info",
            "Skills are stored per instance. Enable, disable and reject here or on that instance's Security & Signer tab; every decision is journalled. Runnable is judged against the instance credential catalogue of this build, so a procedure naming a tool this build no longer offers is shown as blocked.",
        )
    };
    let table = if rows.is_empty() {
        String::new()
    } else {
        html::table(
            &[
                "Instance",
                "Skill",
                "State",
                "Origin",
                "This build",
                "Use",
                "Review",
                "Updated",
            ],
            &rows,
        )
    };
    Ok(format!("{breadcrumb}\n{head}\n{tiles}\n{notice}\n{table}"))
}

fn review_actions(encoded_node: &str, skill: &HermesSkill) -> String {
    let mut buttons = Vec::new();
    if skill.state != HermesSkillState::Enabled {
        buttons.push(review_form(
            encoded_node,
            skill,
            "enabled",
            "Enable",
            "primary",
            "Let this instance guest agent follow this procedure",
        ));
    }
    if skill.state != HermesSkillState::Disabled {
        buttons.push(review_form(
            encoded_node,
            skill,
            "disabled",
            "Disable",
            "",
            "Stop the agent following this procedure, keeping its history",
        ));
    }
    if skill.state != HermesSkillState::Rejected {
        buttons.push(review_form(
            encoded_node,
            skill,
            "rejected",
            "Reject",
            "danger",
            "Decline this proposal",
        ));
    }
    buttons.push(format!(
        r#"<a class="btn small danger" href="/nodes/{node}/hermes/skills/{skill}/delete?return_to=%2Fskills" title="Remove this stored procedure from this instance">Delete</a>"#,
        node = encoded_node,
        skill = html::urlencoding_lite(&skill.id),
    ));
    buttons.join(" ")
}

fn review_form(
    encoded_node: &str,
    skill: &HermesSkill,
    value: &str,
    label: &str,
    class: &str,
    title: &str,
) -> String {
    format!(
        r#"<form method="post" action="/nodes/{node}/hermes/skills/{skill}/state" style="display: inline;"><input type="hidden" name="state" value="{value}"><input type="hidden" name="return_to" value="/skills"><button type="submit" class="btn small {class}" title="{title}">{label}</button></form>"#,
        node = encoded_node,
        skill = html::urlencoding_lite(&skill.id),
        value = value,
        class = class,
        title = title,
        label = label,
    )
}
