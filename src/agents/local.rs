//! Optional, operator-configured loopback inference. No tool invocation or
//! authority is delegated to the text service. Never forward a session cookie,
//! raw log, workspace path, inventory, signer metadata or past chat.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{io::Read, time::Duration};

pub(crate) struct Local {
    pub port: u16,
    pub model: String,
}

impl Local {
    pub fn configured() -> Result<Option<Self>> {
        let Ok(model) = std::env::var("NEONEXUS_CHAT_MODEL") else {
            return Ok(None);
        };
        ensure!(
            !model.trim().is_empty() && model.len() <= 160 && !model.chars().any(char::is_control),
            "检查 NEONEXUS_CHAT_MODEL。"
        );
        let port = std::env::var("NEONEXUS_CHAT_PORT")
            .unwrap_or_else(|_| "11434".into())
            .parse::<u16>()
            .context("检查 NEONEXUS_CHAT_PORT。")?;
        ensure!(port > 0, "本机模型端口不能为零。");
        Ok(Some(Self { model, port }))
    }

    pub(crate) fn complete(&self, instruction: &str, input: &str) -> Result<String> {
        self.complete_within(instruction, input, Duration::from_secs(25))
    }
    pub(crate) fn complete_within(
        &self,
        instruction: &str,
        input: &str,
        timeout: Duration,
    ) -> Result<String> {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _slot = SLOTS
            .try_acquire()
            .context("模型正在处理其他问题，请稍后重试。")?;
        let request = json!({"model":self.model, "stream":false, "temperature":0, "max_tokens":512,
            "messages":[{"role":"system","content":instruction},{"role":"user","content":input}]});
        let response = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(timeout)
            .build()
            .post(&format!(
                "http://127.0.0.1:{}/v1/chat/completions",
                self.port
            ))
            .set("Content-Type", "application/json")
            .send_string(&request.to_string())
            .map_err(|_| {
                anyhow::anyhow!("本机模型未响应。请检查推理服务，或输入「帮助」使用内置指令。")
            })?;
        ensure!(
            response.status() == 200 && crate::utils::data_headers_allow_parsing(&response),
            "本机模型请求未完成。"
        );
        let mut raw = Vec::new();
        response.into_reader().take(65537).read_to_end(&mut raw)?;
        ensure!(raw.len() <= 65536, "模型响应过长。");
        let result: Value = serde_json::from_slice(&raw).context("本机模型响应格式无效。")?;
        let reply = result
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.len() <= 8192)
            .context("未收到可用的模型回复。")?;
        Ok(reply.trim().to_owned())
    }
}
