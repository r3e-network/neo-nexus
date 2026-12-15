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

struct Conversation {
    turns: VecDeque<(String, String)>,
    proposal: Option<Proposal>,
    transaction: Option<transactions::Flow>,
    receipt_node: Option<ReceiptLookup>,
    updated: Instant,
    busy: bool,
}
enum ReceiptLookup {
    Direct(String),
    Protected {
        route: Box<crate::core::chain_comparison::ReadRoute>,
        ticket: String,
    },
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
) -> Html<String> {
    let body = render(&state, &headers, &input.node)
        .unwrap_or_else(|e| html::notice("danger", &e.to_string()));
    Html(html::layout("AI assistant", "assistant", "", &body))
}

fn render(state: &WebState, headers: &HeaderMap, selected: &str) -> Result<String> {
    let mode = match model::Local::configured() {
        Ok(Some(m)) => format!(
            "本机模型 {} · 自由提问会发送至 127.0.0.1 的推理服务，诊断只发送结构化采样。",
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
    let nodes = state.workspace.list_nodes()?;
    // A target node that is gone used to leave the selector silently on
    // "workspace" with nothing saying the link had named an instance.
    let missing = selected.trim();
    if !missing.is_empty() && !nodes.iter().any(|node| node.id == missing) {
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
    let key = owner(headers)?;
    state.conversations.with(&key,|chat|{
        body.push_str(r#"<div class="assistant-thread" role="log" aria-label="对话记录">"#);
        if chat.turns.is_empty(){
            body.push_str(r#"<h2>今天要检查哪个节点？</h2><p>先查看全局状态，或选择节点后询问「为什么不出块」「最近 20 行日志」「启用插件 ApplicationLogs」。</p>"#);
        }
        for (question,answer) in &chat.turns {
            body.push_str(&format!(r#"<div class="assistant-question">{}</div><pre class="assistant-answer">{}</pre>"#,html::escape(question),html::escape(answer)));
        }
        if let Some(lookup) = &chat.receipt_node {
            let (node,ticket)=match lookup{
                ReceiptLookup::Direct(node)=>(node,""),
                ReceiptLookup::Protected{route,ticket}=>(&route.node_id,ticket.as_str()),
            };
            body.push_str(&accounts::receipt_form(node,ticket));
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
    body.push_str(&format!(r#"<form method="post" action="/assistant" class="assistant-compose" autocomplete="off">
        <label class="field"><span>目标节点</span><select name="node"><option value="">工作区 · 未选择节点</option>{options}</select></label>
        <label class="field"><span>输入问题或操作</span><input name="question" maxlength="1024" placeholder="例如，查看日志 30 error" autocomplete="off"></label>
        <div class="actions"><button class="btn primary" type="submit">发送</button>
        <button class="btn" name="clear" value="1" type="submit">清空对话</button>{}</div>
        <div class="actions">{suggestions}</div>
        <p class="muted">不要输入私钥、助记词或密码。仅保留当前会话最近 6 轮内容，空闲 10 分钟后失效。变更需要单独确认。</p></form>"#,html::pending_marker("正在检查…")));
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
    let back = format!("/assistant?node={}", html::urlencoding_lite(&input.node));
    let key = match owner(&headers) {
        Ok(key) => key,
        Err(error) => {
            return (axum::http::StatusCode::UNAUTHORIZED, error.to_string()).into_response();
        }
    };
    let run = tokio::task::spawn_blocking(move || process(&state, &key, input)).await;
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

fn process(state: &WebState, key: &str, input: Input) -> Result<()> {
    let (mut pending, previous_receipt) = state.conversations.with(key, |chat| {
        ensure!(!chat.busy, "处理中");
        chat.busy = true;
        chat.transaction = None;
        Ok((chat.proposal.take(), chat.receipt_node.take()))
    })?;
    let _reservation = Reservation(&state.conversations, key);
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
        let nodes = state.workspace.list_nodes()?;
        let selected = if input.node.is_empty() {
            None
        } else {
            Some(
                nodes
                    .iter()
                    .find(|n| n.id == input.node)
                    .context("目标节点已不存在。")?,
            )
        };
        if !input.lookup.is_empty() {
            match previous_receipt {
                Some(ReceiptLookup::Protected { route, ticket }) => {
                    use crate::core::chain_comparison::{protected_view, RouteView};
                    ensure!(
                        ticket == input.lookup_ticket && route.node_id == input.node,
                        "回执表单已失效，请重新输入「路由回执 路由名」。"
                    );
                    question = format!("{} · 双节点回执核验", route.name);
                    let view = RouteView::Receipt {
                        hash: input.lookup.trim(),
                        expected: Some(&route),
                    };
                    let response =
                        protected_view(&state.engine_state().repository, &route.name, view)?;
                    return Ok(response["summary"]
                        .as_str()
                        .context("缺少查询摘要。")?
                        .to_owned());
                }
                Some(ReceiptLookup::Direct(id))
                    if id == input.node && input.lookup_ticket.is_empty() => {}
                _ => anyhow::bail!("请先选择节点并输入「交易回执」，或输入「路由回执 路由名」。"),
            }
            let node = selected.context("请先选择节点。")?;
            question = format!("{} · 查询交易回执", node.name);
            return accounts::receipt(state, node, input.lookup.trim());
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
        if intent.action == intent::Action::WatchIdentity {
            question = format!(
                "{} · 关注身份",
                selected.map_or("工作区", |n| n.name.as_str())
            );
        }
        if intent.action == intent::Action::RouteReceipt {
            let name = intent.value.trim();
            ensure!(
                name.split_whitespace().count() == 1,
                "只需输入「路由回执 路由名」，公开交易哈希请填入专用表单。"
            );
            let route = state
                .engine_state()
                .repository
                .read_route(name)?
                .context("未找到只读路由。")?;
            ensure!(
                route.guard.is_some(),
                "路由未启用双节点保护，请先添加独立见证。"
            );
            let reply=format!("路由 {} · 网络 {} · 双节点回执核验。请在表单中填写公开交易哈希。哈希不会发送给语言模型。",route.name,route.network_id);
            receipt_node = Some(ReceiptLookup::Protected {
                route: Box::new(route),
                ticket: uuid::Uuid::new_v4().simple().to_string(),
            });
            return Ok(reply);
        }
        if intent.action == intent::Action::Receipt {
            ensure!(intent.value.is_empty(), "请单独输入「交易回执」。");
            let node = selected.context("请先选择目标节点。")?;
            receipt_node = Some(ReceiptLookup::Direct(node.id.clone()));
            return Ok(format!(
                "向 {}（{}）查询。请只在下方表单输入公开交易哈希，不要填写私钥。",
                node.name, node.network
            ));
        }
        if let Some(flow) = transactions::Flow::begin(state, selected, &intent)? {
            transaction = Some(flow);
            return Ok("请在下方表单中核对操作。表单数据不会交给语言模型。".into());
        }
        if let Some(reply) = queries::read(state, selected, &intent)? {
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
    let answer = result.unwrap_or_else(|e| format!("无法完成请求。{e}"));
    state.conversations.with(key, |chat| {
        ensure!(chat.busy, "会话已关闭。");
        chat.updated = Instant::now();
        chat.proposal = next;
        chat.transaction = transaction;
        chat.receipt_node = receipt_node;
        if clear {
            chat.turns.clear();
        } else {
            let mut text = crate::redaction::redact_multiline(&answer);
            if let Some((idx, _)) = text.char_indices().nth(12000) {
                text.truncate(idx);
                text.push_str("\n… 已截断，请缩小查询范围。");
            }
            chat.turns
                .push_back((crate::redaction::redact_sensitive_text(&question), text));
            if chat.turns.len() > 6 {
                chat.turns.pop_front();
            }
        }
        Ok(())
    })
}

#[cfg(test)]
#[path = "../../../tests/unit/web/assistant_sessions.rs"]
mod session_tests;
