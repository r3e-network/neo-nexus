//! Native N3 and Neo X transaction forms. The model may only select a blank form.
//! Neither the signing material nor the download enters conversation history.
use super::{
    html,
    intent::{Action, Intent},
    owner, WebState,
};
use crate::{
    core::node_transaction::{neox, Asset, Payment, Quote},
    signing::SignerKeyRef,
    types::{ChainFamily, NodeConfig},
    web::auth::LoginDecision,
};
use anyhow::{bail, ensure, Context, Result};
use axum::{
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Form,
};
use serde::Deserialize;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

enum Review {
    N3(Box<Quote>),
    X(Box<neox::Quote>),
}

impl Review {
    fn check(&self, approval: &str, fee: &str) -> Result<()> {
        match self {
            Self::N3(q) => {
                q.plan.confirm(approval)?;
                ensure!(Asset::Gas.parse_amount(fee)? == q.fee(), "手续费不匹配。");
            }
            Self::X(q) => {
                ensure!(
                    approval == q.approval && neox::parse_gas(fee)? == q.fee(),
                    "预演或手续费上限不匹配。"
                );
            }
        }
        Ok(())
    }

    /// Check the value that distinguishes a submitted transaction from a
    /// downloaded one before any signer is asked. A mistyped transaction ID or
    /// digest must be answered with the refusal page while the reviewed plan
    /// stays available, not spent by a request that never signed.
    fn check_submission(&self, submit: bool, broadcast_txid: &str) -> Result<()> {
        let confirmed = broadcast_txid.trim();
        if !submit {
            ensure!(confirmed.is_empty(), "请重新预演并核对提交方式。");
            return Ok(());
        }
        match self {
            Self::N3(q) => {
                ensure!(confirmed == q.plan.txid(), "交易 ID 与预演不匹配。");
            }
            Self::X(q) => {
                ensure!(confirmed == q.digest(), "签名摘要不匹配。");
            }
        }
        Ok(())
    }
}

pub(super) struct Flow {
    nonce: String,
    created: Instant,
    node: NodeConfig,
    key: SignerKeyRef,
    action: Action,
    quote: Option<Review>,
    submit: bool,
}

impl Flow {
    pub(super) fn begin(
        state: &WebState,
        node: Option<&NodeConfig>,
        intent: &Intent,
    ) -> Result<Option<Self>> {
        if !matches!(
            intent.action,
            Action::Transfer
                | Action::Vote
                | Action::Unvote
                | Action::RegisterCandidate
                | Action::UnregisterCandidate
        ) {
            return Ok(None);
        }
        ensure!(
            intent.value.is_empty(),
            "请只输入「转账」「投票」「撤票」「注册候选人」或「注销候选人」，然后填写专用表单。"
        );
        let node = node.context("请先选择目标节点。")?;
        ensure!(
            intent.action == Action::Transfer || node.node_type.family() == ChainFamily::NeoN3,
            "治理投票、撤票和候选人注册仅支持 Neo N3。"
        );
        ensure!(
            state
                .engine_state()
                .repository
                .lab_profile(&node.id)?
                .is_none(),
            "私链实验室的密钥只用于共识。"
        );
        let key = state
            .workspace
            .load_node_signer_key(&node.id)?
            .context("请先在节点的 Security & Signer 中绑定签名器。")?;
        let registry = state.custody().registry();
        let backend = registry
            .backend(&key.backend_id)
            .context("找不到已绑定的签名器。")?;
        let capabilities = backend.capabilities();
        ensure!(
            match node.node_type.family() {
                ChainFamily::NeoN3 => capabilities.neo_n3_transaction,
                ChainFamily::NeoX => capabilities.neox_transaction,
            },
            "当前签名器不支持所选链的交易。"
        );
        ensure!(
            backend
                .service()
                .is_none_or(|s| s.signing_client().is_some()),
            "请先为签名服务配置独立签名身份。"
        );
        ensure!(
            node.status.is_running() && node.rpc_port != 0,
            "请先启动节点并启用 RPC。"
        );
        Ok(Some(Self {
            nonce: uuid::Uuid::new_v4().simple().to_string(),
            created: Instant::now(),
            node: node.clone(),
            key,
            action: intent.action,
            quote: None,
            submit: false,
        }))
    }

    pub(super) fn expired(&self) -> bool {
        self.created.elapsed() >= Duration::from_secs(120)
    }

