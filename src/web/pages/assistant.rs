//! Operator chat stays behind the ordinary browser session and origin checks.
//! Text (including model output) can only request a read or create a proposal.
//! Approval is a separate form containing a single-use, session-bound nonce.
mod accounts;
mod changes;
mod intent;
mod model;
mod notifications;
mod queries;
mod schedule;
pub(crate) mod transactions;

use crate::web::{html, router::session_from_cookie, WebState};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Query, State},
    http::{header, HeaderMap},
    response::{Html, Redirect},
    Form,
};
use serde::Deserialize;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub(crate) struct Conversations(Arc<Mutex<HashMap<String, Conversation>>>);

/// Release the reservation even if a request is cancelled while awaiting
/// blocking RPC work. Never recreate a session forgotten on logout.
struct Reservation<'a>(&'a Conversations, &'a str);

impl Reservation<'_> {
    // Finishing an outstanding read must never create a conversation. The
    // session may have been forgotten while a worker was waiting for I/O.
    fn finish<T>(&self, save: impl FnOnce(&mut Conversation) -> Result<T>) -> Result<T> {
        let Self(conversations, session) = self;
        let mut all = conversations
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("助手暂时不可用。"))?;
        let chat = all
            .get_mut(*session)
            .filter(|c| c.busy)
            .context("会话已关闭。")?;
        chat.updated = Instant::now();
        save(chat)
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let Self(conversations, key) = self;
        if let Ok(mut all) = conversations.0.lock() {
            if let Some(chat) = all.get_mut(*key) {
                chat.busy = false;
            }
        }
    }
}

// Retain only the routing context, never a node's arguments, endpoint or credentials.
#[derive(Clone)]
struct Target {
    id: String,
    network: crate::types::Network,
    kind: crate::types::NodeType,
    receipt_process: Option<crate::observe::Instance>,
    receipt_mark: Option<crate::repository::ReceiptMark>,
    witness: Option<(String, crate::observe::Instance)>,
}

impl From<&crate::types::NodeConfig> for Target {
    fn from(node: &crate::types::NodeConfig) -> Self {
        Self {
            id: node.id.clone(),
            network: node.network,
            kind: node.node_type,
            receipt_process: None,
            receipt_mark: None,
            witness: None,
        }
    }
}

impl Target {
    fn receipt(node: &crate::types::NodeConfig) -> Self {
        Self {
            receipt_process: Some(node.into()),
            ..Self::from(node)
        }
    }

    fn matches_receipt(&self, node: &crate::types::NodeConfig) -> bool {
        self.id == node.id
            && node.status.is_running()
            && node.rpc_port != 0
            && self.receipt_process == Some(node.into())
    }

    fn available(&self, nodes: &[crate::types::NodeChoice], latest: Option<i64>) -> bool {
        let live =
            |node: &crate::types::NodeChoice, source: crate::observe::Instance, position: usize| {
                node.status.is_running()
                    && node.rpc_port != 0
                    && source == node.into()
                    && self.receipt_mark.zip(latest).is_some_and(|(start, end)| {
                        start.event <= end
                            && node.last_process_event.is_none_or(|id| id <= start.event)
                            && start.labs[position] == node.lab_magic
                    })
            };
        nodes.iter().any(|node| {
            self.id == node.id
                && self.network == node.network
                && self.kind == node.node_type
                && self
                    .receipt_process
                    .is_none_or(|instance| live(node, instance, 0))
        }) && self.witness.as_ref().is_none_or(|(id, source)| {
            nodes
                .iter()
                .any(|node| node.id == *id && live(node, *source, 1))
        })
    }
}

struct Turn {
    target: Option<Target>,
    question: String,
    answer: String,
}

struct Conversation {
    turns: VecDeque<Turn>,
    proposal: Option<Proposal>,
    transaction: Option<transactions::Flow>,
    receipt_node: Option<ReceiptLookup>,
    updated: Instant,
    busy: bool,
}

impl Conversation {
    fn receipt_context(&self) -> Option<(i64, bool)> {
        self.turns
            .iter()
            .filter_map(|turn| turn.target.as_ref())
            .chain(self.receipt_node.as_ref().map(|lookup| &lookup.target))
            .filter(|target| target.receipt_process.is_some())
            .map(|target| {
                (
                    target.receipt_mark.map_or(i64::MAX, |mark| mark.event),
                    target.network == crate::types::Network::Private,
                )
            })
            .reduce(|(event, private), (other, lab)| (event.min(other), private || lab))
    }

