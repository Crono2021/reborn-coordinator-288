//! The language models a bot answers with. Every supported service speaks the
//! OpenAI "chat completions" format, so one client serves them all. The
//! addresses are fixed: the panel chooses a service, never a URL.

use reborn_providers::net_guard::{NetPolicy, guarded_client};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

/// Longest answer asked for, in tokens.
const MAX_TOKENS: u32 = 1200;
/// The same when the model thinks first: its thoughts count too.
const MAX_TOKENS_THINKING: u32 = 4000;
/// Without thinking a model answers in a second or two. Now and then
/// Cloudflare leaves a request hanging for ever: past this, ask again.
const QUICK: Duration = Duration::from_secs(8);
/// Tools run for one answer at most.
const MAX_TOOL_CALLS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Cloudflare,
    Groq,
    Openrouter,
    Mistral,
}

/// How much the model thinks before writing. Thinking makes it slower and
/// spends more of the free allowance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reasoning {
    /// Nothing, or the least the model allows.
    #[default]
    Off,
    Low,
    Medium,
    /// For models that only know on and off, on.
    High,
}

impl Reasoning {
    /// The level for models that always think.
    fn effort(self) -> &'static str {
        match self {
            Reasoning::Off | Reasoning::Low => "low",
            Reasoning::Medium => "medium",
            Reasoning::High => "high",
        }
    }
}

/// A service, the key to use it and the model that answers. No `Debug`: it
/// holds the key.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Ai {
    pub provider: Provider,
    /// Only Cloudflare needs it (it is part of the address, not a secret).
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub api_key: String,
    pub model: String,
    #[serde(default)]
    pub reasoning: Reasoning,
}

impl Ai {
    /// What is missing or wrong, if anything. A key may still be missing.
    pub fn check(&self) -> Result<(), &'static str> {
        let model_ok = (1..=120).contains(&self.model.len())
            && self
                .model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@/_.:-".contains(&b));
        if !model_ok {
            return Err("invalid AI model name");
        }
        if !self.api_key.is_empty()
            && !((16..=400).contains(&self.api_key.len())
                && self.api_key.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err("invalid AI key");
        }
        if !self.account_id.is_empty()
            && !(self.account_id.len() == 32
                && self.account_id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("the Cloudflare account id has 32 characters (0-9, a-f)");
        }
        Ok(())
    }

    /// Whether it has everything needed to answer.
    pub fn ready(&self) -> bool {
        !self.api_key.is_empty()
            && (self.provider != Provider::Cloudflare || !self.account_id.is_empty())
    }
}

/// Where the services live; overridable for tests.
#[derive(Debug, Clone)]
pub struct AiEndpoint {
    /// Replaces the address of every service.
    pub base: Option<String>,
    pub policy: NetPolicy,
    pub timeout: Duration,
}

impl Default for AiEndpoint {
    fn default() -> Self {
        Self {
            base: None,
            policy: NetPolicy::STRICT,
            timeout: Duration::from_secs(45),
        }
    }
}

/// Why a service did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fault {
    /// The key (or the account id) is not valid.
    Auth,
    /// The free allowance is used up.
    Quota,
    /// Too many requests at once, or the service is overloaded.
    Busy,
    /// It refused the request (e.g. a model that does not exist).
    Rejected,
    Network,
    /// It answered nothing.
    Empty,
}

#[derive(Debug, Clone, Serialize)]
pub struct AiError {
    pub kind: Fault,
    pub detail: String,
    /// Seconds the service asked to wait.
    #[serde(skip)]
    pub retry_after: Option<u64>,
    /// Spent before failing.
    #[serde(skip)]
    pub neurons: Option<f64>,
}

impl AiError {
    fn new(kind: Fault, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            retry_after: None,
            neurons: None,
        }
    }
}

/// What a service answered.
#[derive(Debug)]
pub struct Answer {
    pub text: String,
    /// Cloudflare's unit of its daily free allowance, when it says it.
    pub neurons: Option<f64>,
}

/// Runs a tool the model asked for: (name, arguments) → text for the model.
pub trait Tools: Send + Sync {
    fn list(&self) -> Vec<Value>;
    fn run(&self, name: &str, args: &Value) -> impl Future<Output = String> + Send;
}

pub struct AiClient {
    http: reqwest::Client,
    endpoint: AiEndpoint,
}

impl AiClient {
    pub fn new(endpoint: AiEndpoint) -> Result<Self, String> {
        Ok(Self {
            http: guarded_client(endpoint.policy, reborn_providers::http::USER_AGENT)
                .map_err(|e| e.to_string())?,
            endpoint,
        })
    }

    /// `size` is that of the request: a long one takes longer to read.
    fn timeout(&self, ai: &Ai, size: usize) -> Duration {
        // GPT-OSS always thinks.
        if ai.reasoning == Reasoning::Off && !ai.model.contains("gpt-oss") {
            let reading = Duration::from_secs(size as u64 / 20_000);
            self.endpoint.timeout.min(QUICK + reading)
        } else {
            self.endpoint.timeout
        }
    }