    fn check(&self, state: &WebState) -> Result<()> {
        let repo = state.engine_state().repository;
        ensure!(
            !self.expired()
                && repo.node_by_name_or_id(&self.node.id)? == self.node
                && repo.load_node_signer_key(&self.node.id)?.as_ref() == Some(&self.key)
                && repo.lab_profile(&self.node.id)?.is_none(),
            "计划已过期或节点和签名绑定已变化。"
        );
        Ok(())
    }

    pub(super) fn form(&self, nodes: &[NodeConfig]) -> String {
        let label = match self.action {
            Action::Transfer => "原生资产转账",
            Action::Vote => "治理投票",
            Action::Unvote => "撤销当前投票",
            Action::RegisterCandidate => "注册候选人",
            Action::UnregisterCandidate => "注销候选人",
            _ => return String::new(),
        };
        let (path, fields, button) = if let Some(quote) = &self.quote {
            let (summary, approval, genesis, confirm, fee_label) = match quote {
                Review::N3(q) => (
                    q.description(),
                    q.plan.approval(),
                    q.genesis.as_str(),
                    "交易 ID",
                    "手续费合计",
                ),
                Review::X(q) => (
                    q.description(),
                    q.approval.as_str(),
                    q.genesis(),
                    "签名摘要",
                    "手续费上限",
                ),
            };
            let summary = html::escape(&summary);
            let approval = html::escape(approval);
            let genesis = html::escape(genesis);
            let (warning, button) = if self.submit {
                (
                    format!(
                        r#"<p>此操作会向当前节点提交交易。交易上链后无法撤回。请核对网络、地址、金额和费用。</p>
                <label class="field"><span>再次输入上方完整{confirm}，确认提交</span><input name="broadcast_txid" required maxlength="66" autocomplete="off"></label>"#
                    ),
                    "确认签名并提交到网络",
                )
            } else {
                (
                    "<p>将下载签名文件，不广播。持有文件的人可以提交有效交易，请勿分享。</p>"
                        .to_string(),
                    "确认签名并下载，不广播",
                )
            };
            (
                "sign",
                format!(
                    r#"<pre class="assistant-answer">{summary}</pre>
                <input type="hidden" name="approval" value="{approval}">
                <p>创世区块 {genesis}</p>{warning}
                <label class="field"><span>重新输入{fee_label}（GAS）</span><input name="fee" inputmode="decimal" required></label>
                <label class="field"><span>重新验证工作台登录令牌（切勿填写钱包密码）</span><input type="password" name="token" autocomplete="off" required></label>"#
                ),
                button,
            )
        } else {
            let peers = nodes
                .iter()
                .filter(|n| {
                    n.id != self.node.id
                        && n.network == self.node.network
                        && n.node_type.family() == self.node.node_type.family()
                        && n.status.is_running()
                        && n.rpc_port != 0
                        && n.rpc_port != self.node.rpc_port
                })
                .map(|n| {
                    format!(
                        r#"<option value="{}">{} · {} {}</option>"#,
                        html::escape(&n.id),
                        html::escape(&n.name),
                        n.node_type,
                        html::escape(&n.runtime_version)
                    )
                })
                .collect::<String>();
            let fields = match self.action {
                Action::Transfer if self.node.node_type.family() == ChainFamily::NeoX => {
                    r#"<input type="hidden" name="asset" value="GAS">
                    <label class="field"><span>Neo X 原生 GAS 数量（最多 18 位小数）</span><input name="amount" inputmode="decimal" required maxlength="40"></label>
                    <label class="field"><span>Neo X 收款地址（0x 开头）</span><input name="recipient" required pattern="0x[0-9a-fA-F]{40}" maxlength="42"></label>"#
                }
                Action::Transfer => {
                    r#"<label class="field"><span>资产</span><select name="asset"><option>GAS</option><option>NEO</option></select></label>
                    <label class="field"><span>数量（NEO 整数或 GAS 最多八位小数）</span><input name="amount" inputmode="decimal" required maxlength="30"></label>
                    <label class="field"><span>收款地址</span><input name="recipient" required maxlength="35"></label>"#
                }
                Action::Vote => {
                    r#"<label class="field"><span>候选人压缩公钥（66 位十六进制）</span><input name="candidate" pattern="0[23][a-fA-F0-9]{64}" required></label>"#
                }
                Action::RegisterCandidate => {
                    r#"<p>链上只接受候选人本人签名，公钥必须属于当前签名地址。注册价格由链上参数决定（默认 1000 GAS），计入系统费。</p>
                    <label class="field"><span>候选人压缩公钥（66 位十六进制）</span><input name="candidate" pattern="0[23][a-fA-F0-9]{64}" required></label>"#
                }
                Action::UnregisterCandidate => {
                    r#"<p>链上只接受候选人本人签名，公钥必须属于当前签名地址。注销后该公钥不再是候选人，票数清零且无法恢复。</p>
                    <label class="field"><span>候选人压缩公钥（66 位十六进制）</span><input name="candidate" pattern="0[23][a-fA-F0-9]{64}" required></label>"#
                }
                _ => "<p>将预演从当前签名地址撤销投票。</p>",
            };
            (
                "preview",
                format!(
                    r#"{fields}<label class="field"><span>独立核验节点（可选，建议选择另一客户端）</span><select name="witness">
                <option value="">仅使用当前节点</option>{peers}</select></label>
                <label class="field"><span>预演后如何处理</span><select name="delivery">
                <option value="download">仅下载签名文件</option>
                <option value="submit">复核后签名并提交到网络</option></select></label>"#
                ),
                "预演并估算手续费",
            )
        };
        let node = html::escape(&self.node.id);
        let route = html::escape(&format!(
            "{} · {} · {} · {} / {}",
            self.node.name, self.node.network, self.node.id, self.key.backend_id, self.key.key_id
        ));
        format!(
            r#"<form method="post" action="/assistant/{path}" class="assistant-compose" autocomplete="off">
            <h2>{label}</h2><p>{route}</p>
            <input type="hidden" name="nonce" value="{}">
            <input type="hidden" name="node" value="{node}">
            {fields}<div class="actions"><button type="submit" class="btn primary">{button}</button>{}</div></form>
            <form method="post" action="/assistant" class="actions">
            <input type="hidden" name="node" value="{node}">
            <button type="submit" name="cancel" value="1" class="btn">取消</button>
            <small>本步限两分钟。新提问会清除表单。预演成功不保证上链。</small></form>"#,
            self.nonce,
            html::pending_marker("正在核验…")
        )
    }