    fn remember(&mut self, target: Option<Target>, question: String, answer: String) {
        self.turns.push_back(Turn {
            target,
            question,
            answer,
        });
        if self.turns.len() > 6 {
            self.turns.pop_front();
        }
    }
}

struct ReceiptLookup {
    target: Target,
    ticket: String,
    route: Option<Box<crate::core::chain_comparison::ReadRoute>>,
}

impl ReceiptLookup {
    // A direct form offered after a submission has never been sent to the
    // browser. Bind it once before first rendering; never rebind an old ticket.
    fn bind_for_display(&mut self, nodes: &[crate::types::NodeChoice], latest: Option<i64>) {
        if self.route.is_none() && self.target.receipt_mark.is_none() {
            if let (Some(event), Some(node)) =
                (latest, nodes.iter().find(|n| n.id == self.target.id))
            {
                self.target.receipt_mark = Some(crate::repository::ReceiptMark {
                    event,
                    labs: [node.lab_magic, None],
                });
            }
        }
    }

    fn direct(target: Target) -> Self {
        Self {
            target,
            ticket: uuid::Uuid::new_v4().simple().to_string(),
            route: None,
        }
    }
}

struct Proposal {
    nonce: String,
    node: String,
    intent: intent::Intent,
    plan: changes::Plan,
    created: Instant,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Input {
    node: String,
    question: String,
    shortcut: String,
    confirm: String,
    cancel: String,
    clear: String,
    lookup: String,
    lookup_ticket: String,
    #[serde(flatten)]
    extra: HashMap<String, String>,
}

impl Input {
    // Check the whole envelope before processing confirmations or clearing a conversation.
    fn conflicts_with_preview(&self) -> bool {
        let preview = crate::web::node_diagnosis::INTENT;
        let question = self.question.trim();
        let shortcut = self.shortcut.trim();
        if ![question, shortcut]
            .iter()
            .any(|s| s.to_ascii_lowercase().contains(preview))
        {
            return false;
        }
        !((question == preview && shortcut.is_empty())
            || (shortcut == preview && question.is_empty()))
            || !self.extra.is_empty()
            || [
                &self.lookup,
                &self.lookup_ticket,
                &self.confirm,
                &self.cancel,
                &self.clear,
            ]
            .iter()
            .any(|s| !s.is_empty())
    }
}

fn owner(headers: &HeaderMap) -> Result<String> {
    let id = session_from_cookie(headers.get(header::COOKIE)).context("请重新登录。")?;
    Ok(crate::snapshots::sha256_bytes(id.as_bytes()))
}

impl Conversations {
    pub(crate) fn forget(&self, session: &str) {
        if let Ok(mut all) = self.0.lock() {
            all.remove(&crate::snapshots::sha256_bytes(session.as_bytes()));
        }
    }
    fn with<T>(&self, key: &str, f: impl FnOnce(&mut Conversation) -> Result<T>) -> Result<T> {
        let mut all = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("助手暂时不可用。"))?;
        all.retain(|_, s| s.busy || s.updated.elapsed() < Duration::from_secs(600));
        ensure!(
            all.len() < 64 || all.contains_key(key),
            "会话已满，请稍后重试。"
        );
        let chat = all.entry(key.into()).or_insert_with(|| Conversation {
            turns: VecDeque::new(),
            proposal: None,
            transaction: None,
            receipt_node: None,
            busy: false,
            updated: Instant::now(),
        });
        if chat
            .proposal
            .as_ref()
            .is_some_and(|p| p.created.elapsed() >= Duration::from_secs(120))
        {
            chat.proposal = None;
        }
        if chat
            .transaction
            .as_ref()
            .is_some_and(transactions::Flow::expired)
        {
            chat.transaction = None;
        }
        f(chat)
    }
}

pub async fn page(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(input): Query<Input>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    crate::web::control::blocking_read(move || {
        let body = render(&state, &headers, &input.node)
            .unwrap_or_else(|e| html::notice("danger", &e.to_string()));
        Html(html::layout("AI assistant", "assistant", "", &body)).into_response()
    })
    .await
}

