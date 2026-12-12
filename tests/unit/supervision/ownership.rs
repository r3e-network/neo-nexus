use super::*;
use crate::supervisor::{ManagedProcessKind, ManagedProcessSpec};

fn spawn(state: &EngineState, node: &NodeConfig, arg: &str) -> u32 {
    let spec = ManagedProcessSpec {
        id: node.id.clone(),
        kind: ManagedProcessKind::Node,
        label: node.name.clone(),
        binary_path: std::env::current_exe().unwrap(),
        args: vec![arg.into()],
        working_dir: state.data_dir.clone(),
        display_command: "short-lived test process".into(),
    };
    state
        .supervisor()
        .start_process(&spec, state.data_dir.join("child.log"))
        .unwrap()
        .pid
}

#[test]
fn stale_exit_cannot_stop_or_restart_a_replacement() {
    for arg in ["--help", "--unknown-flag-for-test"] {
        let dir = tempfile::tempdir().unwrap();
        let (state, node) = log_collection_state(dir.path());
        let mut engine = LoopState::bootstrap(&state);
        let old = spawn(&state, &node, arg);
        let replacement = old + 1;
        state
            .repository
            .update_node_status(&node.id, NodeStatus::Running, Some(replacement))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.supervisor().is_managing(&node.id) {
            engine.reconcile_exits(&state);
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        let current = state.repository.node_by_name_or_id(&node.id).unwrap();
        assert_eq!(
            (current.status, current.pid),
            (NodeStatus::Running, Some(replacement))
        );
        assert!(!engine.watchdog.has_pending_restart());
        assert!(!state
            .repository
            .list_recent_events(20)
            .unwrap()
            .iter()
            .any(|e| e.kind == EventKind::NodeExited));
    }
}

#[test]
fn shutdown_settles_only_the_owned_generation_and_is_idempotent() {
    for replaced in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (state, node) = log_collection_state(dir.path());
        let pid = spawn(&state, &node, "--help");
        let recorded = if replaced { pid + 1 } else { pid };
        state
            .repository
            .update_node_status(&node.id, NodeStatus::Running, Some(recorded))
            .unwrap();
        state.shutdown_owned().unwrap();
        state.shutdown_owned().unwrap();
        assert!(state.supervisor().managed_node_ids().is_empty());
        let current = state.repository.node_by_name_or_id(&node.id).unwrap();
        let expected = if replaced {
            (NodeStatus::Running, Some(recorded))
        } else {
            (NodeStatus::Stopped, None)
        };
        assert_eq!((current.status, current.pid), expected);
        let events = state.repository.list_recent_events(20).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.kind == EventKind::NodeStopped)
                .count(),
            usize::from(!replaced)
        );
    }
}
