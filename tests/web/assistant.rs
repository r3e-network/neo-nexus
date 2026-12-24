use super::*;
#[path = "assistant/alerts.rs"]
mod alerts;
#[path = "assistant/labs.rs"]
mod labs;
#[path = "assistant/neofs.rs"]
mod neofs;
#[path = "assistant/transactions.rs"]
mod transactions;
#[path = "assistant/versions.rs"]
mod versions;

fn node(repo: &Repository, kind: NodeType) -> String {
    repo.create_node(NewNode {
        name: "Chat test".into(),
        node_type: kind,
        network: Network::Testnet,
        binary_path: "old".into(),
        args: Vec::new(),
        runtime_version: "0.1.0".into(),
        storage_engine: kind.default_storage_engine(),
        rpc_port: 31010,
        p2p_port: 31011,
        ws_port: None,
    })
    .unwrap()
    .id
}

pub(super) struct Chat {
    http: ureq::Agent,
    session: String,
    url: String,
    id: String,
}
impl Chat {
    pub(super) fn new(server: &Server, id: &str) -> Self {
        Self::with_agent(server, id, agent())
    }

    /// The same chat over a client that waits longer, for the tests whose
    /// requests do real work beside the server.
    pub(super) fn patient(server: &Server, id: &str) -> Self {
        Self::with_agent(server, id, patient_agent())
    }

    fn with_agent(server: &Server, id: &str, http: ureq::Agent) -> Self {
        let login = post_form(
            &http,
            &format!("{}/login", server.base_url),
            &format!("token={TOKEN}"),
        );
        Self {
            http,
            session: cookie_value(&login).unwrap(),
            url: format!("{}/assistant", server.base_url),
            id: id.into(),
        }
    }
    pub(super) fn page(&self) -> String {
        get_page(&self.http, &self.session, &self.url)
            .into_string()
            .unwrap()
    }
    pub(super) fn submit(&self, data: &str) -> String {
        let r = post_form_as(
            &self.http,
            &self.session,
            &self.url,
            &format!("node={}&{data}", self.id),
        );
        assert_eq!(r.status(), 303);
        self.page()
    }
    pub(super) fn ask(&self, text: &str) -> String {
        self.submit(&format!("question={}", html::urlencoding_lite(text)))
    }
    pub(super) fn receipt_ticket(&self) -> String {
        let page = self.ask("交易回执");
        assert!(page.contains("name=\"lookup\""));
        page.split_once("name=\"lookup_ticket\" value=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    }
    pub(super) fn propose(&self, text: &str) -> String {
        let page = self.ask(text);
        let marker = "name=\"confirm\" value=\"";
        assert!(page.contains(marker), "no change proposed for {text}");
        page.split_once(marker)
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    }
    pub(super) fn confirm(&self, key: &str) -> String {
        self.submit(&format!("confirm={key}"))
    }
}

#[test]
fn changing_the_assistant_target_hides_out_of_scope_plans_and_confirmations() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let first = node(&repo, NodeType::NeoCli);
    let second = create_node(&server.db_path, "second", 31014);
    let chat = Chat::new(&server, &first);
    let nonce = chat.propose("启用插件 ApplicationLogs");
    let page = |id: &str| {
        get_page(
            &chat.http,
            &chat.session,
            &format!("{}?node={id}", chat.url),
        )
        .into_string()
        .unwrap()
    };
    assert!(!page(&second).contains(&nonce));
    assert!(!page("deleted").contains(&nonce));
    assert!(page(&first).contains(&nonce));
    assert_eq!(
        post_form_as(
            &chat.http,
            &chat.session,
            &chat.url,
            &format!("node={second}&shortcut=node.diagnose")
        )
        .status(),
        303
    );
    assert!(page(&second).contains("neoos.intent.plan/v1"));
    assert!(!page(&first).contains("neoos.intent.plan/v1"));
    rusqlite::Connection::open(&server.db_path)
        .unwrap()
        .execute(
            "UPDATE nodes SET network = 'mainnet' WHERE id = ?1",
            [&second],
        )
        .unwrap();
    assert!(!page(&second).contains("neoos.intent.plan/v1"));
    assert!(page(&second).contains("请重新提问"));
}

#[test]
fn chat_confirms_plugin_changes_once_per_session_and_rejects_stale_plans() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoCli);
    let chat = Chat::new(&server, &id);
    let other = Chat::new(&server, &id);
    let enabled = || {
        repo.list_plugin_states(&id)
            .unwrap()
            .into_iter()
            .any(|s| s.plugin_id == neo_nexus::catalog::PluginId::ApplicationLogs && s.enabled)
    };
    let nonce = chat.propose("启用插件 ApplicationLogs");
    assert!(!enabled());
    assert!(!other.page().contains("待确认"));
    assert!(other.confirm(&nonce).contains("操作已失效"));
    assert!(!enabled());
    assert!(chat.confirm(&nonce).contains("已应用经用户确认的变更"));
    assert!(enabled());
    assert!(chat.confirm(&nonce).contains("操作已失效"));
    let stale = chat.propose("disable plugin ApplicationLogs");
    repo.hold_node_restarts(&id, "maintenance", 123).unwrap();
    assert!(chat.confirm(&stale).contains("已变化"));
    assert!(enabled());
    let cancel = chat.propose("禁用插件 ApplicationLogs");
    chat.submit("cancel=1");
    chat.confirm(&cancel);
    assert!(enabled());
    let key = chat.propose("禁用插件 ApplicationLogs");
    chat.confirm(&key);
    assert!(!enabled());
    assert!(!chat.submit("clear=1").contains("已应用经用户确认的变更"));
}

