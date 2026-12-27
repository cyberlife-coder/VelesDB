//! Optional Ollama backend — same extractor-style contract `velesdb-memory`
//! documents (base URL + model, env-configured), probed with a short timeout.
//! Absent or unreachable means the caller falls back to the offline router;
//! the agent never *requires* an LLM.

use super::{tools, AgentReport, Iteration, MaxIterations};
use velesdb_core::Database;

/// Resolved backend endpoint.
pub struct Backend {
    /// Base URL, e.g. `http://127.0.0.1:11434`.
    pub url: String,
    /// Model tag, e.g. `qwen3:4b`.
    pub model: String,
}

/// Where the agent's optional LLM is configured to live. Read from the
/// environment once, at the CLI boundary ([`Self::from_env`]), then passed
/// down: nothing below reads `VELESDB_AGENT_*` itself, so a run (or a test)
/// is decided by the endpoint it is given, not by process-global state
/// another thread may be changing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmEndpoint {
    /// Base URL, e.g. `http://127.0.0.1:11434`.
    pub url: String,
    /// Model tag, e.g. `qwen3:4b`.
    pub model: String,
}

impl LlmEndpoint {
    /// The URL used when `VELESDB_AGENT_URL` is unset: a local Ollama.
    pub const DEFAULT_URL: &'static str = "http://127.0.0.1:11434";
    /// The model used when `VELESDB_AGENT_MODEL` is unset.
    pub const DEFAULT_MODEL: &'static str = "qwen3:4b";

    /// `VELESDB_AGENT_URL` / `VELESDB_AGENT_MODEL`, else the defaults.
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            url: std::env::var("VELESDB_AGENT_URL").unwrap_or_else(|_| Self::DEFAULT_URL.into()),
            model: std::env::var("VELESDB_AGENT_MODEL")
                .unwrap_or_else(|_| Self::DEFAULT_MODEL.into()),
        }
    }
}

/// Probe `{endpoint.url}/api/tags` (400 ms timeout). `Err(cause)` = offline
/// mode, with the reason the caller shows as the fallback notice:
/// unreachable, non-2xx, unparsable, or a model list that lacks the model —
/// otherwise `/api/generate` just 404s mid-loop.
pub fn backend(endpoint: &LlmEndpoint) -> Result<Backend, String> {
    let LlmEndpoint { url, model } = endpoint.clone();
    let tags = probe_tags(&format!("{url}/api/tags"))?;
    // Unknown response shapes don't block the backend — a mid-loop
    // transport failure falls back to offline anyway.
    match tags.get("models").and_then(|m| m.as_array()) {
        Some(models) if !model_pulled(models, &model) => Err(format!(
            "model '{model}' not pulled at {url} — try `ollama pull {model}`"
        )),
        _ => Ok(Backend { url, model }),
    }
}

/// A client that gives up after `timeout`; `http://` or `https://`, by the
/// URL. On a system that has no root certificates, as a minimal container has
/// none, `http://` works and no `https://` server is trusted.
fn http_client(timeout: std::time::Duration) -> Result<reqwest::Client, String> {
    crate::helpers::install_crypto_provider();
    let builder = || reqwest::Client::builder().timeout(timeout);
    builder()
        .build()
        .or_else(|_| builder().tls_certs_only([]).build())
        .map_err(cause)
}

/// What went wrong with a request, down to its first cause.
fn cause(error: reqwest::Error) -> String {
    format!("{:#}", anyhow::Error::new(error))
}

/// `GET {probe}` with the 400 ms budget; any failure is the cause string.
fn probe_tags(probe: &str) -> Result<serde_json::Value, String> {
    let rt = runtime().ok_or_else(|| "agent runtime unavailable".to_string())?;
    rt.block_on(async move {
        let resp = http_client(std::time::Duration::from_millis(400))?
            .get(probe)
            .send()
            .await
            .map_err(|e| format!("no LLM reachable at {probe}: {}", cause(e)))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("{probe}: status code {status}"));
        }
        resp.json::<serde_json::Value>()
            .await
            .map_err(|e| format!("bad ollama response from {probe}: {}", cause(e)))
    })
}

/// `/api/tags` entries carry the tag (`"qwen3:14b"`); an untagged model
/// name means `<model>:latest` to Ollama.
pub(super) fn model_pulled(models: &[serde_json::Value], model: &str) -> bool {
    models
        .iter()
        .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
        .any(|n| n == model || n == format!("{model}:latest"))
}