    fn url(&self, ai: &Ai) -> String {
        let base = match (&self.endpoint.base, ai.provider) {
            (Some(b), _) => b.trim_end_matches('/').to_string(),
            (None, Provider::Cloudflare) => format!(
                "https://api.cloudflare.com/client/v4/accounts/{}/ai/v1",
                ai.account_id
            ),
            (None, Provider::Groq) => "https://api.groq.com/openai/v1".into(),
            (None, Provider::Openrouter) => "https://openrouter.ai/api/v1".into(),
            (None, Provider::Mistral) => "https://api.mistral.ai/v1".into(),
        };
        format!("{base}/chat/completions")
    }

    /// Answers `user` following `system`. The model may use the tools once.
    pub async fn answer(
        &self,
        ai: &Ai,
        system: &str,
        user: &str,
        tools: &impl Tools,
    ) -> Result<Answer, AiError> {
        let mut messages = vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": user}),
        ];
        let mut list = tools.list();
        let mut first = self.complete(ai, body(ai, &messages, &list, "auto")).await;
        // Some services refuse the request when the model misuses a tool:
        // it can still answer without them.
        if !list.is_empty() && matches!(&first, Err(e) if e.kind == Fault::Rejected) {
            list.clear();
            first = self.complete(ai, body(ai, &messages, &list, "none")).await;
        }
        let (mut msg, mut neurons) = first?;
        let calls: Vec<Value> = msg["tool_calls"]
            .as_array()
            .map(|c| c.iter().take(MAX_TOOL_CALLS).cloned().collect())
            .unwrap_or_default();
        if !calls.is_empty() {
            messages.push(json!({
                "role": "assistant",
                "content": msg["content"].as_str().unwrap_or(""),
                "tool_calls": calls,
            }));
            for call in &calls {
                let f = &call["function"];
                // The arguments are JSON inside a string; some services send
                // the object itself.
                let args = match &f["arguments"] {
                    Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
                    other => other.clone(),
                };
                let out = tools.run(f["name"].as_str().unwrap_or(""), &args).await;
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call["id"],
                    "content": out,
                }));
            }
            let (second, more) = self
                .complete(ai, body(ai, &messages, &list, "none"))
                .await
                .map_err(|e| AiError { neurons, ..e })?;
            msg = second;
            neurons = neurons.map(|n| n + more.unwrap_or(0.0));
        }
        let text = clean(msg["content"].as_str().unwrap_or(""));
        if text.is_empty() {
            return Err(AiError {
                neurons,
                ..AiError::new(Fault::Empty, "empty answer")
            });
        }
        Ok(Answer { text, neurons })
    }

    /// One request; the message of the first choice and what it spent.
    async fn complete(&self, ai: &Ai, body: Value) -> Result<(Value, Option<f64>), AiError> {
        let r = self
            .http
            .post(self.url(ai))
            .bearer_auth(&ai.api_key)
            .timeout(self.timeout(ai, body.to_string().len()))
            .json(&body)
            .send()
            .await
            .map_err(network)?;
        let status = r.status().as_u16();
        let retry_after = r
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let text = r.text().await.map_err(network)?;
        let v: Value = serde_json::from_str(&text).unwrap_or_default();
        if status == 200 {
            return Ok((
                v["choices"][0]["message"].clone(),
                v["usage"]["neurons"].as_f64(),
            ));
        }
        let detail = [
            &v["error"]["message"],
            &v["errors"][0]["message"],
            &v["message"],
            &v["error"],
        ]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or("no details")
        .replace(&ai.api_key, "[REDACTED]");
        let detail: String = reborn_core::redact(&detail).chars().take(200).collect();
        Err(AiError {
            kind: fault(status, &text),
            detail: format!("HTTP {status}: {detail}"),
            retry_after,
            neurons: None,
        })
    }
}

fn network(e: reqwest::Error) -> AiError {
    let detail = if e.is_timeout() {
        "the service took too long to answer".into()
    } else {
        e.without_url().to_string()
    };
    AiError::new(Fault::Network, detail)
}

fn fault(status: u16, body: &str) -> Fault {
    let body = body.to_ascii_lowercase();
    match status {
        401 | 403 => Fault::Auth,
        402 => Fault::Quota,
        // 3036 is Cloudflare's "daily free allocation used up"
        429 if ["3036", "daily", "per day", "per-day"]
            .iter()
            .any(|w| body.contains(w)) =>
        {
            Fault::Quota
        }
        408 | 429 | 500..=599 => Fault::Busy,
        _ => Fault::Rejected,
    }
}