#[test]
fn chat_signers_name_route_roles_and_a_missing_signing_identity() {
    let registry_dir = tempfile::tempdir().unwrap();
    let token = registry_dir.path().join("admin.token");
    std::fs::write(&token, format!("{}\n", "c".repeat(48))).unwrap();
    crate::wallet_fixture::protect_password(&token);
    let registry_path = registry_dir.path().join("signers.toml");
    std::fs::write(
        &registry_path,
        "version = 1\nconsole_backend = \"custody\"\n[[backends]]\nid = \"custody\"\nlabel = \"Custody\"\nkind = \"neo-os-service\"\nurl = \"https://signer.example\"\nadmin_token_file = \"admin.token\"\n",
    )
    .unwrap();
    let server =
        spawn_server_custody(Custody::from_profiles_file(registry_path).expect("registry loads"));
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoCli);
    let chat = Chat::new(&server, &id);
    let answer = chat.ask("签名器");
    assert!(answer.contains("控制台"), "{answer}");
    assert!(answer.contains("N3 共识 false"), "{answer}");
    assert!(answer.contains("签名身份未就绪"), "{answer}");
    let proposed = chat.ask("绑定签名器 custody key-1");
    assert!(
        proposed.contains("缺少受限签名身份") && proposed.contains("无法签名"),
        "a proposal binding to an unready backend must say it cannot sign: {proposed}"
    );
}

#[test]
fn an_agent_can_read_sampled_neofs_endpoint_status() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let metrics_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 512];
            let _ = std::io::Read::read(&mut stream, &mut buffer);
            let body = "neofs_node_state_epoch 12\nneofs_node_state_health 2\nneofs_node_state_policer_consistency_state 1\nneofs_node_state_policer_optimal_placement 1\n";
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, reply.as_bytes());
        }
    });
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let node_id = node(&repo, NodeType::NeoCli);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .unwrap();
    let chat = Chat::new(&server, "");
    let add = chat.propose(&format!("添加 NeoFS 监控 metrics-1 storage {metrics_port}"));
    chat.confirm(&add);
    assert!(chat.ask("NeoFS 状态").contains("metrics-1"));
    let (_wide, wide_secret) = repo
        .create_api_token("wide-neofs", vec![TokenPermission::AdminAll], None)
        .unwrap();
    let confined = repo
        .create_api_token(
            "confined-neofs",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .unwrap()
        .1;
    let http = agent();
    let base = &server.base_url;
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_neofs_status"), "{listed}");
    let (status, body) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_neofs_status"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["endpoint_count"], 1, "{answer}");
    let endpoint = &answer["endpoints"][0];
    assert_eq!(endpoint["name"], "metrics-1", "{endpoint}");
    assert_eq!(endpoint["service"], "storage", "{endpoint}");
    assert_eq!(endpoint["port"], metrics_port, "{endpoint}");
    assert_eq!(endpoint["reachable"], true, "{endpoint}");
    assert_eq!(endpoint["health"], "ready", "{endpoint}");
    assert_eq!(endpoint["epoch"], 12, "{endpoint}");
    assert_eq!(endpoint["consistent"], true, "{endpoint}");
    assert_eq!(endpoint["optimal"], true, "{endpoint}");
    assert_eq!(endpoint["error"], serde_json::Value::Null, "{endpoint}");
    let (status, refused) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_neofs_status","arguments":{"x":1}}}"#,
    );
    assert_eq!(status, 200, "{refused}");
    assert!(refused.contains("-32602"), "{refused}");
    let (status, hidden) = mcp_call(
        &http,
        base,
        &node_id,
        &confined,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{hidden}");
    assert!(!hidden.contains("get_neofs_status"), "{hidden}");
    let (status, denied) = mcp_call(
        &http,
        base,
        &node_id,
        &confined,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_neofs_status"}}"#,
    );
    assert_eq!(status, 403, "{denied}");
    assert!(
        denied.contains("samples every NeoFS monitor in the workspace"),
        "{denied}"
    );
}

