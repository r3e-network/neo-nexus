use super::*;
use crate::config::network_magic;
use crate::types::{Network, NodeType};
use crate::{
    core::{node::NodeStatus, node_health::NodeChainView},
    observe::{
        Derived, Evidence, HealthState, NextStep, NodeHealth, NodeSample, Observation,
        ReferenceHead,
    },
    rpc_health::RpcHealthMonitorPolicy,
};
use serde_json::{json, Value};

fn render(node: &NodeConfig, view: Option<&NodeChainView>, now: u64) -> String {
    let detail = view.map(|view| NodeChainDetail {
        earlier: Vec::new(),
        view: view.clone(),
        monitor: Some(RpcHealthMonitorPolicy::enabled_default()),
        network: Default::default(),
        last_process_change: None,
    });
    super::render(node, detail.as_ref(), now, None)
}

fn node(network: Network) -> NodeConfig {
    NodeConfig {
        id: "private-fixture".into(),
        name: "<script>private-fixture</script>".into(),
        node_type: NodeType::NeoRs,
        network,
        binary_path: "private-fixture".into(),
        args: vec!["private-fixture".into()],
        runtime_version: "latest".into(),
        storage_engine: NodeType::NeoRs.default_storage_engine(),
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
        status: NodeStatus::Running,
        pid: None,
    }
}

fn known<T>(value: T) -> Observation<T> {
    Observation::Known(value, Evidence::recorded("sample", "result", "", "", 100))
}

fn view(node: &NodeConfig) -> NodeChainView {
    let mut sample = NodeSample::not_observable(&node.id, 100);
    sample.endpoint = crate::rpc_health::node_rpc_endpoint(node);
    sample.block_height = known(101);
    sample.header_height = known(104);
    sample.head_ok = true;
    NodeChainView {
        node_id: node.id.clone(),
        latest: Some(sample),
        health: None,
        derived: Derived::default(),
        reference: ReferenceHead::SelfOnly,
    }
}

#[test]
fn only_public_n3_neo_rs_nodes_preview_an_operator_plan() {
    let manifest: Value = serde_json::from_str(include_str!("node-diagnose.v1.json")).unwrap();
    assert_eq!(manifest["schema"], "neoos.intent.plan/v1");
    let entries = manifest["plans"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["intent"] == "node.diagnose")
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 1);
    let entry = entries[0];
    assert_eq!(entry["networks"], json!(["mainnet", "testnet"]));
    assert_eq!(entry["audience"], "operator");
    for (network, label) in [(Network::Mainnet, "mainnet"), (Network::Testnet, "testnet")] {
        let node = node(network);
        let expected = json!({
            "schema": manifest["schema"], "intent": entry["intent"],
            "network": label, "chain": "n3", "mode": "read_only",
            "steps": entry["steps"],
            "canSign": false, "canBroadcast": false, "canExecute": false, "audience": entry["audience"]
        });
        assert_eq!(plan(&node), Some(expected.clone()));
        let panel = render(&node, None, 100);
        assert!(panel.contains(&format!("N3 · {label} · Read only")));
        assert!(panel.contains(&html::escape(&format!("{expected:#}"))));
        assert!(panel.contains("No sample"));
        for forbidden in [
            "private-fixture",
            "127.0.0.1",
            "<script",
            "<form",
            "href=",
            "<button",
            "style=",
            "Healthy",
        ] {
            assert!(!panel.contains(forbidden));
        }
    }
    assert!(render(&node(Network::Private), None, 100).is_empty());
    let mut other = node(Network::Mainnet);
    for client in [
        NodeType::NeoXGeth,
        NodeType::NeoXReth,
        NodeType::NeoCli,
        NodeType::NeoGo,
    ] {
        other.node_type = client;
        assert!(render(&other, None, 100).is_empty());
    }
}