fn render(state: &WebState, headers: &HeaderMap, selected: &str) -> Result<String> {
    let mode = match model::Local::configured() {
        Ok(Some(m)) => format!(
            "本机模型 {} · 自由提问会发送至本机推理服务，诊断只发送结构化采样。",
            m.model
        ),
        Ok(None) => "内置指令模式 · 尚未配置本机语言模型。输入「帮助」查看可用指令。".into(),
        Err(_) => "本机模型配置错误。可继续使用内置指令。".into(),
    };
    let mut body = html::page_head(
        "AI assistant",
        "节点运维助手",
        r#"<a class="btn" href="/compare">Compare nodes</a> <a class="btn" href="/runtimes">Runtimes</a>"#,
    );
    body.push_str(&html::notice("info", &mode));
    let key = owner(headers)?;
    // Copy the oldest marker and whether lab IDs matter. The selector and later
    // process events are read together outside the conversation lock.
    let receipts = state
        .conversations
        .0
        .lock()
        .map_err(|_| anyhow::anyhow!("助手暂时不可用。"))?
        .get(&key)
        .and_then(Conversation::receipt_context);
    let (nodes, incomplete, latest) = state
        .workspace
        .node_choices(receipts)
        .context("节点列表暂时不可用。请稍后重试。")?;
    if incomplete {
        body.push_str(&html::notice(
            "warn",
            "部分节点配置无效，已隐藏不可用的节点。请检查节点配置。",
        ));
    }
    // A target node that is gone used to leave the selector silently on
    // "workspace" with nothing saying the link had named an instance.
    let missing = selected.trim();
    if !incomplete && !missing.is_empty() && !nodes.iter().any(|node| node.id == missing) {
        body.push_str(&html::notice(
            "warn",
            &format!(
                "No instance named {missing} is registered in this workspace. It may have been deleted, or the link may be out of date, so no target node is selected."
            ),
        ));
    }
    let options = nodes
        .iter()
        .map(|n| {
            format!(
                r#"<option value="{}"{}>{} · {} {} · {} · {}</option>"#,
                html::escape(&n.id),
                if n.id == selected { " selected" } else { "" },
                html::escape(&n.name),
                n.node_type,
                html::escape(&n.runtime_version),
                n.network,
                n.status
            )
        })
        .collect::<String>();
    ensure!(
        state
            .auth
            .session_is_current(session_from_cookie(headers.get(header::COOKIE))),
        "请重新登录。"
    );
    state.conversations.with(&key,|chat|{
        ensure!(chat.receipt_context() == receipts, "回执表单已更新，请刷新页面。");
        body.push_str(r#"<div class="assistant-thread" role="log" aria-label="对话记录">"#);
        if chat.turns.is_empty(){
            body.push_str(r#"<h2>今天要检查哪个节点？</h2><p>先查看全局状态，或选择节点后询问「为什么不出块」「最近 20 行日志」「启用插件 ApplicationLogs」。</p>"#);
        }
        let mut hidden = false;
        let mut latest_visible = true;
        let in_scope = |target: &Target| selected.is_empty() || target.id == selected;
        for turn in &chat.turns {
            latest_visible = turn.target.as_ref().is_none_or(|target| {
                in_scope(target) && target.available(&nodes,latest)
            });
            if !latest_visible {
                hidden = true;
                continue;
            }
            body.push_str(&format!(r#"<div class="assistant-question">{}</div><pre class="assistant-answer">{}</pre>"#,html::escape(&turn.question),html::escape(&turn.answer)));
        }
        if hidden {
            body.push_str(r#"<p class="muted">已隐藏其他节点或网络的记录。目标变更后请重新提问。</p>"#);
        }
        if let Some(lookup) = &mut chat.receipt_node {
            lookup.bind_for_display(&nodes, latest);
        }
        if chat.receipt_node.as_ref().is_some_and(|lookup| !lookup.target.available(&nodes,latest)) {
            chat.receipt_node = None;
        }
        if !latest_visible || chat.proposal.as_ref().is_some_and(|p| !selected.is_empty() && selected != p.node) {
            body.push_str("</div>");
            return Ok(());
        }
        if let Some(lookup) = chat.receipt_node.as_ref().filter(|lookup| in_scope(&lookup.target)) {
            body.push_str(&accounts::receipt_form(&lookup.target.id,&lookup.ticket));
        }
        if let Some(tx) = &chat.transaction {
            body.push_str(&tx.form(&nodes));
        }
        if let Some(p)=&chat.proposal {
            if let Some(plugin) = p.plan.upload_plugin() {
                body.push_str(&format!(r#"<form method="post" action="/assistant/install" enctype="multipart/form-data" class="filters">
                <input type="hidden" name="confirm" value="{}">
                <input type="hidden" name="node_id" value="{}">
                <input type="hidden" name="plugin_id" value="{plugin}">
                <input type="hidden" name="label" value="{plugin}">
                <label class="field"><span>插件包 (.zip)</span><input type="file" name="package" accept=".zip" required></label>
                <label class="field"><span>预期 SHA-256</span><input name="expected_sha256" pattern="[0-9a-fA-F]{{64}}" required autocomplete="off"></label>
                <button type="submit" class="btn primary">确认安装 {plugin}</button>{}
                </form><form method="post" action="/assistant" class="actions">
                <input type="hidden" name="node" value="{}">
                <button type="submit" class="btn" name="cancel" value="1">取消</button>
                <small>请在两分钟内完成上传。提交后在插件页查看任务进度。</small></form>"#,
                p.nonce,html::escape(&p.node),html::pending_marker("正在上传…"),html::escape(&p.node)));
            } else {
            body.push_str(&format!(r#"<form method="post" action="/assistant" class="actions">
            <input type="hidden" name="node" value="{}">
            <button type="submit" class="btn primary" name="confirm" value="{}">确认执行</button>
            <button type="submit" class="btn" name="cancel" value="1">取消</button>
            <small>两分钟内有效。新提问会取消这次操作。</small>{}</form>"#,html::escape(&p.node),p.nonce,html::pending_marker("处理中…")));
            }
        }
        body.push_str("</div>");
        Ok(())
    })?;
    let suggestions = [
        "帮助",
        "节点列表",
        "私链状态",
        "版本列表",
        "支持的角色",
        "链上身份",
        "身份监控",
        "事件记录",
        "NeoFS 状态",
        "诊断",
        "日志 30",
        "区块高度",
        "插件列表",
        "钱包",
        "签名器",
        "余额",
        "交易回执",
        "转账",
        "投票",
        "撤票",
        "自动恢复策略",
        "只读路由",
    ]
    .iter()
    .map(|s| {
        format!(
            r#"<button class="btn small" name="shortcut" value="{s}" type="submit">{s}</button>"#
        )
    })
    .collect::<String>();
    let health = nodes.iter().find(|node| node.id == selected)
        .map(|node| format!(r#"<a class="btn" data-health-link href="/nodes/{}?tab=tab-status">查看 Health 采样</a>"#, html::urlencoding_lite(&node.id)))
        .unwrap_or_default();
    body.push_str(&format!(r#"<form method="post" action="/assistant" class="assistant-compose" autocomplete="off">
        <p class="muted" data-target-changed role="status" hidden>已切换目标，已隐藏原对话和确认表单。发送问题后查看新节点的记录。</p>
        <label class="field"><span>目标节点</span><select name="node"><option value="">工作区 · 未选择节点</option>{options}</select></label>
        <label class="field"><span>输入问题或操作</span><input name="question" maxlength="1024" placeholder="例如，查看日志 30 error" autocomplete="off"></label>
        <div class="actions"><button class="btn primary" type="submit">发送</button>
        <button class="btn" name="clear" value="1" type="submit">清空对话</button>{health}{}</div>
        <div class="actions"><button class="btn small" name="shortcut" value="{preview}" type="submit">{preview}</button>
        <span class="muted">本地预览只读计划，适用于 neo-rs 主网和测试网。</span></div>
        <details class="assistant-tools"><summary>更多指令</summary><div class="actions">{suggestions}</div></details>
        <p class="muted">不要输入私钥、助记词或密码。仅保留当前会话最近 6 轮内容，空闲 10 分钟后失效。变更需要单独确认。</p></form>"#,html::pending_marker("正在检查…"), preview = crate::web::node_diagnosis::INTENT));
    Ok(body)
}

pub(crate) fn confirm_plugin(
    state: &WebState,
    headers: &HeaderMap,
    nonce: &str,
    node: &crate::types::NodeConfig,
    plugin: crate::catalog::PluginId,
) -> Result<()> {
    let pending = state.conversations.with(&owner(headers)?, |chat| {
        ensure!(!chat.busy, "助手忙，请稍后重试。");
        chat.proposal
            .take()
            .filter(|p| {
                p.nonce == nonce && p.node == node.id && p.plan.upload_plugin() == Some(plugin)
            })
            .context("安装计划已失效，请重新提问。")
    })?;
    let fresh = changes::prepare(state, Some(node), &pending.intent)?;
    ensure!(fresh == pending.plan, "节点或插件已变化，请重新核对。");
    Ok(())
}

pub async fn submit(
    State(state): State<WebState>,
    headers: HeaderMap,
    Form(input): Form<Input>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if input.conflicts_with_preview() {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            "请仅选择目标节点并单独输入 node.diagnose。",
        )
            .into_response();
    }
    let back = format!("/assistant?node={}", html::urlencoding_lite(&input.node));
    let key = match owner(&headers) {
        Ok(key) => key,
        Err(error) => {
            return (axum::http::StatusCode::UNAUTHORIZED, error.to_string()).into_response();
        }
    };
    let session = session_from_cookie(headers.get(header::COOKIE)).map(str::to_owned);
    let (request, _lifetime) = tokio::sync::oneshot::channel::<()>();
    let run = tokio::task::spawn_blocking(move || {
        let active = || !request.is_closed() && state.auth.session_is_current(session.as_deref());
        process(&state, &key, input, &active)
    })
    .await;
    match run {
        Ok(Ok(())) => Redirect::to(&back).into_response(),
        Ok(Err(error)) => {
            let (status, message) = submit_failure(error);
            (status, message).into_response()
        }
        Err(error) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            format!("助手请求未完成：{error}"),
        )
            .into_response(),
    }
}

/// What the browser gets when the assistant could not run the request.
///
/// Only a conversation that is genuinely busy is a conflict callers should
/// retry after a refresh. A full session table or an unavailable store has
/// its own sentence, and folding them into "busy" sent the operator to
/// refresh a page that could not succeed.
fn submit_failure(error: anyhow::Error) -> (axum::http::StatusCode, String) {
    let message = error.to_string();
    if message == "处理中" {
        (
            axum::http::StatusCode::CONFLICT,
            "助手忙，请刷新后重试。".to_string(),
        )
    } else {
        (axum::http::StatusCode::SERVICE_UNAVAILABLE, message)
    }
}

const ANSWER_CHARS: usize = 12_000;

fn process(state: &WebState, key: &str, input: Input, active: &dyn Fn() -> bool) -> Result<()> {
    let (mut pending, previous_receipt) = state.conversations.with(key, |chat| {
        ensure!(!chat.busy, "处理中");
        chat.busy = true;
        chat.transaction = None;
        Ok((chat.proposal.take(), chat.receipt_node.take()))
    })?;
    let reservation = Reservation(&state.conversations, key);
    let mut target = None;
    let clear = !input.clear.is_empty();
    let mut question = String::from("请求");
    let mut next = None;
    let mut transaction = None;
    let mut receipt_node = None;
    let result = (|| -> Result<String> {
        if clear {
            return Ok(String::new());
        }
        if !input.cancel.is_empty() {
            question = "取消".into();
            return Ok("已取消，未执行变更。".into());
        }
        let selection = (!input.node.is_empty())
            .then(|| {
                state
                    .workspace
                    .node_by_id(&input.node)
                    .context("目标节点配置不可用，请检查后重试。")?
                    .context("目标节点已不存在。")
            })
            .transpose()?;
        let selected = selection.as_ref();
        target = selected.map(Target::from);
        if !input.lookup.is_empty() {
            match previous_receipt {
                Some(ReceiptLookup {
                    route: Some(route),
                    ticket,
                    target: original,
                }) => {
                    use crate::core::chain_comparison::{RouteRequest, RouteView};
                    ensure!(
                        ticket == input.lookup_ticket
                            && route.node_id == input.node
                            && selected.is_some_and(|node| original.matches_receipt(node)),
                        "回执表单已失效，请重新输入「路由回执 路由名」。"
                    );
                    let sources = [
                        original.receipt_process.context("目标节点已变化。")?,
                        original.witness.as_ref().context("见证节点已变化。")?.1,
                    ];
                    let mark = original.receipt_mark.context("回执表单已失效。")?;
                    question = format!("{} · 双节点回执核验", route.name);
                    let view = RouteView::Receipt {
                        hash: input.lookup.trim(),
                        expected: Some((&route, sources, mark)),
                    };
                    let response = view.read_while(
                        &state.engine_state().repository,
                        &route.name,
                        RouteRequest::session(active),
                    )?;
                    target = Some(original);
                    return Ok(response["summary"]
                        .as_str()
                        .context("缺少查询摘要。")?
                        .to_owned());
                }
                Some(ReceiptLookup {
                    route: None,
                    target: original,
                    ticket,
                }) => {
                    let node = selected.context("请先选择节点。")?;
                    ensure!(
                        ticket == input.lookup_ticket && original.matches_receipt(node),
                        "回执表单已失效，请重新输入「交易回执」。"
                    );
                    let mark = original.receipt_mark.context("回执表单已失效。")?;
                    question = format!("{} · 查询交易回执", node.name);
                    let verify = state
                        .engine_state()
                        .repository
                        .receipt_verifier(node, mark)?;
                    let current = crate::core::chain_comparison::RouteRequest::session(active)
                        .guarding(verify);
                    ensure!(current(), "回执表单已失效，请重新输入「交易回执」。");
                    let answer = accounts::receipt(state, node, input.lookup.trim(), &current);
                    ensure!(current(), "目标节点或会话已变化，请重新查询。");
                    target = Some(original);
                    return answer;
                }
                _ => anyhow::bail!("请先选择节点并输入「交易回执」，或输入「路由回执 路由名」。"),
            }
        }
        if !input.confirm.is_empty() {
            question = "确认执行".into();
            let p = pending
                .take()
                .filter(|p| p.nonce == input.confirm && p.node == input.node)
                .context("操作已失效，请重新提问。")?;
            let fresh = changes::prepare(state, selected, &p.intent)?;
            ensure!(p.plan == fresh, "节点、绑定或操作内容已变化，请重新核对。");
            return fresh.apply(state);
        }
        let message = if input.shortcut.is_empty() {
            input.question.trim()
        } else {
            input.shortcut.trim()
        };
        ensure!(
            !message
                .split_whitespace()
                .any(|word| state.auth.token_matches(word))
                && !state.auth.token_matches(message),
            "输入可能含有敏感信息。请清除凭据后重试。"
        );
        intent::check_message(message)?;
        question = format!(
            "{} · {message}",
            selected.map_or("工作区", |n| n.name.as_str())
        );
        let intent = intent::parse(message)?;
        if intent.action == intent::Action::PreviewNodeDiagnosis {
            let node = selected.context("请先选择目标节点。")?;
            let plan = crate::web::node_diagnosis::plan(node)
                .context("仅支持 neo-rs 的 N3 主网或测试网。")?;
            return Ok(format!(
                "本地只读预览 · 无模型调用、探测或执行。请在节点 Health 页核对采样。\n{plan:#}"
            ));
        }
        if intent.action == intent::Action::WatchIdentity {
            question = format!(
                "{} · 关注身份",
                selected.map_or("工作区", |n| n.name.as_str())
            );
        }
        if matches!(
            intent.action,
            intent::Action::RouteBalance
                | intent::Action::RouteGovernance
                | intent::Action::RouteQuery
        ) {
            let (source, reply) = queries::named_route(state, selected, &intent, active)?;
            target = Some(source);
            return Ok(reply);
        }
        if intent.action == intent::Action::RouteReceipt {
            let name = intent.value.trim();
            ensure!(
                name.split_whitespace().count() == 1,
                "只需输入「路由回执 路由名」，公开交易哈希请填入专用表单。"
            );
            let repo = state.engine_state().repository;
            let (route, members) = repo
                .protected_route(name, selected.map(|node| node.id.as_str()))?
                .context("路由未启用双节点保护，请先添加独立见证。")?;
            ensure!(
                members
                    .iter()
                    .all(|node| node.status.is_running() && node.rpc_port != 0),
                "请确认目标和见证节点均已启动并启用 RPC。"
            );
            let [primary, witness] = &members;
            ensure!(
                crate::core::chain_comparison::distinct_endpoints(primary, witness),
                "目标和见证必须使用独立节点和 RPC 端口。"
            );
            let mut source = Target::receipt(primary);
            ensure!(
                selected.is_none_or(|node| source.matches_receipt(node))
                    && primary.network == witness.network
                    && primary.node_type.family() == witness.node_type.family(),
                "节点或网络已变化，请检查路由后重试。"
            );
            route.check_presets([primary, witness])?;
            source.witness = Some((witness.id.clone(), witness.into()));
            source.receipt_mark = Some(
                repo.receipt_mark(&[primary, witness])
                    .context("无法核验节点进程，请重新查询。")?,
            );
            target = Some(source.clone());
            let reply = format!(
                "路由 {} · 双节点回执核验\n主节点 {} · 见证 {}\n配置网络 {} · 路由网络 ID {}\n请在表单中填写公开交易哈希。哈希不会发送给语言模型。",
                route.name, primary.name, witness.name, primary.network, route.network_id
            );
            receipt_node = Some(ReceiptLookup {
                route: Some(Box::new(route)),
                ..ReceiptLookup::direct(source)
            });
            return Ok(reply);
        }
        if matches!(
            intent.action,
            intent::Action::Receipt | intent::Action::Balance
        ) {
            if intent.action == intent::Action::Receipt {
                ensure!(intent.value.is_empty(), "请单独输入「交易回执」。");
            }
            let node = selected.context("请先选择目标节点。")?;
            ensure!(
                node.status.is_running() && node.rpc_port != 0,
                "请先启动节点并启用 RPC。"
            );
            let repo = state.engine_state().repository;
            let mark = repo
                .receipt_mark(&[node])
                .context("无法核验节点进程，请重新查询。")?;
            // Bind displayed balances to the same process and private network
            // as receipts, including after a restart that reuses the PID.
            let mut source = Target::receipt(node);
            source.receipt_mark = Some(mark);
            if intent.action == intent::Action::Balance {
                let current = crate::core::chain_comparison::RouteRequest::session(active)
                    .guarding(repo.receipt_verifier(node, mark)?);
                ensure!(current(), "目标节点或会话已变化，请重新查询。");
                let answer = accounts::balance(state, node, intent.value.trim(), &current);
                ensure!(current(), "目标节点或会话已变化，请重新查询。");
                target = Some(source);
                return answer;
            }
            target = Some(source.clone());
            receipt_node = Some(ReceiptLookup::direct(source));
            return Ok(format!(
                "向 {}（{}）查询。请只在下方表单输入公开交易哈希，不要填写私钥。",
                node.name, node.network
            ));
        }
        if let Some(flow) = transactions::Flow::begin(state, selected, &intent)? {
            transaction = Some(flow);
            return Ok("请在下方表单中核对操作。表单数据不会交给语言模型。".into());
        }
        if intent.action == intent::Action::Rpc {
            question = crate::redaction::hide_model_locations(&question);
        }
        if let Some(reply) = queries::read(state, selected, &intent, active)? {
            return Ok(reply);
        }
        let plan = changes::prepare(state, selected, &intent)?;
        let reply = format!("待确认，尚未执行\n{}", plan.summary);
        next = Some(Proposal {
            nonce: uuid::Uuid::new_v4().simple().to_string(),
            node: input.node.clone(),
            intent,
            plan,
            created: Instant::now(),
        });
        Ok(reply)
    })();
    // Do potentially expensive text processing before taking the shared
    // conversation lock. finish still requires the original reservation.
    let answer = result.unwrap_or_else(|e| format!("无法完成请求。{e}"));
    let mut text = crate::redaction::redact_multiline(&answer);
    if let Some((idx, _)) = text.char_indices().nth(ANSWER_CHARS) {
        text.truncate(idx);
        text.push_str("\n… 已截断，请缩小查询范围。");
    }
    let question = crate::redaction::redact_sensitive_text(&question);
    reservation.finish(|chat| {
        chat.proposal = next;
        chat.transaction = transaction;
        chat.receipt_node = receipt_node;
        if clear {
            chat.turns.clear();
        } else {
            chat.remember(target, question, text);
        }
        Ok(())
    })
}

#[cfg(test)]
#[path = "../../../tests/unit/web/assistant_sessions.rs"]
mod session_tests;
