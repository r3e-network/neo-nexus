//! A backup has to bring back the copilot it was taken with.
//!
//! The agent registration and the procedures stored for a node live in their
//! own tables, and the backup schema did not know about them. An operator who
//! enrolled an agent, let it write down procedures, exported a workspace and
//! restored it after a disk loss got the fleet back with the copilot silently
//! un-enrolled and everything it had been taught erased — and the import
//! summary reported the nodes and plugin states as fully restored, because no
//! counter existed that could come back zero.
//!
//! The one thing that does not come back is the autonomous-healing grant. An
//! archive is a file: handing a machine the authority to restart a validator
//! back is a decision an operator makes on the restored workspace, not one a
//! file makes for them.

use neo_nexus::agents::{
    HermesAgentAssociation, HermesSkill, HermesSkillOrigin, HermesSkillSave, HermesSkillState,
    HermesSkillStep,
};

use super::*;

/// The shared `create_node` helper puts every node on 10332, and a backup
/// that carried two nodes on one port is refused, so this fleet needs its own.
fn node_on(repo: &Repository, name: &str, offset: u16) -> String {
    repo.create_node(NewNode {
        name: name.to_string(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: PathBuf::from("/usr/local/bin/node"),
        args: Vec::new(),
        runtime_version: "latest".to_string(),
        storage_engine: NodeType::NeoGo.default_storage_engine(),
        rpc_port: 10332 + offset * 10,
        p2p_port: 10333 + offset * 10,
        ws_port: Some(10334 + offset * 10),
    })
    .unwrap()
    .id
}

fn a_procedure(node_id: &str, id: &str, name: &str, state: HermesSkillState) -> HermesSkill {
    HermesSkill {
        id: id.to_string(),
        node_id: node_id.to_string(),
        name: name.to_string(),
        description: "Read the node, restart it when it is stuck, then read it again.".to_string(),
        steps: vec![
            HermesSkillStep {
                tool: "get_node_status".to_string(),
                arguments: serde_json::json!({}),
                note: "look before acting".to_string(),
            },
            HermesSkillStep {
                tool: "restart_node".to_string(),
                arguments: serde_json::json!({ "reason": "stuck" }),
                note: String::new(),
            },
        ],
        origin: HermesSkillOrigin::Agent,
        state,
        rationale: "Three stalls in one day, each cleared by a restart.".to_string(),
        created_at_unix: 1_800_000_001,
        updated_at_unix: 1_800_000_002,
        use_count: 3,
        helped_count: 2,
        last_used_at_unix: Some(1_800_000_003),
    }
}

fn enrolled(node_id: &str, autonomous_healing: bool) -> HermesAgentAssociation {
    HermesAgentAssociation {
        node_id: node_id.to_string(),
        enabled: true,
        autonomous_healing,
        last_heartbeat_unix: Some(1_800_000_004),
        agent_version: "0.5.0".to_string(),
        recorded: true,
    }
}

fn save_procedure(repo: &Repository, procedure: &HermesSkill) {
    assert!(matches!(
        repo.save_hermes_skill(procedure).unwrap(),
        HermesSkillSave::Saved
    ));
}

/// Export with an enrolled agent and two procedures, import into an empty
/// workspace, and read both back out of the target — not out of the backup
/// struct, which would only prove serialisation.
#[test]
fn an_agent_and_its_procedures_survive_a_round_trip_without_the_healing_grant() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node_id = node_on(&source, "copilot-01", 0);
    let plain_id = node_on(&source, "relay-01", 1);
    source.save_hermes_agent(&enrolled(&node_id, true)).unwrap();
    save_procedure(
        &source,
        &a_procedure(
            &node_id,
            "skill-restart",
            "Restart when stuck",
            HermesSkillState::Enabled,
        ),
    );
    save_procedure(
        &source,
        &a_procedure(
            &node_id,
            "skill-probe",
            "Probe the peers",
            HermesSkillState::Proposed,
        ),
    );

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_005).unwrap();
    assert_eq!(backup.schema_version, 8);
    let exported = backup.nodes.iter().find(|node| node.id == node_id).unwrap();
    assert!(exported
        .agent
        .as_ref()
        .is_some_and(|agent| agent.autonomous_healing));
    assert_eq!(exported.skills.len(), 2);
    let untouched = backup
        .nodes
        .iter()
        .find(|node| node.id == plain_id)
        .unwrap();
    assert!(untouched.agent.is_none());
    assert!(untouched.skills.is_empty());

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.agent_count, 1);
    assert_eq!(imported.healing_grant_withheld_count, 1);
    assert_eq!(imported.skill_count, 2);

    let agent = target.load_hermes_agent(&node_id).unwrap().unwrap();
    assert!(agent.enabled);
    assert!(
        !agent.autonomous_healing,
        "a restore must not hand a machine the authority to restart a node back"
    );
    assert!(
        agent.last_heartbeat_unix.is_none(),
        "the archive's heartbeat is a report from an agent this workspace never heard from"
    );
    assert!(
        agent.agent_version.is_empty(),
        "a version no agent on this host ever sent is a measurement this workspace never took"
    );
    assert!(target.load_hermes_agent(&plain_id).unwrap().is_none());

    let procedures = target.list_hermes_skills(&node_id).unwrap();
    assert_eq!(procedures.len(), 2);
    let enabled = procedures
        .iter()
        .find(|skill| skill.id == "skill-restart")
        .unwrap();
    assert_eq!(enabled.state, HermesSkillState::Enabled);
    assert_eq!(enabled.origin, HermesSkillOrigin::Agent);
    assert_eq!(
        enabled.description,
        "Read the node, restart it when it is stuck, then read it again."
    );
    assert_eq!(enabled.steps.len(), 2);
    assert_eq!(enabled.steps[0].tool, "get_node_status");
    assert_eq!(enabled.steps[0].note, "look before acting");
    assert_eq!(enabled.steps[1].tool, "restart_node");
    assert_eq!(enabled.steps[1].arguments["reason"], "stuck");
    assert_eq!(
        enabled.rationale,
        "Three stalls in one day, each cleared by a restart."
    );
    assert_eq!(enabled.use_count, 3);
    assert_eq!(enabled.helped_count, 2);
    assert_eq!(enabled.last_used_at_unix, Some(1_800_000_003));
    let proposed = procedures
        .iter()
        .find(|skill| skill.id == "skill-probe")
        .unwrap();
    assert_eq!(proposed.state, HermesSkillState::Proposed);
    assert!(target.list_hermes_skills(&plain_id).unwrap().is_empty());
}