#[test]
fn same_sample_distinguishes_missing_peers_from_zero_and_local_headers_from_peer_height() {
    let node = node(Network::Testnet);
    let mut chain = view(&node);
    chain.derived.peers_connected = Some(9);
    let panel = render(&node, Some(&chain), 110);
    assert!(panel.contains("Recorded 10s before page load"));
    assert!(panel.contains("1970-01-01T00:01:40Z"));
    assert!(panel.contains("Block index</dt><dd>100</dd>"));
    assert!(panel.contains("Header index</dt><dd>103</dd>"));
    assert!(panel.contains("Network identity unverified"));
    assert!(panel.contains("Peer count unavailable"));
    assert!(!panel.contains("127.0.0.1"));
    assert!(!panel.contains("private-fixture"));
    chain.latest.as_mut().unwrap().peers_connected = known(0);
    assert!(render(&node, Some(&chain), 110).contains("Check peer connectivity"));
    chain.latest.as_mut().unwrap().peers_connected = known(2);
    chain.derived.observed_magic = Some(u64::from(network_magic(Network::Testnet)));
    assert!(render(&node, Some(&chain), 110).contains("Network identity unverified"));
    chain.latest.as_mut().unwrap().observed_magic =
        known(u64::from(network_magic(Network::Testnet)));
    let panel = render(&node, Some(&chain), 110);
    assert!(panel.contains("gap is closing"));
    assert!(panel.contains("Local header gap is 3"));
    assert!(panel.contains("sync.next_check"));
    assert!(panel.contains("sync.peer_gap_blocks"));
    assert!(!panel.contains("unverified"));
    chain.latest.as_mut().unwrap().header_height = known(100);
    assert!(render(&node, Some(&chain), 110).contains("Headers trail blocks"));
    chain.latest.as_mut().unwrap().header_height = known(101);
    assert!(render(&node, Some(&chain), 110).contains("independent tip"));
    chain.latest.as_mut().unwrap().block_height = known(0);
    assert!(render(&node, Some(&chain), 110).contains("Check the RPC block count"));
}

#[test]
fn a_local_drop_outweighs_agreeing_indices_until_the_higher_reading_expires() {
    for network in [Network::Mainnet, Network::Testnet] {
        let node = node(network);
        let mut view = view(&node);
        let sample = view.latest.as_mut().unwrap();
        sample.block_height = known(179);
        sample.header_height = known(179);
        sample.peers_connected = known(6);
        sample.observed_magic = known(u64::from(network_magic(network)));
        let mut low = sample.clone();
        low.sampled_at_unix = 70;
        let mut peak = low.clone();
        peak.sampled_at_unix = 40;
        peak.block_height = known(211);
        peak.header_height = known(211);
        view.derived.height_regressed = Some((211, 179));
        let mut detail = NodeChainDetail {
            earlier: vec![low, peak],
            view,
            monitor: Some(RpcHealthMonitorPolicy::enabled_default()),
            network: Default::default(),
            last_process_change: None,
        };
        let panel = super::render(&node, Some(&detail), 101, None);
        assert!(panel.contains("Block index 178 is below an earlier reading of 210"));
        assert!(panel.contains("compare the tip by hash"));
        assert!(!panel.contains("Local indices agree"));
        assert!(panel.contains("data-sample-ttl=\"30\""));
        assert!(panel.contains("data-earlier-reading"));
        assert!(panel.contains("data-sample-ttl=\"90\""));
        detail.view.health = Some(NodeHealth {
            node_id: node.id.clone(),
            state: HealthState::Stalled,
            since_unix: 100,
            evaluated_at_unix: 100,
            reason: "confirmed stall".into(),
            scope: None,
            cause: None,
            next: NextStep::here("Read", "/logs"),
        });
        assert!(
            !super::render(&node, Some(&detail), 101, None).contains("below an earlier reading")
        );
        detail.view.health = None;
        let expired = super::render(&node, Some(&detail), 131, None);
        assert!(!expired.contains("below an earlier reading"));
        assert!(expired.contains("Block index</dt><dd>178"));
        let restarted = super::render(&node, Some(&detail), 101, Some(40));
        assert!(!restarted.contains("below an earlier reading"));
        let previous = detail.earlier[0].clone();
        detail.earlier[0].block_height = known(191);
        detail.earlier[0].header_height = known(191);
        let nearby = super::render(&node, Some(&detail), 101, None);
        assert!(nearby.contains("earlier reading of 190"));
        assert!(nearby.contains("data-sample-ttl=\"60\""));
        detail.earlier[0] = previous.clone();
        detail.earlier[0].observed_magic = known(1);
        assert!(
            !super::render(&node, Some(&detail), 101, None).contains("below an earlier reading")
        );
        detail.earlier[0] = previous;
        detail.earlier[1].observed_magic =
            Observation::Unknown(crate::observe::NotSampled::NotRecorded);
        assert!(
            !super::render(&node, Some(&detail), 101, None).contains("below an earlier reading")
        );
        detail.earlier[1].observed_magic = known(u64::from(network_magic(network)));
        detail.view.latest.as_mut().unwrap().peers_connected = known(0);
        let isolated = super::render(&node, Some(&detail), 101, None);
        assert!(isolated.contains("Check peer connectivity"));
        assert!(!isolated.contains("below an earlier reading"));
        detail.view.latest.as_mut().unwrap().header_height = known(178);
        assert!(super::render(&node, Some(&detail), 101, None).contains("Headers trail blocks"));
    }
}