/// A confirmed change whose audit event cannot be written must say so while
/// still reflecting that the change took effect.
#[test]
fn a_confirmed_change_names_a_missing_journal_entry() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoCli);
    let chat = Chat::new(&server, &id);
    let key = chat.propose("启用插件 ApplicationLogs");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");
    let reply = chat.confirm(&key);
    assert!(
        reply.contains("已应用经用户确认的变更"),
        "the change itself still applied: {reply}"
    );
    assert!(reply.contains("审计事件未能记录"), "{reply}");
    assert!(repo
        .list_plugin_states(&id)
        .unwrap()
        .iter()
        .any(
            |state| state.plugin_id == neo_nexus::catalog::PluginId::ApplicationLogs
                && state.enabled
        ));
}

#[test]
fn plugin_zip_in_chat_requires_current_matching_approval_and_records_digest() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoCli);
    let chat = Chat::new(&server, &id);
    let other = Chat::new(&server, &id);
    let zip = minimal_zip("RpcServer.dll", b"test stub");
    let digest = neo_nexus::snapshots::sha256_bytes(&zip);
    let upload = |session: &str, key: &str, plugin: &str| {
        let (ty, bytes) = multipart_body(
            "AssistantPackage",
            &[
                ("confirm", key),
                ("node_id", &id),
                ("plugin_id", plugin),
                ("label", plugin),
                ("expected_sha256", &digest),
            ],
            "package",
            "rpc.zip",
            &zip,
        );
        let r = into_response(
            chat.http
                .post(&format!("{}/install", chat.url))
                .set("cookie", session)
                .set("origin", &server.base_url)
                .set("content-type", &ty)
                .send_bytes(&bytes),
        );
        assert_eq!(r.status(), 303);
        r.header("location").unwrap().contains("install%20started")
    };
    let propose = || {
        let key = chat.propose("安装插件 RpcServer");
        let page = chat.page();
        assert!(page.contains("action=\"/assistant/install\""));
        assert!(page.contains("name=\"expected_sha256\""));
        key
    };
    let key = propose();
    assert!(!upload(&other.session, &key, "RpcServer"));
    assert!(!upload(&chat.session, &key, &"x".repeat(1025)));
    assert!(!upload(&chat.session, &key, "ApplicationLogs"));
    let stale = propose();
    repo.hold_node_restarts(&id, "maintenance", 123).unwrap();
    assert!(!upload(&chat.session, &stale, "RpcServer"));
    assert!(repo.list_plugin_installations(&id).unwrap().is_empty());
    let key = propose();
    assert!(upload(&chat.session, &key, "RpcServer"));
    assert!(wait_until(Duration::from_secs(5), || !repo
        .list_plugin_installations(&id)
        .unwrap()
        .is_empty()));
    assert!(!upload(&chat.session, &key, "RpcServer"));
    let page = chat.ask("插件列表");
    assert!(page.contains(&digest));
    assert!(page.contains("加载状态待核实"));
}