/// A second restore of the same archive must leave what the archive says, not
/// the union of the archive and whatever the target accumulated in between —
/// and a grant the operator made on the target is the archive's to replace,
/// not its own to keep.
#[test]
fn a_second_restore_replaces_what_the_target_held() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node_id = node_on(&source, "copilot-01", 0);
    source
        .save_hermes_agent(&enrolled(&node_id, false))
        .unwrap();
    save_procedure(
        &source,
        &a_procedure(
            &node_id,
            "skill-archive",
            "Restart when stuck",
            HermesSkillState::Enabled,
        ),
    );
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_006).unwrap();

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    WorkspaceBackupImporter::import(&target, &backup).unwrap();
    // The operator grants healing again, and the agent writes another one.
    target.save_hermes_agent(&enrolled(&node_id, true)).unwrap();
    save_procedure(
        &target,
        &a_procedure(
            &node_id,
            "skill-target",
            "Probe the peers",
            HermesSkillState::Rejected,
        ),
    );

    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.agent_count, 1);
    assert_eq!(
        imported.healing_grant_withheld_count, 0,
        "the archive held no grant to withhold"
    );
    assert_eq!(imported.skill_count, 1);

    let agent = target.load_hermes_agent(&node_id).unwrap().unwrap();
    assert!(
        !agent.autonomous_healing,
        "the target's own grant is not the archive's to keep"
    );
    assert!(
        agent.last_heartbeat_unix.is_none(),
        "the target's own heartbeat is a report this workspace no longer has an agent for"
    );
    assert!(agent.agent_version.is_empty());
    let procedures = target.list_hermes_skills(&node_id).unwrap();
    assert_eq!(procedures.len(), 1, "a second restore must not accumulate");
    assert_eq!(procedures[0].id, "skill-archive");
}

/// A backup taken before agents were carried has neither field. It must still
/// restore, with no agent and no procedures rather than an error.
#[test]
fn an_archive_written_before_agents_were_carried_still_restores() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node_id = node_on(&source, "copilot-01", 0);
    source.save_hermes_agent(&enrolled(&node_id, true)).unwrap();
    save_procedure(
        &source,
        &a_procedure(
            &node_id,
            "skill-restart",
            "Restart when stuck",
            HermesSkillState::Enabled,
        ),
    );

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_007).unwrap();
    let mut json = serde_json::to_value(&backup).unwrap();
    for node in json["nodes"].as_array_mut().unwrap() {
        let object = node.as_object_mut().unwrap();
        object.remove("agent");
        object.remove("skills");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(json).unwrap();

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &legacy).unwrap();
    assert_eq!(imported.agent_count, 0);
    assert_eq!(imported.healing_grant_withheld_count, 0);
    assert_eq!(imported.skill_count, 0);
    assert!(target.load_hermes_agent(&node_id).unwrap().is_none());
    assert!(target.list_hermes_skills(&node_id).unwrap().is_empty());
}