    fn take(state: &WebState, owner: &str, nonce: &str, node: &str, sign: bool) -> Result<Self> {
        state.conversations.with(owner, |chat| {
            ensure!(!chat.busy, "助手正在处理另一条请求。");
            ensure!(
                chat.transaction.as_ref().is_some_and(|tx| tx.nonce == nonce
                    && tx.node.id == node
                    && tx.quote.is_some() == sign),
                "操作已失效，请重新提问。"
            );
            let flow = chat.transaction.take().context("请重新提问。")?;
            chat.busy = true;
            Ok(flow)
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Draft {
    node: String,
    nonce: String,
    recipient: String,
    amount: String,
    asset: String,
    candidate: String,
    delivery: String,
    witness: String,
}

impl Draft {
    fn payment(&self, action: Action) -> Result<Payment> {
        let transfer =
            !self.recipient.is_empty() || !self.amount.is_empty() || !self.asset.is_empty();
        match action {
            Action::Transfer if self.candidate.is_empty() => {
                let asset = match self.asset.as_str() {
                    "NEO" => Asset::Neo,
                    "GAS" => Asset::Gas,
                    _ => bail!("请选择 NEO 或 GAS。"),
                };
                Ok(Payment::Transfer {
                    asset,
                    amount: asset.parse_amount(&self.amount)?,
                    recipient: self.recipient.trim().into(),
                })
            }
            Action::Vote if !transfer => Ok(Payment::Vote {
                candidate: self.candidate.trim().into(),
            }),
            Action::Unvote if !transfer && self.candidate.is_empty() => Ok(Payment::Unvote {}),
            Action::RegisterCandidate if !transfer => Ok(Payment::RegisterCandidate {
                public_key: self.candidate.trim().into(),
            }),
            Action::UnregisterCandidate if !transfer => Ok(Payment::UnregisterCandidate {
                public_key: self.candidate.trim().into(),
            }),
            _ => bail!("表单与操作不匹配。"),
        }
    }
}

fn back(node: &str) -> Response {
    Redirect::to(&format!("/assistant?node={}", html::urlencoding_lite(node))).into_response()
}

fn sign_refused_body(reason: &str, kept: bool) -> String {
    let follow_up = if kept {
        "<p>本次确认仍然有效，请核对上述内容后在原表单中重新提交；预演仍受原有时间限制。</p>"
            .to_string()
    } else {
        r#"<p>本次确认已失效。请核对工作台令牌、手续费和完整交易 ID 或签名摘要，检查节点、核验记录与签名策略。</p>
            <p>如果选择了提交，请先用交易 ID 查回执和事件记录，避免重复转账。</p>"#
            .to_string()
    };
    format!(
        r#"<h2>签名请求未完成</h2>{}{}<a class="btn" href="/assistant">返回助手</a>"#,
        html::notice("danger", &format!("签名未完成：{reason}")),
        follow_up
    )
}

fn denied() -> Response {
    (StatusCode::CONFLICT, Html(html::layout("AI assistant", "assistant", "",
        r#"<h2>登录令牌验证失败</h2><p>预演没有被消耗。请返回助手重新输入令牌；超过两分钟，或节点与签名绑定发生变化后，需要重新提问。</p>
        <a class="btn" href="/assistant">返回助手</a>"#))).into_response()
}

fn failure() -> Response {
    (StatusCode::CONFLICT, Html(html::layout("AI assistant", "assistant", "",
        r#"<p>交易请求已过期或无法验证。请返回助手重新预演。</p><a class="btn" href="/assistant">返回助手</a>"#))).into_response()
}

fn preview_quote(state: &WebState, flow: &mut Flow, input: &Draft) -> Result<()> {
    let witness = if input.witness.is_empty() {
        None
    } else {
        Some(
            state
                .workspace
                .list_nodes()?
                .into_iter()
                .find(|n| n.id == input.witness)
                .context("找不到独立核验节点。")?,
        )
    };
    flow.submit = match input.delivery.as_str() {
        "" | "download" => false,
        "submit" => true,
        _ => bail!("请选择签名结果的处理方式。"),
    };
    let engine = state.engine_state();
    let signer_registry = engine.signer_registry();
    let quote = match flow.node.node_type.family() {
        ChainFamily::NeoX => {
            ensure!(
                flow.action == Action::Transfer
                    && input.asset == "GAS"
                    && input.candidate.is_empty(),
                "Neo X 仅支持原生 GAS 转账。"
            );
            Review::X(Box::new(neox::Quote::build(
                &engine.repository,
                &signer_registry,
                flow.node.clone(),
                &flow.key,
                &input.recipient,
                &input.amount,
                witness,
            )?))
        }
        ChainFamily::NeoN3 => Review::N3(Box::new(Quote::build(
            &engine.repository,
            &signer_registry,
            flow.node.clone(),
            &flow.key,
            input.payment(flow.action)?,
            witness,
        )?)),
    };
    flow.quote = Some(quote);
    flow.created = Instant::now();
    flow.nonce = uuid::Uuid::new_v4().simple().to_string();
    Ok(())
}

pub(crate) async fn preview(
    State(state): State<WebState>,
    headers: HeaderMap,
    Form(input): Form<Draft>,
) -> Response {
    let Ok(key) = owner(&headers) else {
        return failure();
    };
    let Ok(mut flow) = Flow::take(&state, &key, &input.nonce, &input.node, false) else {
        return failure();
    };
    let _reservation = super::Reservation(&state.conversations, &key);
    let worker = state.clone();
    let node = input.node.clone();
    // A failed preview keeps the blank form when the request itself is still
    // valid: a mistyped amount or address should be corrected, not answered
    // with a lost form and a command to start over.
    let outcome =
        tokio::task::spawn_blocking(move || -> Result<Flow, Box<(Flow, bool, anyhow::Error)>> {
            if let Err(error) = flow.check(&worker) {
                return Err(Box::new((flow, false, error)));
            }
            if let Err(error) = preview_quote(&worker, &mut flow, &input) {
                let retryable = !flow.expired();
                return Err(Box::new((flow, retryable, error)));
            }
            match flow.check(&worker) {
                Ok(()) => Ok(flow),
                Err(error) => Err(Box::new((flow, false, error))),
            }
        })
        .await;
    let updated = state.conversations.with(&key, |chat| {
        ensure!(chat.busy, "会话已关闭。");
        chat.updated = Instant::now();
        match outcome {
            Ok(Ok(flow)) => chat.transaction = Some(flow),
            Ok(Err(failure)) => {
                let (flow, retryable, error) = *failure;
                let kept = retryable && !flow.expired();
                if kept {
                    chat.transaction = Some(flow);
                }
                let mut message = format!("预演失败。{error}");
                if kept {
                    message.push_str(" 表单已保留，可修改后重新提交。");
                }
                chat.turns.push_back((
                    "交易预演".into(),
                    crate::redaction::redact_sensitive_text(&message),
                ));
                if chat.turns.len() > 6 {
                    chat.turns.pop_front();
                }
            }
            Err(_) => {
                chat.turns
                    .push_back(("交易预演".into(), "预演未完成，请重新提问。".into()));
                if chat.turns.len() > 6 {
                    chat.turns.pop_front();
                }
            }
        }
        Ok(())
    });
    if updated.is_ok() {
        back(&node)
    } else {
        failure()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approval {
    node: String,
    nonce: String,
    approval: String,
    fee: String,
    token: String,
    #[serde(default)]
    broadcast_txid: String,
}

pub(crate) async fn sign(
    State(state): State<WebState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(input): Form<Approval>,
) -> Response {
    let token = Zeroizing::new(input.token);
    let Ok(key) = owner(&headers) else {
        return failure();
    };
    // The confirmation stays single-use, but only a request that can actually
    // sign may spend it. Taking it first turned a mistyped token into a lost
    // preview: the operator had already reviewed the plan and was left with
    // nothing to retry.
    if state.auth.authenticate(peer.ip(), &token) != LoginDecision::Accepted {
        return denied();
    }
    let Ok(flow) = Flow::take(&state, &key, &input.nonce, &input.node, true) else {
        return failure();
    };
    let _reservation = super::Reservation(&state.conversations, &key);
    // A mistyped fee or approval is caught before any signer is asked, so it
    // must not cost the operator the plan they already reviewed. The flow is
    // put back and the page shows why it was refused.
    let validation = match flow.quote.as_ref() {
        Some(quote) => quote
            .check(&input.approval, &input.fee)
            .and_then(|()| quote.check_submission(flow.submit, &input.broadcast_txid)),
        None => Err(anyhow::anyhow!("缺少预演。")),
    };
    if let Err(error) = validation {
        let restored = state
            .conversations
            .with(&key, |chat| {
                let kept = chat.busy && chat.transaction.is_none();
                if kept {
                    chat.transaction = Some(flow);
                }
                Ok(kept)
            })
            .unwrap_or(false);
        let mut message = format!("{error}");
        if !restored {
            message.push_str("（助手会话已关闭或过期，预演无法保留，请重新预演）");
        }
        let reason = crate::redaction::redact_sensitive_text(&message);
        let body = sign_refused_body(&reason, restored);
        return (
            StatusCode::CONFLICT,
            Html(html::layout("AI assistant", "assistant", "", &body)),
        )
            .into_response();
    }
    let worker = state.clone();
    let node = input.node.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<Delivery> {
        let quote = flow.quote.as_ref().context("缺少预演。")?;
        flow.check(&worker)?;
        let engine = worker.engine_state();
        let repo = &engine.repository;
        let signer_registry = engine.signer_registry();
        let registry = &signer_registry;
        if flow.submit {
            let confirmed = input.broadcast_txid.trim();
            return match quote {
                Review::N3(q) => q.sign_and_submit(repo, registry, &input.approval, confirmed),
                Review::X(q) => q.sign_and_submit(repo, registry, &input.approval, confirmed),
            }
            .map(Delivery::Submitted);
        }
        ensure!(
            input.broadcast_txid.is_empty(),
            "请重新预演并核对提交方式。"
        );
        let (result, disposition) = match quote {
            Review::N3(q) => {
                q.check_genesis()?;
                (
                    q.plan.sign(repo, registry, &input.approval)?,
                    r#"attachment; filename="neo-n3-signed.json""#,
                )
            }
            Review::X(q) => (
                q.sign(repo, registry, &input.approval)?,
                r#"attachment; filename="neo-x-signed.json""#,
            ),
        };
        Ok(Delivery::Download(
            serde_json::to_vec_pretty(&result)?,
            disposition,
        ))
    })
    .await;
    let _ = state.conversations.with(&key, |chat| {
        ensure!(chat.busy, "会话已关闭。");
        chat.updated = Instant::now();
        if let Ok(Ok(Delivery::Submitted(message))) = &outcome {
            chat.turns.push_back(("提交交易".into(), message.clone()));
            if chat.turns.len() > 6 {
                chat.turns.pop_front();
            }
            chat.receipt_node = Some(super::ReceiptLookup::Direct(node.clone()));
        }
        Ok(())
    });
    match outcome {
        Ok(Ok(Delivery::Submitted(_))) => back(&node),
        Ok(Ok(Delivery::Download(bytes, disposition))) => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CONTENT_DISPOSITION, disposition),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        other => {
            let reason = match other {
                Ok(Err(error)) => format!("{error:#}"),
                Err(error) => format!("签名任务未完成：{error}"),
                Ok(Ok(_)) => "签名请求没有返回结果。".to_string(),
            };
            let reason = crate::redaction::redact_sensitive_text(&reason);
            let body = sign_refused_body(&reason, false);
            (
                StatusCode::CONFLICT,
                Html(html::layout("AI assistant", "assistant", "", &body)),
            )
                .into_response()
        }
    }
}

enum Delivery {
    Download(Vec<u8>, &'static str),
    Submitted(String),
}