/// One-shot current-thread runtime — same pattern as the update check's
/// detached thread: the CLI is sync, each call owns its runtime.
fn runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
}

/// Classic ReAct prompt: tools contract + strict line format.
fn system_prompt(question: &str, max: MaxIterations) -> String {
    format!(
        "You are a VelesDB agent. Answer the question using ONLY these tools.\n\
         Tools:\n{}\n\n\
         Format each reply EXACTLY as one of:\n\
         Thought: <why>\nAction: <tool>(<args>)\n\
         or\n\
         Final Answer: <answer>\n\n\
         Rules: max {} rounds; never invent data; cite the observations.\n\n\
         Question: {}",
        tools::TOOL_DOCS,
        max,
        question
    )
}

/// Run the bounded Reason→Act loop against `backend`. `Err` means the
/// transport failed mid-loop (404, reset, timeout) — the caller then
/// falls back to the offline router rather than reporting an error.
pub fn run_loop(
    db: &Database,
    question: &str,
    b: &Backend,
    max: MaxIterations,
) -> Result<AgentReport, String> {
    let mut transcript = String::new();
    let mut iterations = Vec::new();
    let mut sources = Vec::new();
    for n in 1..=max.get() {
        let step = match step(b, &system_prompt(question, max), &transcript) {
            Ok(s) => s,
            Err(e) => {
                let remedy = if e.contains("404") {
                    format!(
                        " — model '{}' not pulled? try `ollama pull {}`",
                        b.model, b.model
                    )
                } else {
                    String::new()
                };
                return Err(format!("{e}{remedy}"));
            }
        };
        if let Some(ans) = parse_final(&step) {
            return Ok(finish(iterations, ans, sources, b));
        }
        let (thought, action) = parse_action(&step);
        let (name, args) = split_call(&action);
        let obs = tools::call(db, name, args).unwrap_or_else(|o| o);
        let call_str = format!("{name}({args})");
        sources.push(call_str.clone());
        transcript.push_str(&format!(
            "Thought: {thought}\nAction: {call_str}\nObservation: {obs}\n"
        ));
        iterations.push(Iteration {
            n,
            thought,
            action: call_str,
            observation: obs,
        });
    }
    Ok(finish(
        iterations,
        format!("no final answer within {max} iterations"),
        sources,
        b,
    ))
}

/// One LLM round-trip: prompt + transcript → model text (60 s budget).
fn step(b: &Backend, system: &str, transcript: &str) -> Result<String, String> {
    let body = serde_json::json!({
        "model": b.model,
        "prompt": format!("{system}\n\n{transcript}"),
        "stream": false,
        "options": {"temperature": 0.0, "num_predict": 512},
    });
    let url = format!("{}/api/generate", b.url);
    let rt = runtime().ok_or_else(|| "agent runtime unavailable".to_string())?;
    rt.block_on(async move {
        let resp = http_client(std::time::Duration::from_secs(60))?
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("{url}: {}", cause(e)))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("{url}: status code {status}"));
        }
        let v: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("bad ollama response: {}", cause(e)))?;
        v.get("response")
            .and_then(|r| r.as_str())
            .map(str::to_string)
            .ok_or_else(|| "ollama response had no 'response' field".to_string())
    })
}

fn parse_final(step: &str) -> Option<String> {
    step.lines()
        .find(|l| l.starts_with("Final Answer:"))
        .map(|l| l.trim_start_matches("Final Answer:").trim().to_string())
}

fn parse_action(step: &str) -> (String, String) {
    let thought = step
        .lines()
        .find(|l| l.starts_with("Thought:"))
        .map_or_else(|| "…".to_string(), |l| l[8..].trim().to_string());
    let action = step
        .lines()
        .find(|l| l.starts_with("Action:"))
        .map_or_else(|| step.trim().to_string(), |l| l[7..].trim().to_string());
    (thought, action)
}

/// `name(args)` → ("name", "args"); bare `name` → ("name", "").
fn split_call(action: &str) -> (&str, &str) {
    let action = action.trim();
    match action.find('(') {
        Some(p) => (
            action[..p].trim(),
            action[p + 1..].trim_end_matches(')').trim(),
        ),
        None => (action, ""),
    }
}

fn finish(
    iterations: Vec<Iteration>,
    answer: String,
    mut sources: Vec<String>,
    b: &Backend,
) -> AgentReport {
    sources.sort();
    sources.dedup();
    AgentReport {
        answer,
        backend: format!("ollama({}@{})", b.model, b.url),
        fallback: None,
        iterations,
        sources,
    }
}