/// `hermes_skills.id` is the primary key of the whole table and the name index
/// is per node and case-insensitive, so an archive that collides on either
/// would fail inside the restore transaction on a constraint error naming
/// nothing an operator can act on. The archive is refused while the message
/// can still say which row is at fault.
#[test]
fn an_archive_whose_procedures_collide_is_refused_before_anything_is_written() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let first = node_on(&source, "copilot-01", 0);
    let second = node_on(&source, "copilot-02", 1);
    save_procedure(
        &source,
        &a_procedure(
            &first,
            "skill-shared",
            "Restart when stuck",
            HermesSkillState::Enabled,
        ),
    );
    save_procedure(
        &source,
        &a_procedure(
            &second,
            "skill-other",
            "Probe the peers",
            HermesSkillState::Enabled,
        ),
    );
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_008).unwrap();

    let mut duplicate_id = backup.clone();
    duplicate_id
        .nodes
        .iter_mut()
        .find(|node| node.id == second)
        .unwrap()
        .skills[0]
        .id = "skill-shared".to_string();
    let error = WorkspaceBackupImporter::validate(&duplicate_id).unwrap_err();
    assert!(
        error.to_string().contains("duplicate backup skill id"),
        "{error}"
    );

    let mut duplicate_name = backup.clone();
    let node = duplicate_name
        .nodes
        .iter_mut()
        .find(|node| node.id == first)
        .unwrap();
    let mut twin = node.skills[0].clone();
    twin.id = "skill-twin".to_string();
    twin.name = node.skills[0].name.to_uppercase();
    node.skills.push(twin);
    let error = WorkspaceBackupImporter::validate(&duplicate_name).unwrap_err();
    assert!(
        error.to_string().contains("duplicate skill name"),
        "{error}"
    );

    let mut unreadable = backup.clone();
    unreadable
        .nodes
        .iter_mut()
        .find(|node| node.id == first)
        .unwrap()
        .skills[0]
        .steps = "not json".to_string();
    let error = WorkspaceBackupImporter::validate(&unreadable).unwrap_err();
    assert!(
        error.to_string().contains("whose steps cannot be read"),
        "{error}"
    );

    let mut unknown_state = backup.clone();
    unknown_state
        .nodes
        .iter_mut()
        .find(|node| node.id == first)
        .unwrap()
        .skills[0]
        .state = "archived".to_string();
    let error = WorkspaceBackupImporter::validate(&unknown_state).unwrap_err();
    assert!(error.to_string().contains("unsupported state"), "{error}");

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    assert!(WorkspaceBackupImporter::import(&target, &duplicate_id).is_err());
    assert!(
        target.list_nodes().unwrap().is_empty(),
        "a refused archive must not have written a single node"
    );
}

/// A procedure an operator reviewed against another build can name a tool
/// this build does not offer. Every path that writes one checks the
/// catalogue — the agent own proposal, the form an operator writes with, and
/// the review that switches one on — and a restore checked none of them, so
/// an archive could hand this workspace a procedure that was switched on and
/// could not run. It lands proposed instead, which is where a procedure this
/// build cannot run belongs, and the count says so.
#[test]
fn an_enabled_procedure_this_build_cannot_run_is_restored_proposed() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node_id = node_on(&source, "copilot-01", 0);
    save_procedure(
        &source,
        &a_procedure(
            &node_id,
            "skill-restart",
            "Restart when stuck",
            HermesSkillState::Enabled,
        ),
    );
    save_procedure(
        &source,
        &a_procedure(
            &node_id,
            "skill-probe",
            "Probe the peers",
            HermesSkillState::Enabled,
        ),
    );

    let mut backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_009).unwrap();
    // The archive was written by a build that offered a tool this one does not.
    let node = backup
        .nodes
        .iter_mut()
        .find(|node| node.id == node_id)
        .unwrap();
    let stored = node
        .skills
        .iter_mut()
        .find(|skill| skill.id == "skill-restart")
        .unwrap();
    stored.steps = serde_json::to_string(&vec![HermesSkillStep {
        tool: "purge_chain_data".to_string(),
        arguments: serde_json::json!({}),
        note: String::new(),
    }])
    .unwrap();

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.skill_count, 2);
    assert_eq!(validation.skill_demoted_count, 1);

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.skill_count, 2);
    assert_eq!(imported.skill_demoted_count, 1);

    let procedures = target.list_hermes_skills(&node_id).unwrap();
    let demoted = procedures
        .iter()
        .find(|skill| skill.id == "skill-restart")
        .unwrap();
    assert_eq!(
        demoted.state,
        HermesSkillState::Proposed,
        "a procedure this build cannot run must not be restored switched on"
    );
    let kept = procedures
        .iter()
        .find(|skill| skill.id == "skill-probe")
        .unwrap();
    assert_eq!(
        kept.state,
        HermesSkillState::Enabled,
        "a procedure this build can run keeps the review it was stored with"
    );
}