#[test]
fn chat_neox_support_and_private_log_diagnosis() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoXGeth);
    let chat = Chat::new(&server, &id);
    assert_ne!(into_response(chat.http.get(&chat.url).call()).status(), 200);
    assert!(!chat.ask("设置角色 oracle").contains("name=\"confirm\""));
    assert!(!chat.ask("设置角色 validator").contains("name=\"confirm\""));
    let key = chat.propose("设置角色 observer");
    chat.confirm(&key);
    assert_eq!(repo.load_node_role(&id).unwrap(), Some(NodeRole::Observer));
    let path = neo_nexus::supervisor::log_path_for(
        server.state.workspace_child_dir("logs"),
        &repo.node_by_name_or_id(&id).unwrap(),
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        "info sync done\nerror <b>bad data</b> password=testonlysecret\n",
    )
    .unwrap();
    let page = chat.ask("查看日志 5 error");
    assert!(page.contains("&lt;b&gt;bad data&lt;/b&gt;"));
    assert!(!page.contains("testonlysecret"));
    assert!(!page.contains("info sync done"));
    assert!(chat.ask("诊断").contains("sample_age_seconds"));
    let rejected = chat.ask("私钥 testonlysecret");
    assert!(rejected.contains("敏感信息"));
    assert!(!rejected.contains("testonlysecret"));
    for input in [
        "日志 5 sk-dummy",
        "日志 5 值：SK-dummy",
        "日志 5 xsk-dummy00000000000",
    ] {
        let page = chat.ask(input);
        assert!(!page.contains("dummy"));
        assert!(page.contains("敏感信息"));
    }
    assert!(!chat.ask("不要重启").contains("name=\"confirm\""));
}

/// The console event command showed a fixed 20 entries with no way to ask
/// for more, while the agent tool accepted a bounded count. The console now
/// takes the same 1 to 100 bound and names the range when asked for more.
#[test]
fn chat_event_journal_accepts_a_bounded_count_like_the_agent_tool() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoXGeth);
    for index in 0..25 {
        repo.record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: Some(id.clone()),
            node_name: Some("Chat test".into()),
            kind: neo_nexus::events::EventKind::NodeUpdated,
            severity: neo_nexus::events::EventSeverity::Info,
            message: format!("journal-marker-{index:02}"),
        })
        .unwrap();
    }
    let chat = Chat::new(&server, &id);
    let default = chat.ask("事件记录");
    assert!(default.contains("journal-marker-24"), "{default}");
    assert!(
        !default.contains("journal-marker-00"),
        "the default list was expected to hold 20 events: {default}"
    );
    let all = chat.ask("事件记录 100");
    assert!(
        all.contains("journal-marker-00"),
        "an explicit larger count did not reach older events: {all}"
    );
    let too_many = chat.ask("事件记录 101");
    assert!(too_many.contains("1 至 100"), "{too_many}");
}

/// The console log command stopped at 200 lines while the agent tool takes
/// up to 500. Both now enforce the same declared bound.
#[test]
fn chat_log_command_accepts_the_same_line_bound_as_the_agent_tool() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoXGeth);
    let path = neo_nexus::supervisor::log_path_for(
        server.state.workspace_child_dir("logs"),
        &repo.node_by_name_or_id(&id).unwrap(),
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "first line\nsecond line\n").unwrap();
    let chat = Chat::new(&server, &id);
    let max = chat.ask("日志 500");
    assert!(max.contains("second line"), "{max}");
    assert!(
        !max.contains("1 至 500"),
        "the advertised maximum was refused: {max}"
    );
    let too_many = chat.ask("日志 501");
    assert!(too_many.contains("1 至 500"), "{too_many}");
}

/// The console log command used to report a missing file, a window with no
/// complete line and an empty file all as zero matching lines.
#[test]
fn chat_log_command_separates_missing_empty_and_unreadable_windows_from_zero_matches() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoXGeth);
    let path = neo_nexus::supervisor::log_path_for(
        server.state.workspace_child_dir("logs"),
        &repo.node_by_name_or_id(&id).unwrap(),
    );
    let chat = Chat::new(&server, &id);
    let missing = chat.ask("日志");
    assert!(missing.contains("还没有日志文件"), "{missing}");
    assert!(!missing.contains("匹配 0 行"), "{missing}");

    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "").unwrap();
    let empty = chat.ask("日志");
    assert!(empty.contains("日志文件为空"), "{empty}");

    // Larger than one window, with no newline anywhere: nothing in the window is a line.
    std::fs::write(&path, vec![b'x'; 70_000]).unwrap();
    let windowless = chat.ask("日志");
    assert!(windowless.contains("没有完整行"), "{windowless}");
    assert!(!windowless.contains("匹配 0 行"), "{windowless}");

    // Truncated but readable: the answer says only the tail was searched.
    let mut content = String::new();
    for index in 0..35_000 {
        content.push_str(&format!("line-{index:05}\n"));
    }
    std::fs::write(&path, content).unwrap();
    let tail = chat.ask("日志 500");
    assert!(tail.contains("仅检索文件末尾 64 KiB"), "{tail}");
    assert!(tail.contains("line-34999"), "{tail}");
}

