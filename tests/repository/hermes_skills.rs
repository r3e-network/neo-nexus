use crate::*;

use neo_nexus::agents::hermes_skill::{
    HermesSkill, HermesSkillOrigin, HermesSkillSave, HermesSkillState, HermesSkillStep,
};

fn a_node(repository: &Repository, name: &str, rpc_port: u16) -> String {
    repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
        .expect("create node")
        .id
}

fn a_skill(node_id: &str, id: &str, name: &str) -> HermesSkill {
    HermesSkill {
        id: id.to_string(),
        node_id: node_id.to_string(),
        name: name.to_string(),
        description: "Read the node twice before deciding anything".to_string(),
        steps: vec![
            HermesSkillStep {
                tool: "get_node_status".to_string(),
                arguments: serde_json::json!({}),
                note: "first look".to_string(),
            },
            HermesSkillStep {
                tool: "diagnose_node".to_string(),
                arguments: serde_json::json!({}),
                note: String::new(),
            },
        ],
        origin: HermesSkillOrigin::Agent,
        state: HermesSkillState::Proposed,
        rationale: "Two reads in a row catch a node that flaps".to_string(),
        created_at_unix: 1_700_000_000,
        updated_at_unix: 1_700_000_000,
        use_count: 0,
        helped_count: 0,
        last_used_at_unix: None,
    }
}

fn a_workspace() -> (tempfile::TempDir, Repository) {
    let home = tempfile::tempdir().expect("temporary workspace");
    let repository = Repository::open(home.path().join("neonexus.db")).expect("workspace opens");
    (home, repository)
}

#[test]
fn a_skill_is_stored_listed_and_reviewed_for_one_node() {
    let (_home, repository) = a_workspace();
    let node = a_node(&repository, "skills-a", 27_100);
    let other = a_node(&repository, "skills-b", 27_110);

    let skill = a_skill(&node, "skill-1", "Read twice");
    assert_eq!(
        repository.save_hermes_skill(&skill).expect("save skill"),
        HermesSkillSave::Saved
    );

    let stored = repository.list_hermes_skills(&node).expect("list skills");
    assert_eq!(stored, vec![skill.clone()]);
    assert!(
        repository
            .list_hermes_skills(&other)
            .expect("list the other node")
            .is_empty(),
        "a skill belongs to the node it was written for"
    );

    assert!(repository
        .set_hermes_skill_state(&node, "skill-1", HermesSkillState::Enabled, 1_700_000_100)
        .expect("enable"));
    let enabled = repository
        .load_hermes_skill(&node, "skill-1")
        .expect("load")
        .expect("the skill is still there");
    assert_eq!(enabled.state, HermesSkillState::Enabled);
    assert_eq!(enabled.created_at_unix, 1_700_000_000);
    assert_eq!(enabled.updated_at_unix, 1_700_000_100);

    assert!(
        !repository
            .set_hermes_skill_state(&other, "skill-1", HermesSkillState::Disabled, 1_700_000_200)
            .expect("cross-node review"),
        "one node's review must not reach another node's skill"
    );
    assert_eq!(
        repository
            .load_hermes_skill(&node, "skill-1")
            .expect("load")
            .expect("the skill is still there")
            .state,
        HermesSkillState::Enabled
    );
}

#[test]
fn a_second_skill_cannot_take_the_name_of_the_first() {
    let (_home, repository) = a_workspace();
    let node = a_node(&repository, "skills-a", 27_100);
    let other = a_node(&repository, "skills-b", 27_110);

    repository
        .save_hermes_skill(&a_skill(&node, "skill-1", "Read twice"))
        .expect("first skill");
    let clash = repository
        .save_hermes_skill(&a_skill(&node, "skill-2", "read TWICE"))
        .expect("the second save answers");
    assert_eq!(
        clash,
        HermesSkillSave::NameTaken {
            existing: "Read twice".to_string()
        }
    );
    assert_eq!(
        repository.list_hermes_skills(&node).expect("list").len(),
        1,
        "the refused proposal must not have been written"
    );

    assert_eq!(
        repository
            .save_hermes_skill(&a_skill(&other, "skill-3", "Read twice"))
            .expect("the same name on another node"),
        HermesSkillSave::Saved
    );
}

