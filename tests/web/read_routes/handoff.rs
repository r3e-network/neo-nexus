use super::super::assistant::Chat;
use super::{replies::cli, *};

#[test]
fn guarded_handoff_checks_live_history_and_binds_the_chat_approval() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, old) = replica(&server, &repo, "primary", 28601);
    let (b, peer) = replica(&server, &repo, "peer", 28602);
    let (c, next) = replica(&server, &repo, "new", 28603);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    let routes = || run("--read-routes-json", &[], true);
    let chat = Chat::new(&server, &a);
    peer.lock().unwrap().no_root = true;
    run("--create-guarded-route-json", &["team", &a, &b], false);
    assert_eq!(routes(), json!([]));
    peer.lock().unwrap().no_root = false;
    let key = chat.propose("创建保护路由 team peer");
    assert_eq!(routes(), json!([]));
    assert!(chat.confirm(&key).contains("已应用"));
    let pin = routes();
    assert_eq!(pin[0]["guard"]["witness_id"], b);
    let plan = run("--plan-route-handoff-json", &["team", &a, &b], true);
    assert_eq!(plan["witness"]["id"], a);
    assert_eq!(plan["target"]["id"], b);
    assert_eq!(plan["moves_signer"], false);
    assert!(chat.ask("预览保护切换 team new").contains("仅预览"));
    assert_eq!(routes(), pin);
    let approval = chat.propose("切换保护路由 team new");
    repo.update_node_status(&c, NodeStatus::Stopped, None)
        .unwrap();
    chat.confirm(&approval);
    assert_eq!(routes(), pin);
    repo.update_node_status(&c, NodeStatus::Running, None)
        .unwrap();
    for chain in [&old, &peer, &next] {
        chain.lock().unwrap().tip = 14;
    }
    let switch = |ok| run("--handoff-read-route-json", &["team", &a, &c], ok);
    next.lock().unwrap().tip = 13;
    switch(false);
    next.lock().unwrap().tip = 14;
    for chain in [&old, &next, &peer] {
        chain.lock().unwrap().bad_root = Some(12);
        switch(false);
        assert_eq!(routes(), pin);
        chain.lock().unwrap().bad_root = None;
    }
    next.lock().unwrap().other_chain = true;
    switch(false);
    next.lock().unwrap().other_chain = false;
    let key = chat.propose("切换保护路由 team new");
    let check = run("--route-query-json", &["team", "getblockcount"], true);
    assert_eq!(check["checkpoint"], 14);
    assert!(chat.confirm(&key).contains("已变化"));
    assert_eq!(routes()[0]["node_id"], a);
    let key = chat.propose("切换保护路由 team new");
    assert!(chat.confirm(&key).contains("已应用"));
    let after = routes();
    assert_eq!(after[0]["guard"], pin[0]["guard"]);
    assert_eq!(after[0]["node_id"], c);
    assert_eq!(after[0]["height"], 14);
    switch(false);
    assert_eq!(
        run(
            "--route-query-json",
            &["team", "getblockhash", "[12]"],
            true
        )["target"],
        c
    );
    assert!(repo
        .list_nodes()
        .unwrap()
        .iter()
        .all(|n| n.status.is_running()));
}

#[test]
fn guarded_handoff_web_and_offline_recovery_keep_an_independent_witness() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, _) = replica(&server, &repo, "primary", 28611);
    let (b, _) = replica(&server, &repo, "witness", 28612);
    let (c, standby) = replica(&server, &repo, "reserve", 28613);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).unwrap();
    let url = format!("{base}/compare");
    let submit = |body: &str, ok: bool| {
        let response = post_form_as(&http, &session, &url, body);
        assert_eq!(response.status(), 303);
        let location = response.header("location").unwrap();
        assert_eq!(location.contains("flash_kind=danger"), !ok, "{location}");
    };
    let create = format!("action=create_guarded&name=r&left={b}&right={a}");
    submit(&create, true);
    submit(&create, false);
    let page = get_page(&http, &session, &url).into_string().unwrap();
    assert!(
        page.contains("Switch with witness checks")
            && page.contains("current target becomes witness")
    );
    let swap = format!("action=handoff&name=r&left={a}&right={b}&witness={b}");
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 10,
    })
    .unwrap();
    let pin = run("--guard-read-route-json", &["r", &a, &b, &c], true);
    submit(&swap, false);
    let approved = format!("{swap}&standby={c}");
    standby.lock().unwrap().bad_root = Some(10);
    submit(&approved, false);
    assert_eq!(run("--read-routes-json", &[], true)[0], pin);
    standby.lock().unwrap().bad_root = None;
    submit(&approved, true);
    let now = run("--read-routes-json", &[], true);
    assert_eq!(now[0]["guard"]["witness_id"], a);
    assert_eq!(now[0]["guard"]["standby_id"], c);
    assert_eq!(now[0]["node_id"], b);
    repo.update_node_status(&b, NodeStatus::Stopped, None)
        .unwrap();
    run("--handoff-read-route-json", &["r", &b, &a], false);
    let after = run("--handoff-read-route-json", &["r", &b, &c], true);
    assert_eq!(after["guard"]["witness_id"], a);
    assert!(after["guard"]["standby_id"].is_null());
    assert_eq!(after["node_id"], c);
    let result = run("--route-query-json", &["r", "getblockhash", "[5]"], true);
    assert_eq!(result["assurance"], "paired_indexed");
    assert_eq!(result["target"], c);
    assert_eq!(result["witness"], a);
}