/// The conversation table caps at 64 sessions. The submit handler collapsed
/// that refusal and an unavailable store into "busy, refresh", so an operator
/// was sent to retry a request that could not succeed.
#[test]
fn a_full_chat_session_table_is_named_instead_of_reported_as_busy() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoXGeth);
    let mut sessions = Vec::new();
    for _ in 0..64 {
        let chat = Chat::new(&server, &id);
        chat.page();
        sessions.push(chat);
    }
    let overflow = Chat::new(&server, &id);
    let response = post_form_as(
        &overflow.http,
        &overflow.session,
        &overflow.url,
        &format!("node={}&question={}", id, html::urlencoding_lite("帮助")),
    );
    assert_eq!(response.status(), 503);
    let body = response.into_string().unwrap_or_default();
    assert!(
        body.contains("会话已满"),
        "a full conversation table was reported as busy: {body}"
    );
    assert!(!body.contains("助手忙"), "{body}");
}

#[test]
fn chat_runtime_change_verifies_package_after_confirmation() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "worker", 29114);
    let repo = Repository::open(&server.db_path).unwrap();
    let chat = Chat::new(&server, &id);
    let runtime = server.db_path.with_file_name("new-runtime");
    let bytes = b"test package";
    std::fs::write(&runtime, bytes).unwrap();
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "new-rs".into(),
        label: "Local".into(),
        node_type: NodeType::NeoRs,
        version: "0.9.0".into(),
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: runtime.clone(),
        sha256: neo_nexus::snapshots::sha256_bytes(bytes),
        signature_verified: false,
        signer_public_key: None,
        bytes: bytes.len() as u64,
        installed_at_unix: 1,
    })
    .unwrap();
    let nonce = chat.propose("升级到 new-rs");
    std::fs::write(&runtime, b"changed").unwrap();
    chat.confirm(&nonce);
    assert_ne!(
        repo.node_by_name_or_id(&id).unwrap().runtime_version,
        "0.9.0"
    );
    std::fs::write(&runtime, bytes).unwrap();
    let nonce = chat.propose("upgrade to 0.9.0");
    chat.confirm(&nonce);
    let current = repo.node_by_name_or_id(&id).unwrap();
    assert_eq!(current.runtime_version, "0.9.0");
    assert_eq!(current.binary_path, runtime);
}

