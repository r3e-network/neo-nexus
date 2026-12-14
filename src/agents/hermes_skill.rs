//! Skills: reusable procedures a guest agent proposes and an operator enables.
//!
//! A skill is an orchestration of tools the agent can already call — a named
//! sequence of steps, each naming one tool and the arguments to give it. It
//! grants nothing. Every gate the individual tools enforce — the
//! autonomous-healing grant, an operator's restart hold, the per-hour action
//! budgets, the confinement of a credential to one instance — still applies to
//! each step when the step runs, because a step is an ordinary tool call.
//!
//! That is the whole reason this exists. The other reading of "let the agent
//! teach itself new abilities" is a registry of things the agent may do that it
//! could not do before, which is a privilege-escalation surface with a
//! friendly name. Here the agent can only write down a procedure it already
//! had the tools for, and only an operator can switch it on.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How many steps one skill may hold.
///
/// A procedure worth keeping is short, and the bound keeps both the stored row
/// and the card that renders it small.
pub const MAX_SKILL_STEPS: usize = 8;
/// Longest accepted skill name, in characters.
pub const MAX_SKILL_NAME_CHARS: usize = 64;
/// Longest accepted description, in characters.
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 512;
/// Longest accepted rationale, in characters.
pub const MAX_SKILL_RATIONALE_CHARS: usize = 1024;
/// Longest accepted per-step note, in characters.
pub const MAX_SKILL_STEP_NOTE_CHARS: usize = 256;

/// Who wrote the procedure down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HermesSkillOrigin {
    /// Typed by an operator on the instance page. It lands proposed, exactly
    /// like a proposal from the agent, and the same review switches it on.
    Operator,
    /// Proposed by the guest agent through its MCP tools.
    Agent,
}

impl HermesSkillOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::Agent => "agent",
        }
    }
}

impl fmt::Display for HermesSkillOrigin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for HermesSkillOrigin {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "operator" => Ok(Self::Operator),
            "agent" => Ok(Self::Agent),
            other => anyhow::bail!("unsupported skill origin: {other}"),
        }
    }
}

/// Where a skill sits in the operator's review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HermesSkillState {
    /// Written down, not usable. An agent may only propose; this is what it
    /// lands in.
    Proposed,
    /// Reviewed and switched on by an operator.
    Enabled,
    /// Switched off again, keeping its history.
    Disabled,
    /// Declined. Kept so the agent can see it was considered and does not
    /// propose the same thing again.
    Rejected,
}

impl HermesSkillState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Rejected => "rejected",
        }
    }
}

impl fmt::Display for HermesSkillState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for HermesSkillState {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "proposed" => Ok(Self::Proposed),
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            "rejected" => Ok(Self::Rejected),
            other => anyhow::bail!("unsupported skill state: {other}"),
        }
    }
}

/// One tool call in a procedure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HermesSkillStep {
    /// The MCP tool this step calls.
    pub tool: String,
    /// The arguments to pass, as an object. Validated against that tool's
    /// published schema, so a step cannot smuggle in a key the tool would
    /// refuse.
    #[serde(default)]
    pub arguments: Value,
    /// Why this step is here, in the author's words.
    #[serde(default)]
    pub note: String,
}

/// A stored procedure for one node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HermesSkill {
    pub id: String,
    pub node_id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<HermesSkillStep>,
    pub origin: HermesSkillOrigin,
    pub state: HermesSkillState,
    /// Why the author thinks this is worth having.
    pub rationale: String,
    pub created_at_unix: i64,
    pub updated_at_unix: i64,
    /// How many times the agent has reported using this skill.
    ///
    /// Self-reported, and only counted while the skill is enabled. It measures
    /// what the agent says it did, which is not the same as what happened.
    pub use_count: i64,
    /// How many of those uses the agent reported as having helped.
    pub helped_count: i64,
    pub last_used_at_unix: Option<i64>,
}

/// What writing a skill did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HermesSkillSave {
    Saved,
    /// This node already holds a skill by that name, compared without regard
    /// to case. The stored spelling is carried back so the refusal can name
    /// what is already there.
    NameTaken {
        existing: String,
    },
}

impl HermesSkill {
    /// The rules every skill must satisfy before it is written, wherever it
    /// came from.
    ///
    /// Shape only. Whether a step names a tool the caller may actually use is
    /// answered against the live catalogue by the surface that accepts the
    /// proposal, because the answer depends on the credential's scope and the
    /// catalogue changes with the build.
    pub fn check_shape(&self) -> anyhow::Result<()> {
        let name = self.name.trim();
        anyhow::ensure!(!name.is_empty(), "A skill needs a name");
        anyhow::ensure!(
            name.chars().count() <= MAX_SKILL_NAME_CHARS,
            "A skill name may be at most {MAX_SKILL_NAME_CHARS} characters"
        );
        anyhow::ensure!(
            !has_control(name, false),
            "A skill name may not contain control characters"
        );
        let description = self.description.trim();
        anyhow::ensure!(
            !description.is_empty(),
            "A skill needs a description of what it does"
        );
        anyhow::ensure!(
            description.chars().count() <= MAX_SKILL_DESCRIPTION_CHARS,
            "A skill description may be at most {MAX_SKILL_DESCRIPTION_CHARS} characters"
        );
        anyhow::ensure!(
            !has_control(description, true),
            "A skill description may not contain control characters"
        );
        anyhow::ensure!(
            self.rationale.chars().count() <= MAX_SKILL_RATIONALE_CHARS,
            "A skill rationale may be at most {MAX_SKILL_RATIONALE_CHARS} characters"
        );
        anyhow::ensure!(
            !has_control(&self.rationale, true),
            "A skill rationale may not contain control characters"
        );
        anyhow::ensure!(!self.steps.is_empty(), "A skill needs at least one step");
        anyhow::ensure!(
            self.steps.len() <= MAX_SKILL_STEPS,
            "A skill may hold at most {MAX_SKILL_STEPS} steps"
        );
        for (index, step) in self.steps.iter().enumerate() {
            let position = index + 1;
            anyhow::ensure!(
                !step.tool.trim().is_empty(),
                "Step {position} does not name a tool"
            );
            anyhow::ensure!(
                step.arguments.is_object(),
                "Step {position} must pass an object of arguments to {}",
                step.tool
            );
            anyhow::ensure!(
                step.note.chars().count() <= MAX_SKILL_STEP_NOTE_CHARS,
                "The note on step {position} may be at most {MAX_SKILL_STEP_NOTE_CHARS} characters"
            );
            anyhow::ensure!(
                !has_control(&step.note, true),
                "The note on step {position} may not contain control characters"
            );
        }
        Ok(())
    }
}

/// Whether a stored text carries control characters.
///
/// Newlines and tabs are allowed where a sentence may wrap, and nowhere else:
/// a name is one line, and a stray carriage return in it would render as a
/// broken label rather than as text.
fn has_control(text: &str, allow_line_breaks: bool) -> bool {
    text.chars()
        .any(|ch| ch.is_control() && !(allow_line_breaks && matches!(ch, '\n' | '\t')))
}