#[test]
fn failed_head_disabled_rpc_and_another_nodes_sample_never_offer_indices() {
    let mut node = node(Network::Testnet);
    let mut chain = view(&node);
    chain.latest.as_mut().unwrap().head_ok = false;
    let panel = render(&node, Some(&chain), 110);
    assert!(!panel.contains("Block index"));
    assert!(panel.contains("No usable block count in the latest sample"));
    assert!(panel.contains("Check the RPC endpoint"));
    chain.latest.as_mut().unwrap().head_ok = true;
    chain.latest.as_mut().unwrap().node_id = "another".into();
    assert!(render(&node, Some(&chain), 110).contains("No sample"));
    node.rpc_port = 0;
    let panel = render(&node, Some(&view(&node)), 110);
    assert!(!panel.contains("Block index"));
    assert!(panel.contains("RPC is disabled"));
}

#[test]
fn fresh_by_age_but_from_before_startup_is_not_current() {
    let node = node(Network::Testnet);
    let mut chain = view(&node);
    for state in [HealthState::Stopped, HealthState::Starting] {
        chain.health = Some(NodeHealth {
            node_id: node.id.clone(),
            state,
            since_unix: 101,
            evaluated_at_unix: 105,
            reason: "private-fixture".into(),
            scope: None,
            cause: None,
            next: NextStep::here("restart", "/private-fixture"),
        });
        let panel = render(&node, Some(&chain), 110);
        assert!(!panel.contains("Block index"));
        assert!(!panel.contains("private-fixture"));
        let saved = chain.health.as_mut().unwrap();
        saved.evaluated_at_unix = 111;
        let panel = render(&node, Some(&chain), 110);
        assert!(panel.contains("Check the clocks"));
        assert!(!panel.contains("Block index"));
        let saved = chain.health.as_mut().unwrap();
        saved.evaluated_at_unix = 105;
        saved.node_id = "other".into();
        assert!(render(&node, Some(&chain), 110).contains("Block index"));
    }
}

#[test]
fn old_endpoint_wrong_network_or_clock_cannot_supply_comparable_indices() {
    let mut node = node(Network::Testnet);
    let mut chain = view(&node);
    assert!(render(&node, Some(&chain), 99).contains("future"));
    chain.latest.as_mut().unwrap().observed_magic =
        known(u64::from(network_magic(Network::Mainnet)));
    chain.derived.observed_magic = Some(u64::from(network_magic(Network::Testnet)));
    let mismatch = render(&node, Some(&chain), 100);
    assert!(mismatch.contains("The last network reading differs from the selected network"));
    assert!(!mismatch.contains("Block index"));
    node.rpc_port += 1;
    assert!(render(&node, Some(&chain), 100).contains("No sample"));
    node.rpc_port -= 1;
    chain.node_id = "other".into();
    assert!(render(&node, Some(&chain), 100).contains("No sample"));
    node.status = NodeStatus::Stopped;
    assert!(render(&node, Some(&chain), 100).contains("not running"));
}