#[test]
fn deleting_a_skill_removes_it_and_frees_its_name() {
    let (_home, repository) = a_workspace();
    let node = a_node(&repository, "skills-a", 27_100);
    let other = a_node(&repository, "skills-b", 27_110);
    repository
        .save_hermes_skill(&a_skill(&node, "skill-1", "Read twice"))
        .expect("save node skill");
    repository
        .save_hermes_skill(&a_skill(&other, "skill-other", "Read twice"))
        .expect("save other node skill");

    assert!(
        repository
            .delete_hermes_skill(&node, "skill-1")
            .expect("delete"),
        "the stored skill is removed"
    );
    assert!(
        repository
            .load_hermes_skill(&node, "skill-1")
            .expect("load")
            .is_none(),
        "the deleted skill is gone"
    );
    assert!(
        !repository
            .delete_hermes_skill(&node, "skill-1")
            .expect("second delete"),
        "deleting a missing skill changes nothing"
    );
    assert!(
        repository
            .load_hermes_skill(&other, "skill-other")
            .expect("load other")
            .is_some(),
        "another node's skill is untouched"
    );
    assert_eq!(
        repository
            .save_hermes_skill(&a_skill(&node, "skill-2", "Read twice"))
            .expect("reuse name"),
        HermesSkillSave::Saved,
        "deleting the old procedure frees its name"
    );
}

#[test]
fn only_an_enabled_skill_counts_as_used() {
    let (_home, repository) = a_workspace();
    let node = a_node(&repository, "skills-a", 27_100);
    repository
        .save_hermes_skill(&a_skill(&node, "skill-1", "Read twice"))
        .expect("save skill");

    assert_eq!(
        repository
            .record_hermes_skill_outcome(&node, "skill-1", true, 1_700_000_100)
            .expect("outcome on a proposal"),
        None,
        "a proposal nobody approved is not in use"
    );

    repository
        .set_hermes_skill_state(&node, "skill-1", HermesSkillState::Enabled, 1_700_000_150)
        .expect("enable");
    assert_eq!(
        repository
            .record_hermes_skill_outcome(&node, "skill-1", true, 1_700_000_200)
            .expect("outcome")
            .expect("counted"),
        (1, 1)
    );
    assert_eq!(
        repository
            .record_hermes_skill_outcome(&node, "skill-1", false, 1_700_000_300)
            .expect("outcome")
            .expect("counted"),
        (2, 1)
    );
    let stored = repository
        .load_hermes_skill(&node, "skill-1")
        .expect("load")
        .expect("the skill is still there");
    assert_eq!(stored.last_used_at_unix, Some(1_700_000_300));

    repository
        .set_hermes_skill_state(&node, "skill-1", HermesSkillState::Rejected, 1_700_000_400)
        .expect("reject");
    assert_eq!(
        repository
            .record_hermes_skill_outcome(&node, "skill-1", true, 1_700_000_500)
            .expect("outcome on a rejected skill"),
        None
    );
    assert_eq!(
        repository
            .load_hermes_skill(&node, "skill-1")
            .expect("load")
            .expect("the skill is still there")
            .use_count,
        2,
        "a rejected skill must not keep accumulating uses"
    );
}

#[test]
fn deleting_a_node_takes_its_skills_with_it() {
    let (_home, repository) = a_workspace();
    let node = a_node(&repository, "skills-a", 27_100);
    repository
        .save_hermes_skill(&a_skill(&node, "skill-1", "Read twice"))
        .expect("save skill");

    repository.delete_node(&node).expect("delete node");
    assert!(repository
        .list_hermes_skills(&node)
        .expect("list after the node is gone")
        .is_empty());
}