/// Keep model settings out of the other tests in this process. The child runs
/// one HTTP scenario against the parent's loopback inference fixture.
#[test]
fn chat_translates_free_text_but_only_the_operator_can_apply_it() {
    const CHILD: &str = "NEONEXUS_TEST_ASSISTANT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let server = spawn_server();
        let repo = Repository::open(&server.db_path).unwrap();
        let id = node(&repo, NodeType::NeoCli);
        let chat = Chat::new(&server, &id);
        // The real model path below has exactly four requests. This reserved
        // command must never consume a request, even when a model is configured.
        let preview_id = create_node(&server.db_path, "local-plan", 31014);
        let preview = Chat::new(&server, &preview_id).ask("node.diagnose");
        assert!(preview.contains("neoos.intent.plan/v1"));
        assert!(!preview.contains("name=\"confirm\""));
        let key = chat.propose("请把应用程序日志插件打开");
        assert!(repo
            .list_plugin_states(&id)
            .unwrap()
            .iter()
            .all(|p| !p.enabled));
        chat.confirm(&key);
        assert!(repo
            .list_plugin_states(&id)
            .unwrap()
            .iter()
            .any(|p| p.enabled && p.plugin_id == neo_nexus::catalog::PluginId::ApplicationLogs));
        let html = chat.ask("帮我分析是什么原因导致当前高度不再增加");
        assert!(html.contains("fixture diagnosis"));
        assert!(!html.contains("<script>fixture diagnosis</script>"));
        let invalid = chat.ask("换个目标执行");
        assert!(invalid.contains("模型未返回单个支持的操作"));
        assert!(!invalid.contains("name=\"confirm\""));
        return;
    }
    let host = spawn_server();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let requests = calls.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
            let mut calls = requests.lock().unwrap();
            calls.push(req);
            let text = match calls.len() {
                1 => r#"{"action":"enable","value":"ApplicationLogs"}"#,
                2 => r#"{"action":"diagnose"}"#,
                3 => "<script>fixture diagnosis</script>",
                _ => r#"{"action":"stop","node":"other","confirm":true}"#,
            };
            async move { axum::Json(serde_json::json!({"choices":[{"message":{"content":text}}]})) }
        }),
    );
    let port = host._runtime.block_on(async {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = socket.local_addr().unwrap().port();
        tokio::spawn(async move { serve(socket, app).await.unwrap() });
        port
    });
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .env(CHILD, "yes")
        .env("NEONEXUS_CHAT_PORT", port.to_string())
        .env("NEONEXUS_CHAT_MODEL", "chat-fixture")
        .args([
            "--exact",
            "assistant::chat_translates_free_text_but_only_the_operator_can_apply_it",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(!calls[2].to_string().contains("Chat test"));
    assert!(!calls.iter().any(|r| r.to_string().contains(TOKEN)));
}

#[test]
fn chat_creates_mainnet_and_testnet_nodes_with_separate_ports_and_no_signer() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let chat = Chat::new(&server, "");
    for (i, kind) in [NodeType::NeoGo, NodeType::NeoXGeth, NodeType::NeoXReth]
        .into_iter()
        .enumerate()
    {
        let runtime = server.db_path.with_file_name(format!("fixture-{kind}"));
        let bytes = format!("fixture {kind}").into_bytes();
        std::fs::write(&runtime, &bytes).unwrap();
        repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
            package_id: format!("fixture-{kind}"),
            label: "Local".into(),
            node_type: kind,
            version: "1.0".into(),
            platform: neo_nexus::runtime::RuntimePlatform::current(),
            binary_path: runtime,
            sha256: neo_nexus::snapshots::sha256_bytes(&bytes),
            signature_verified: false,
            signer_public_key: None,
            bytes: bytes.len() as u64,
            installed_at_unix: 1,
        })
        .unwrap();
        for network in ["mainnet", "testnet"] {
            let name = format!("node{i}-{network}");
            let token = chat.propose(&format!("创建节点 {name} {kind} {network}"));
            assert!(repo.node_by_name_or_id(&name).is_err());
            chat.confirm(&token);
            let n = repo.node_by_name_or_id(&name).unwrap();
            assert_eq!(n.node_type, kind);
            assert_eq!(n.network.to_string(), network);
            assert!(n.status.is_stopped());
            assert!(repo.load_node_signer_key(&n.id).unwrap().is_none());
        }
    }
    let ports = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .flat_map(|n| [n.rpc_port, n.p2p_port])
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ports.len(), 12);
}

#[test]
fn chat_neofs_monitor_reads_local_storage_gauges_without_exposing_other_metrics() {
    let server = spawn_server();
    let chat = Chat::new(&server, "");
    let app=axum::Router::new().route("/metrics",axum::routing::get(||async{
        "other_metric{label=\"do-not-display\"} 3\nneofs_node_state_epoch 3.117e+03\nneofs_node_state_health 2\nneofs_node_state_policer_consistency_state 0\n"
    }));
    let port = server._runtime.block_on(async {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = socket.local_addr().unwrap().port();
        tokio::spawn(async move { serve(socket, app).await.unwrap() });
        port
    });
    let key = chat.propose(&format!("添加 NeoFS 监控 disk-1 storage {port}"));
    chat.confirm(&key);
    let reply = chat.ask("NeoFS 状态");
    assert!(reply.contains("ready · epoch 3117"));
    assert!(reply.contains("consistency unknown or incomplete"));
    assert!(!reply.contains("do-not-display"));
    let key = chat.propose("移除 NeoFS 监控 disk-1");
    chat.confirm(&key);
    assert!(chat.ask("NeoFS 状态").contains("尚未登记"));
}
