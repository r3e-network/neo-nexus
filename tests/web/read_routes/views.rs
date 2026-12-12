use super::super::assistant::Chat;
use super::{replies::cli, *};

const ADDRESS: &str = "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v";

fn ticket(chat: &Chat) -> String {
    let page = chat.ask("路由回执 group");
    page.split_once("name=\"lookup_ticket\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap()
        .into()
}

#[test]
fn guarded_views_share_one_checkpoint_and_reject_inconsistent_business_replies() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "first", 28701);
    let (b, right) = replica(&server, &repo, "peer", 28702);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--switch-read-route-json", &["group", &b, &a], true);
    run("--route-balance-json", &["group", ADDRESS], false);
    run("--route-governance-json", &["group"], false);
    run("--guard-read-route-json", &["group", &a, &b], true);
    let chat = Chat::new(&server, &a);
    let balance = |ok| run("--route-balance-json", &["group", ADDRESS], ok);
    let incidents = || run("--route-incidents-json", &["group"], true);
    assert_eq!(
        balance(true)["result"],
        json!({"address":ADDRESS,"neo":"17","gas":"7.531"})
    );
    assert!(chat
        .ask(&format!("路由余额 group {ADDRESS}"))
        .contains("17 NEO · 7.531 GAS"));
    for data in [&left, &right] {
        let mut chain = data.lock().unwrap();
        chain.valid_governance = true;
        chain.tip = 12;
    }
    right.lock().unwrap().wrong_balance = true;
    balance(false);
    assert_eq!(run("--read-routes-json", &[], true)[0]["height"], 10);
    assert_eq!(incidents()[0]["field"], "$.gas");
    right.lock().unwrap().bad_votes = true;
    run("--route-governance-json", &["group"], false);
    let rows = incidents();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(rows
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["field"] == "$.candidates[0].votes"));
    right.lock().unwrap().bad_votes = false;
    assert!(chat.ask("路由治理 group").contains("29 票"));
    assert_eq!(incidents().as_array().unwrap().len(), 1);
    right.lock().unwrap().wrong_balance = false;
    assert_eq!(balance(true)["checkpoint"], 12);
    assert_eq!(incidents(), json!([]));
    right.lock().unwrap().mine_on_read = true;
    assert!(balance(false).as_str().unwrap().contains("Chain changed"));
    assert_eq!(incidents(), json!([]));
}

#[test]
fn guarded_receipts_bind_form_transaction_block_and_execution() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, _) = replica(&server, &repo, "first", 28711);
    let (b, right) = replica(&server, &repo, "peer", 28712);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--create-guarded-route-json", &["group", &a, &b], true);
    let id = format!("0x{:064x}", 111);
    let chat = Chat::new(&server, &a);
    let submit = |ticket: &str| chat.submit(&format!("lookup={id}&lookup_ticket={ticket}"));
    for (tx, status) in [(0, "not_found"), (113, "unconfirmed")] {
        let r = run(
            "--route-receipt-json",
            &["group", &format!("0x{tx:064x}")],
            true,
        );
        assert_eq!(r["result"]["status"], status);
        assert!(!r["summary"].as_str().unwrap().contains("执行成功"));
    }
    right.lock().unwrap().invalid_log = true;
    run("--route-receipt-json", &["group", &id], false);
    let single = Chat::new(&server, &b);
    single.ask("交易回执");
    let conflict = single.submit(&format!("lookup={id}"));
    assert!(conflict.contains("交易状态与执行日志矛盾") && !conflict.contains("执行成功"));
    right.lock().unwrap().invalid_log = false;
    let old = ticket(&chat);
    let page = submit(&old);
    assert!(
        page.contains("已确认 8 次")
            && page.contains("执行成功")
            && !page.contains("hidden-original")
    );
    assert!(submit(&old).contains("请先选择节点"));
    let stale = ticket(&chat);
    run("--handoff-read-route-json", &["group", &a, &b], true);
    assert!(submit(&stale).contains("路由成员或网络已变化"));
    run(
        "--route-receipt-json",
        &["group", &format!("0x{:064x}", 112)],
        false,
    );
    right.lock().unwrap().wrong_event = true;
    run("--route-receipt-json", &["group", &id], false);
    let incident = run("--route-incidents-json", &["group"], true);
    assert_eq!(incident[0]["field"], "$.logs[0].state");
    assert!(repo
        .list_recent_events(50)
        .unwrap()
        .iter()
        .all(|row| !row.message.contains("hidden-") && !row.message.contains(&id)));
    right.lock().unwrap().wrong_event = false;
    let receipt = run("--route-receipt-json", &["group", &id], true);
    assert_eq!(receipt["result"]["eventCount"], 1);
    assert_eq!(receipt["result"]["blockNumber"], 3);
    assert_eq!(receipt["result"]["status"], "success");
    assert!(!receipt.to_string().contains("hidden-"));
}

#[test]
fn guarded_neox_views_check_inclusion_and_render_exact_wei() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = typed_replica(&server, &repo, "geth", 28721, NodeType::NeoXGeth);
    let (b, right) = typed_replica(&server, &repo, "reth", 28722, NodeType::NeoXReth);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--create-guarded-route-json", &["group", &a, &b], true);
    let address = format!("0x{:040x}", 1);
    run("--route-governance-json", &["group"], false);
    run("--route-balance-json", &["group"], false);
    right.lock().unwrap().tip = 12;
    let data = run("--route-balance-json", &["group", &address], true);
    assert_eq!(data["result"]["wei"], "10");
    assert_eq!(data["result"]["gas"], "0.00000000000000001");
    assert_eq!(data["checkpoint"], 10);
    right.lock().unwrap().tip = 10;
    let check = |id: u32, ok| {
        run(
            "--route-receipt-json",
            &["group", &format!("0x{id:064x}")],
            ok,
        )
    };
    assert_eq!(check(0, true)["result"]["status"], "not_found");
    for data in [&left, &right] {
        data.lock().unwrap().invalid_log = true;
    }
    check(111, false);
    let args = json!([format!("0x{:064x}", 111)]).to_string();
    run(
        "--route-query-json",
        &["group", "eth_getTransactionReceipt", &args],
        false,
    );
    for data in [&left, &right] {
        data.lock().unwrap().invalid_log = false;
    }
    check(112, false);
    let tx = check(111, true);
    assert_eq!(tx["result"]["gasUsed"], "21000");
    assert_eq!(tx["result"]["confirmations"], 8);
    right.lock().unwrap().wrong_balance = true;
    check(111, false);
    assert_eq!(
        run("--route-incidents-json", &["group"], true)[0]["field"],
        "$.status"
    );
    left.lock().unwrap().wrong_balance = true;
    let failed = check(111, true);
    assert_eq!(failed["result"]["status"], "failed");
    assert!(failed["summary"].as_str().unwrap().contains("执行失败"));
    assert_eq!(run("--route-incidents-json", &["group"], true), json!([]));
}
