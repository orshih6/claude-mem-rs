//! Any OpenAI-compatible `/chat/completions` endpoint: Ollama, llama.cpp
//! `llama-server`, LM Studio, vLLM. No key unless `api_key_env` names an env
//! variable that holds one.

use std::time::Duration;

use async_trait::async_trait;
use cmr_core::config::ProviderConfig;
use cmr_core::prompts::Prompt;
use serde_json::{json, Value};

use crate::{ProviderError, TextModel};

pub struct OpenAiCompatible {
    name: String,
    url: String,
    model: String,
    api_key: Option<String>,
    max_tokens: Option<u32>,
    temperature: f32,
    client: reqwest::Client,
}

impl OpenAiCompatible {
    pub fn new(name: &str, pc: &ProviderConfig, timeout: Duration) -> Result<Self, String> {
        let base = pc
            .base_url
            .clone()
            .filter(|u| !u.trim().is_empty())
            .ok_or("base_url is not set")?;
        let model = pc
            .model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .ok_or("model is not set")?;
        let api_key = pc
            .api_key_env
            .as_deref()
            .filter(|e| !e.is_empty())
            .and_then(|e| std::env::var(e).ok())
            .filter(|k| !k.is_empty());
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(OpenAiCompatible {
            name: name.to_string(),
            url: format!("{}/chat/completions", base.trim_end_matches('/')),
            model,
            api_key,
            max_tokens: pc.max_tokens,
            temperature: pc.temperature.unwrap_or(0.2),
            client,
        })
    }
}

#[async_trait]
impl TextModel for OpenAiCompatible {
    fn id(&self) -> String {
        format!("{}:{}", self.name, self.model)
    }

    async fn complete(&self, prompt: &Prompt) -> Result<String, ProviderError> {
        let mut body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": prompt.system},
                {"role": "user", "content": prompt.user},
            ],
            "temperature": self.temperature,
            "stream": false,
        });
        if let Some(m) = self.max_tokens {
            body["max_tokens"] = json!(m);
        }
        let mut req = self.client.post(&self.url).json(&body);
        if let Some(k) = &self.api_key {
            req = req.bearer_auth(k);
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                ProviderError::Timeout
            } else if e.is_connect() {
                ProviderError::Unavailable(format!("cannot connect to {}", self.url))
            } else {
                ProviderError::Other(e.to_string())
            }
        })?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let text = resp.text().await.map_err(|e| {
            if e.is_timeout() {
                ProviderError::Timeout
            } else {
                ProviderError::Other(e.to_string())
            }
        })?;
        let short = |t: &str| t.chars().take(300).collect::<String>();
        match status {
            200..=299 => {}
            429 => return Err(ProviderError::RateLimited { retry_after }),
            401 | 403 => return Err(ProviderError::Auth(short(&text))),
            402 => return Err(ProviderError::Quota(short(&text))),
            404 => return Err(ProviderError::Unavailable(format!("404: {}", short(&text)))),
            _ => {
                return Err(ProviderError::Other(format!(
                    "HTTP {status}: {}",
                    short(&text)
                )))
            }
        }
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| ProviderError::BadOutput(format!("response is not JSON: {e}")))?;
        v.pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ProviderError::BadOutput("no choices[0].message.content".into()))
    }
}