#[test]
fn samples_expire_with_the_monitor_and_cannot_outlive_disabled_or_unknown_settings() {
    let node = node(Network::Testnet);
    let mut detail = NodeChainDetail {
        earlier: Vec::new(),
        view: view(&node),
        monitor: None,
        network: Default::default(),
        last_process_change: None,
    };
    for (interval, lifetime) in [(0, 45), (10, 45), (30, 90), (120, 360), (u64::MAX, 10_800)] {
        detail.monitor = Some(RpcHealthMonitorPolicy {
            enabled: true,
            interval_seconds: interval,
        });
        let preview = |age: u64| super::render(&node, Some(&detail), 100 + age, None);
        assert!(preview(lifetime - 1).contains("Block index"));
        assert!(preview(lifetime).contains("Block index"));
        assert!(preview(lifetime).contains(r#"data-sample-ttl="1""#));
        assert!(!preview(lifetime + 1).contains("Block index"));
        assert!(preview(lifetime + 1).contains("fresh sample"));
    }
    for policy in [
        None,
        Some(RpcHealthMonitorPolicy {
            enabled: false,
            interval_seconds: 30,
        }),
    ] {
        detail.monitor = policy;
        let panel = super::render(&node, Some(&detail), 100, None);
        assert!(!panel.contains("Block index"));
    }
}

#[test]
fn earlier_identity_expires_independently_and_never_verifies_a_different_network() {
    let node = node(Network::Testnet);
    let mut detail = NodeChainDetail {
        earlier: Vec::new(),
        view: view(&node),
        monitor: Some(RpcHealthMonitorPolicy::enabled_default()),
        network: Default::default(),
        last_process_change: None,
    };
    detail.view.latest.as_mut().unwrap().sampled_at_unix = 1000;
    let matching = u64::from(network_magic(node.network));
    let other = u64::from(network_magic(Network::Mainnet));
    for (age, expected) in [
        (899, "Last network match"),
        (900, "Last network match"),
        (901, "Network identity unverified"),
    ] {
        detail.network.prior = Some((matching, 1010 - age));
        let panel = super::render(&node, Some(&detail), 1010, None);
        assert!(panel.contains(expected));
        assert!(panel.contains("Block index"));
        assert!(!panel.contains("Network matched in this sample"));
    }
    detail.network.prior = Some((other, 990));
    let panel = super::render(&node, Some(&detail), 1010, None);
    assert!(panel.contains("The last network reading differs from the selected network"));
    assert!(!panel.contains("Block index"));
    let restarted = super::render(&node, Some(&detail), 1010, Some(990));
    assert!(restarted.contains("Network identity unverified"));
    assert!(restarted.contains("Block index"));
    let waiting = super::render(&node, Some(&detail), 1010, Some(1000));
    assert!(!waiting.contains("Block index"));
    detail.view.latest.as_mut().unwrap().observed_magic = known(matching);
    assert!(
        super::render(&node, Some(&detail), 1010, None).contains("Network matched in this sample")
    );
}

#[test]
fn fleet_probe_labels_check_the_record_identity_and_endpoint_even_when_the_map_key_matches() {
    use crate::{
        rpc_health::{RpcHealthRecord, RpcHealthStatus},
        web::fleet::Fleet,
    };
    let mut target = node(Network::Testnet);
    let mut row = RpcHealthRecord {
        id: 1,
        checked_at_unix: 1,
        node_id: "other".into(),
        node_name: target.name.clone(),
        endpoint: crate::rpc_health::node_rpc_endpoint(&target),
        status: RpcHealthStatus::Healthy,
        version: None,
        block_count: Some(121),
        message: String::new(),
    };
    let label = |node: &NodeConfig, row: &RpcHealthRecord| {
        Fleet::from_parts(
            vec![node.clone()],
            &std::collections::BTreeMap::from([(node.id.clone(), row.clone())]),
        )
        .rows[0]
            .rpc_health
            .clone()
    };
    assert_eq!(label(&target, &row), "no probe yet");
    row.node_id = target.id.clone();
    assert_eq!(label(&target, &row), "healthy · block 121");
    target.rpc_port += 1;
    assert_eq!(label(&target, &row), "no probe yet");
    target.rpc_port = 0;
    assert_eq!(label(&target, &row), "disabled");
}

#[test]
fn fleet_alerts_require_current_evidence_but_process_failures_need_no_block() {
    let mut node = node(Network::Testnet);
    let mut chain = view(&node);
    chain.health = Some(NodeHealth {
        node_id: node.id.clone(),
        state: HealthState::Stalled,
        since_unix: 1,
        evaluated_at_unix: 102,
        reason: "old assessment".into(),
        scope: None,
        cause: None,
        next: NextStep::here("Read", "/logs"),
    });
    let mut detail = NodeChainDetail {
        earlier: Vec::new(),
        view: chain,
        monitor: Some(RpcHealthMonitorPolicy {
            enabled: true,
            interval_seconds: 15,
        }),
        network: Default::default(),
        last_process_change: None,
    };
    let badge = |node: &NodeConfig, detail: &NodeChainDetail, now| {
        crate::web::chain_state_view::fleet_cells(node, Some(detail), now).0
    };
    assert!(badge(&node, &detail, 104).contains("Stalled"));
    for at in [99, 105] {
        detail.view.health.as_mut().unwrap().evaluated_at_unix = at;
        assert!(
            badge(&node, &detail, 104).contains("No current verdict"),
            "at {at}"
        );
    }
    detail.view.health.as_mut().unwrap().evaluated_at_unix = 102;
    detail.view.latest.as_mut().unwrap().observed_magic =
        known(u64::from(network_magic(Network::Mainnet)));
    assert!(badge(&node, &detail, 104).contains("No current verdict"));
    detail.view.latest = None;
    for at in [102, 103] {
        detail.last_process_change = Some(at);
        for state in [
            HealthState::Stalled,
            HealthState::Stopped,
            HealthState::Unreachable,
        ] {
            detail.view.health.as_mut().unwrap().state = state;
            assert!(
                badge(&node, &detail, 104).contains("No current verdict"),
                "{state:?}"
            );
        }
    }
    detail.last_process_change = Some(101);
    for (status, state) in [
        (NodeStatus::Running, HealthState::Unreachable),
        (NodeStatus::Error, HealthState::Unreachable),
        (NodeStatus::Starting, HealthState::Starting),
        (NodeStatus::Running, HealthState::Starting),
        (NodeStatus::Stopped, HealthState::Stopped),
    ] {
        node.status = status;
        detail.view.health.as_mut().unwrap().state = state;
        let shown = badge(&node, &detail, 147);
        assert!(
            shown.contains(state.label()) && shown.contains("data-sample-ttl=\"1\""),
            "{shown}"
        );
        assert!(badge(&node, &detail, 148).contains("No current verdict"));
    }
    node.status = NodeStatus::Running;
    assert!(badge(&node, &detail, 104).contains("No current verdict"));
    detail.view.health.as_mut().unwrap().state = HealthState::Unreachable;
    detail.view.latest = view(&node).latest;
    let failed = detail.view.latest.as_mut().unwrap();
    failed.head_ok = false;
    failed.sampled_at_unix = 102;
    assert!(badge(&node, &detail, 104).contains("Unreachable"));
    node.rpc_port += 1;
    assert!(badge(&node, &detail, 104).contains("No current verdict"));
}

#[test]
fn a_reversed_verdict_clock_cannot_validate_health_or_revive_an_earlier_process() {
    let node = node(Network::Testnet);
    let view = view(&node);
    let mut health = NodeHealth {
        node_id: node.id.clone(),
        state: HealthState::Healthy,
        since_unix: 101,
        evaluated_at_unix: 101,
        reason: "fixture".into(),
        scope: None,
        cause: None,
        next: NextStep::here("Read", "/logs"),
    };
    let read = |status: Option<&NodeHealth>| {
        crate::web::node_diagnosis::reading(
            &node,
            view.latest.as_ref(),
            Some(RpcHealthMonitorPolicy::enabled_default()),
            status,
            None,
            Default::default(),
            105,
        )
    };
    let row = read(None).unwrap();
    for state in [HealthState::Healthy, HealthState::Degraded] {
        health.state = state;
        for since in [100, 101, 102, 225] {
            health.since_unix = since;
            assert_eq!(row.covers_verdict(&node, &health, 105), since <= 101);
        }
    }
    for state in [HealthState::Starting, HealthState::Stopped] {
        health.state = state;
        for (since, evaluated, available) in [
            (99, 98, true),
            (100, 98, false),
            (101, 98, false),
            (225, 98, false),
            (99, 225, false),
        ] {
            health.since_unix = since;
            health.evaluated_at_unix = evaluated;
            assert_eq!(read(Some(&health)).is_ok(), available);
        }
    }
}

#[test]
fn counts_are_checked_before_conversion_to_report_indices() {
    let index = |count: Option<&u64>| neo_n3::exact_index(NodeType::NeoRs, count);
    assert_eq!(index(None), None);
    assert_eq!(index(Some(&0)), None);
    assert_eq!(index(Some(&1)), Some(0));
    assert_eq!(index(Some(&u64::from(u32::MAX))), None);
    assert_eq!(index(Some(&(1_u64 << 32))), Some(u32::MAX));
    assert_eq!(index(Some(&((1_u64 << 32) + 1))), None);
    assert_eq!(index(Some(&u64::MAX)), None);
}