fn body(ai: &Ai, messages: &[Value], tools: &[Value], choice: &str) -> Value {
    let mut b = json!({
        "model": ai.model,
        "messages": messages,
        "temperature": 0.8,
    });
    if !tools.is_empty() {
        b["tools"] = tools.into();
        b["tool_choice"] = choice.into();
    }
    let thinks = ai.reasoning != Reasoning::Off;
    let most = if thinks {
        MAX_TOKENS_THINKING
    } else {
        MAX_TOKENS
    };
    let limit = match ai.provider {
        Provider::Groq => "max_completion_tokens",
        _ => "max_tokens",
    };
    b[limit] = most.into();
    let model = ai.model.as_str();
    match ai.provider {
        // GPT-OSS always thinks: it only takes low, medium and high.
        Provider::Cloudflare | Provider::Groq if model.contains("gpt-oss") => {
            b["reasoning_effort"] = ai.reasoning.effort().into();
        }
        // These two only know on and off.
        Provider::Cloudflare if model.contains("glm") || model.contains("gemma-4") => {
            b["chat_template_kwargs"] = json!({"enable_thinking": thinks});
        }
        Provider::Groq if model.contains("qwen3") && !thinks => {
            b["reasoning_effort"] = "none".into();
        }
        Provider::Openrouter if model.contains("glm-5") => {
            b["reasoning"] = json!({"effort": ai.reasoning.effort()});
        }
        // Any other model: only told when asked for.
        _ if thinks => b["reasoning_effort"] = ai.reasoning.effort().into(),
        _ => {}
    }
    b
}

/// The answer as plain text: no thoughts, no Markdown, and short enough for
/// one Telegram message.
fn clean(s: &str) -> String {
    let mut s = s.to_string();
    while let Some(start) = s.find("<think>") {
        let end = s[start..]
            .find("</think>")
            .map_or(s.len(), |e| start + e + "</think>".len());
        s.replace_range(start..end, "");
    }
    // Some models leave only the closing tag.
    if let Some(end) = s.find("</think>") {
        s.replace_range(..end + "</think>".len(), "");
    }
    // Telegram counts its 4096 characters in UTF-16 units (an emoji is two).
    let mut left = 3_900;
    s.replace("**", "")
        .trim()
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= left;
            left = left.saturating_sub(c.len_utf16());
            fits
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_plain_text() {
        assert_eq!(clean("<think>hmm</think>\n**Hola**, tío"), "Hola, tío");
        assert_eq!(clean("hmm</think> Vale"), "Vale");
        assert_eq!(clean("<think>sin acabar"), "");
        assert_eq!(clean(&"😴".repeat(5_000)).encode_utf16().count(), 3_900);
    }

    #[test]
    fn tells_a_used_up_allowance_from_a_busy_service() {
        let q = r#"{"errors":[{"code":3036,"message":"You have used up your allocation"}]}"#;
        assert_eq!(fault(429, q), Fault::Quota);
        assert_eq!(fault(429, r#"{"errors":[{"code":3040}]}"#), Fault::Busy);
        assert_eq!(fault(429, "Limit on tokens per day (TPD)"), Fault::Quota);
        assert_eq!(fault(401, ""), Fault::Auth);
        assert_eq!(fault(404, ""), Fault::Rejected);
    }

    #[test]
    fn each_model_is_asked_to_think_in_its_own_way() {
        let ask = |model: &str, reasoning| {
            let ai = Ai {
                provider: Provider::Cloudflare,
                account_id: String::new(),
                api_key: String::new(),
                model: model.into(),
                reasoning,
            };
            body(&ai, &[], &[], "auto")
        };
        let gemma = "@cf/google/gemma-4-26b-a4b-it";
        let thinking = |b: &Value| b["chat_template_kwargs"]["enable_thinking"].clone();
        assert_eq!(thinking(&ask(gemma, Reasoning::Off)), false);
        assert_eq!(thinking(&ask(gemma, Reasoning::High)), true);
        let oss = "@cf/openai/gpt-oss-120b";
        assert_eq!(ask(oss, Reasoning::Off)["reasoning_effort"], "low");
        assert_eq!(ask(oss, Reasoning::Medium)["reasoning_effort"], "medium");
        let b = ask("@cf/otro/modelo", Reasoning::Off);
        assert!(b.get("reasoning_effort").is_none() && b.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn checks_what_is_typed() {
        let mut ai = Ai {
            provider: Provider::Cloudflare,
            account_id: String::new(),
            api_key: "x".repeat(40),
            model: "@cf/zai-org/glm-4.7-flash".into(),
            reasoning: Reasoning::Off,
        };
        assert!(ai.check().is_ok());
        assert!(!ai.ready(), "Cloudflare needs the account id");
        ai.account_id = "a".repeat(32);
        assert!(ai.check().is_ok() && ai.ready());
        ai.account_id = "../../x".into();
        assert!(ai.check().is_err());
        ai.account_id.clear();
        ai.model = "a b".into();
        assert!(ai.check().is_err());
    }
}
