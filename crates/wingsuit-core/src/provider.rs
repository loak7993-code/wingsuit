//! Model providers. Frames are encoded to JPEG or PNG and sent inline as
//! base64. Any OpenAI-compatible endpoint works (OpenAI, OpenRouter, LM Studio,
//! llama.cpp, vLLM), plus Anthropic, Gemini and Ollama's own API.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::frame::{Frame, ImageFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    #[default]
    User,
    Assistant,
}

impl Role {
    fn wire(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContentPart {
    Text(String),
    Image { mime: String, data: Arc<Vec<u8>> },
}

impl ContentPart {
    pub fn image(mime: &str, data: Vec<u8>) -> Self {
        ContentPart::Image {
            mime: mime.to_string(),
            data: Arc::new(data),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: Vec<ContentPart>,
}

impl ChatMessage {
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: vec![ContentPart::Text(text.into())],
        }
    }

    pub fn text_only(&self) -> String {
        self.content
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn has_image(&self) -> bool {
        self.content
            .iter()
            .any(|p| matches!(p, ContentPart::Image { .. }))
    }

    /// Replaces images with a note. Returns how many were dropped.
    pub fn drop_images(&mut self) -> usize {
        let mut n = 0;
        for part in &mut self.content {
            if matches!(part, ContentPart::Image { .. }) {
                *part = ContentPart::Text("[earlier screenshot omitted]".into());
                n += 1;
            }
        }
        n
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    /// Rough guess from character counts, for endpoints that report no usage.
    pub fn estimate(input_chars: usize, output_chars: usize) -> Usage {
        Usage {
            input_tokens: (input_chars / 4) as u64,
            output_tokens: (output_chars / 4) as u64,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatResponse {
    pub text: String,
    pub usage: Usage,
    pub latency: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("the model endpoint answered HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("could not reach the model endpoint: {0}")]
    Network(String),
    #[error("the model endpoint returned something unexpected: {0}")]
    Protocol(String),
    #[error("the provider is not configured: {0}")]
    NotConfigured(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
}

impl Pricing {
    pub fn cost(&self, usage: &Usage) -> f64 {
        (usage.input_tokens as f64 * self.input_per_mtok
            + usage.output_tokens as f64 * self.output_per_mtok)
            / 1_000_000.0
    }
}

#[async_trait]
pub trait ChatProvider: Send + Sync {
    /// Kind and model, for logs: "openai:gpt-5.4-mini".
    fn name(&self) -> &str;
    fn kind(&self) -> &'static str;
    /// Base URL when frames leave the machine over the network.
    fn endpoint(&self) -> Option<&str>;
    fn pricing(&self) -> Option<Pricing>;
    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError>;
}

/// True when an endpoint stays on this machine. Only a loopback address or a
/// name under "localhost" counts; anything that does not parse counts as
/// leaving the machine.
pub fn is_local_endpoint(endpoint: &str) -> bool {
    let Some(host) = host_of(endpoint) else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Host part of a URL, without scheme, port or path, in the lower case a URL
/// normalizes it to. Parsed as a URL (with "https" assumed when the scheme is
/// missing), so a backslash or an "@" in the string cannot make one host look
/// like another.
pub fn host_of(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    url::Url::parse(&with_scheme)
        .ok()?
        .host_str()
        .map(|h| h.trim_matches(['[', ']']).to_string())
}

/// Encodes a frame and wraps it as an image part.
pub fn frame_to_part(
    frame: &Frame,
    format: ImageFormat,
    quality: u8,
) -> Result<ContentPart, String> {
    let bytes = frame.encode(format, quality)?;
    let mime = match format {
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Png => "image/png",
    };
    Ok(ContentPart::image(mime, bytes))
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Settings shared by the HTTP providers.
#[derive(Debug, Clone)]
pub struct HttpOptions {
    pub timeout: Duration,
    /// Request field for the output limit: "max_tokens" or "max_completion_tokens".
    pub max_tokens_field: String,
    pub send_temperature: bool,
    /// Ask for a JSON-only reply through the API's JSON mode.
    pub json_mode: bool,
    /// Extra top-level request fields for vendor knobs, merged into every request body.
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
    pub pricing: Option<Pricing>,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(180),
            max_tokens_field: "max_tokens".into(),
            send_temperature: true,
            json_mode: false,
            extra_body: None,
            pricing: None,
        }
    }
}

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    // The host was checked against the policy before the first request. A
    // provider may move us around its own host, but never to another one.
    let redirect = reqwest::redirect::Policy::custom(|attempt| {
        let stays = attempt
            .previous()
            .last()
            .and_then(|previous| url::Url::parse(previous.as_str()).ok())
            .is_some_and(|from| {
                let to = attempt.url();
                from.host_str() == to.host_str()
                    && !(from.scheme() == "https" && to.scheme() == "http")
            });
        if stays && attempt.previous().len() < 5 {
            attempt.follow()
        } else {
            attempt.error(std::io::Error::other(
                "wingsuit refuses a redirect to another host",
            ))
        }
    });
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(redirect)
        .user_agent(concat!("wingsuit/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("could not build HTTP client: {e}"))
}

async fn send_json(request: reqwest::RequestBuilder) -> Result<Value, ProviderError> {
    let response = request
        .send()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;
    if !status.is_success() {
        let trimmed: String = body.chars().take(600).collect();
        return Err(ProviderError::Http {
            status: status.as_u16(),
            body: trimmed,
        });
    }
    serde_json::from_str(&body)
        .map_err(|e| ProviderError::Protocol(format!("body is not JSON ({e})")))
}

fn usage_from(v: &Value) -> Usage {
    let u = &v["usage"];
    let pick = |keys: &[&str]| keys.iter().find_map(|k| u[k].as_u64()).unwrap_or(0);
    Usage {
        input_tokens: pick(&["prompt_tokens", "input_tokens"]),
        output_tokens: pick(&["completion_tokens", "output_tokens"]),
    }
}

/// Any endpoint that speaks 'POST {base}/chat/completions'.
pub struct OpenAiCompat {
    name: String,
    base_url: String,
    api_key: Option<String>,
    model: String,
    http: reqwest::Client,
    opts: HttpOptions,
}

impl OpenAiCompat {
    pub fn new(
        base_url: &str,
        api_key: Option<String>,
        model: &str,
        opts: HttpOptions,
    ) -> Result<Self, String> {
        if base_url.trim().is_empty() {
            return Err("base_url is empty".into());
        }
        let kind = "openai";
        Ok(Self {
            name: format!("{kind}:{model}"),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model: model.to_string(),
            http: client(opts.timeout)?,
            opts,
        })
    }

    fn body(&self, req: &ChatRequest) -> Value {
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let with_images = m.role == Role::User && m.has_image();
                let content = if with_images {
                    Value::Array(
                        m.content
                            .iter()
                            .map(|p| match p {
                                ContentPart::Text(t) => json!({"type": "text", "text": t}),
                                ContentPart::Image { mime, data } => json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{}", b64(data))}}),
                            })
                            .collect(),
                    )
                } else {
                    Value::String(m.text_only())
                };
                json!({"role": m.role.wire(), "content": content})
            })
            .collect();
        let mut body = json!({"model": self.model, "messages": messages});
        if let Some(t) = req.max_tokens {
            body[&self.opts.max_tokens_field] = t.into();
        }
        if self.opts.send_temperature
            && let Some(t) = req.temperature
        {
            body["temperature"] = t.into();
        }
        if self.opts.json_mode {
            body["response_format"] = json!({"type": "json_object"});
        }
        if let (Some(extra), Some(map)) = (&self.opts.extra_body, body.as_object_mut()) {
            for (key, value) in extra {
                map.insert(key.clone(), value.clone());
            }
        }
        body
    }
}

#[async_trait]
impl ChatProvider for OpenAiCompat {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "openai"
    }

    fn endpoint(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    fn pricing(&self) -> Option<Pricing> {
        self.opts.pricing
    }

    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let url = format!("{}/chat/completions", self.base_url);
        let started = Instant::now();
        let mut request = self.http.post(&url).json(&self.body(req));
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let v = send_json(request).await?;
        let message = &v["choices"][0]["message"];
        let text = match &message["content"] {
            Value::String(s) if !s.trim().is_empty() => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            // Reasoning models put their chain of thought in a separate field; use it only if the answer is empty.
            Value::String(_) => match message["reasoning_content"].as_str() {
                Some(r) if !r.trim().is_empty() => r.to_string(),
                _ => {
                    let finished = v["choices"][0]["finish_reason"]
                        .as_str()
                        .unwrap_or("unknown");
                    return Err(ProviderError::Protocol(format!(
                        "the model returned no answer (finish reason {finished}); raise provider.max_tokens or switch thinking off through provider.extra_body"
                    )));
                }
            },
            other => {
                return Err(ProviderError::Protocol(format!(
                    "no message content in reply: {other}"
                )));
            }
        };
        Ok(ChatResponse {
            text,
            usage: usage_from(&v),
            latency: started.elapsed(),
        })
    }
}

/// Anthropic Messages API.
pub struct Anthropic {
    name: String,
    base_url: String,
    api_key: String,
    model: String,
    http: reqwest::Client,
    opts: HttpOptions,
}

impl Anthropic {
    pub fn new(
        base_url: &str,
        api_key: String,
        model: &str,
        opts: HttpOptions,
    ) -> Result<Self, String> {
        Ok(Self {
            name: format!("anthropic:{model}"),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model: model.to_string(),
            http: client(opts.timeout)?,
            opts,
        })
    }
}

#[async_trait]
impl ChatProvider for Anthropic {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "anthropic"
    }

    fn endpoint(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    fn pricing(&self) -> Option<Pricing> {
        self.opts.pricing
    }

    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let url = format!("{}/v1/messages", self.base_url);
        let started = Instant::now();
        let system: Vec<String> = req
            .messages
            .iter()
            .filter(|m| m.role == Role::System)
            .map(|m| m.text_only())
            .collect();
        let mut messages: Vec<Value> = Vec::new();
        for m in req.messages.iter().filter(|m| m.role != Role::System) {
            let with_images = m.has_image();
            let content = if with_images {
                Value::Array(
                    m.content
                        .iter()
                        .map(|p| match p {
                            ContentPart::Text(t) => json!({"type": "text", "text": t}),
                            ContentPart::Image { mime, data } => json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": b64(data)}}),
                        })
                        .collect(),
                )
            } else {
                Value::String(m.text_only())
            };
            messages.push(json!({"role": m.role.wire(), "content": content}));
        }
        let mut body = json!({
            "model": self.model,
            "max_tokens": req.max_tokens.unwrap_or(1024),
            "messages": messages,
        });
        if !system.is_empty() {
            body["system"] = system.join("\n\n").into();
        }
        if self.opts.send_temperature
            && let Some(t) = req.temperature
        {
            body["temperature"] = t.into();
        }
        let v = send_json(
            self.http
                .post(&url)
                .header("x-api-key", &self.api_key)
                .header("anthropic-version", "2023-06-01")
                .json(&body),
        )
        .await?;
        let text = v["content"]
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter(|p| p["type"] == "text")
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Protocol("no text content in reply".into()))?;
        let usage = Usage {
            input_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
            output_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
        };
        Ok(ChatResponse {
            text,
            usage,
            latency: started.elapsed(),
        })
    }
}

/// Google Gemini 'generateContent'.
pub struct Gemini {
    name: String,
    base_url: String,
    api_key: String,
    model: String,
    http: reqwest::Client,
    opts: HttpOptions,
}

impl Gemini {
    pub fn new(
        base_url: &str,
        api_key: String,
        model: &str,
        opts: HttpOptions,
    ) -> Result<Self, String> {
        Ok(Self {
            name: format!("gemini:{model}"),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model: model.to_string(),
            http: client(opts.timeout)?,
            opts,
        })
    }
}

#[async_trait]
impl ChatProvider for Gemini {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "gemini"
    }

    fn endpoint(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    fn pricing(&self) -> Option<Pricing> {
        self.opts.pricing
    }

    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let url = format!("{}/models/{}:generateContent", self.base_url, self.model);
        let started = Instant::now();
        let system: Vec<Value> = req
            .messages
            .iter()
            .filter(|m| m.role == Role::System)
            .map(|m| json!({"text": m.text_only()}))
            .collect();
        let contents: Vec<Value> = req
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .map(|m| {
                let parts: Vec<Value> = m
                    .content
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text(t) => json!({"text": t}),
                        ContentPart::Image { mime, data } => json!({"inlineData": {"mimeType": mime, "data": b64(data)}}),
                    })
                    .collect();
                json!({"role": if m.role == Role::Assistant { "model" } else { "user" }, "parts": parts})
            })
            .collect();
        let mut body = json!({"contents": contents});
        if !system.is_empty() {
            body["systemInstruction"] = json!({"parts": system});
        }
        let mut config = json!({});
        if let Some(t) = req.max_tokens {
            config["maxOutputTokens"] = t.into();
        }
        if self.opts.send_temperature
            && let Some(t) = req.temperature
        {
            config["temperature"] = t.into();
        }
        if self.opts.json_mode {
            config["responseMimeType"] = "application/json".into();
        }
        body["generationConfig"] = config;
        let v = send_json(
            self.http
                .post(&url)
                .header("x-goog-api-key", &self.api_key)
                .json(&body),
        )
        .await?;
        let text = v["candidates"][0]["content"]["parts"]
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ProviderError::Protocol(format!(
                    "no text in reply (finish reason: {})",
                    v["candidates"][0]["finishReason"]
                ))
            })?;
        let um = &v["usageMetadata"];
        let usage = Usage {
            input_tokens: um["promptTokenCount"].as_u64().unwrap_or(0),
            output_tokens: um["candidatesTokenCount"].as_u64().unwrap_or(0),
        };
        Ok(ChatResponse {
            text,
            usage,
            latency: started.elapsed(),
        })
    }
}

/// Ollama's native '/api/chat', which reports token usage and keeps models warm.
pub struct Ollama {
    name: String,
    base_url: String,
    model: String,
    keep_alive: String,
    http: reqwest::Client,
    opts: HttpOptions,
}

impl Ollama {
    pub fn new(base_url: &str, model: &str, opts: HttpOptions) -> Result<Self, String> {
        Ok(Self {
            name: format!("ollama:{model}"),
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            keep_alive: "30m".into(),
            http: client(opts.timeout)?,
            opts,
        })
    }
}

#[async_trait]
impl ChatProvider for Ollama {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "ollama"
    }

    fn endpoint(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    fn pricing(&self) -> Option<Pricing> {
        self.opts.pricing
    }

    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let url = format!("{}/api/chat", self.base_url);
        let started = Instant::now();
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let images: Vec<String> = m
                    .content
                    .iter()
                    .filter_map(|p| match p {
                        ContentPart::Image { data, .. } => Some(b64(data)),
                        _ => None,
                    })
                    .collect();
                let mut v = json!({"role": m.role.wire(), "content": m.text_only()});
                if !images.is_empty() {
                    v["images"] = json!(images);
                }
                v
            })
            .collect();
        let mut options = json!({});
        if let Some(t) = req.max_tokens {
            options["num_predict"] = t.into();
        }
        if self.opts.send_temperature
            && let Some(t) = req.temperature
        {
            options["temperature"] = t.into();
        }
        if self.opts.json_mode {
            options["format"] = "json".into();
        }
        let body = json!({"model": self.model, "messages": messages, "stream": false, "options": options, "keep_alive": self.keep_alive});
        let v = send_json(self.http.post(&url).json(&body)).await?;
        let text = v["message"]["content"]
            .as_str()
            .ok_or_else(|| ProviderError::Protocol("no message content in reply".into()))?
            .to_string();
        let usage = Usage {
            input_tokens: v["prompt_eval_count"].as_u64().unwrap_or(0),
            output_tokens: v["eval_count"].as_u64().unwrap_or(0),
        };
        Ok(ChatResponse {
            text,
            usage,
            latency: started.elapsed(),
        })
    }
}

/// Canned replies for tests and the offline demo. Records every request it saw.
pub struct ScriptedProvider {
    name: String,
    replies: Mutex<VecDeque<String>>,
    requests: Mutex<Vec<ChatRequest>>,
    latency: Duration,
}

impl ScriptedProvider {
    pub fn new<S: Into<String>>(replies: impl IntoIterator<Item = S>) -> Self {
        let replies: Vec<String> = replies.into_iter().map(Into::into).collect();
        Self {
            name: format!("scripted:{}-replies", replies.len()),
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
            latency: Duration::from_millis(2),
        }
    }

    /// Artificial delay per reply, to test what happens while a model thinks.
    pub fn with_latency(mut self, latency: Duration) -> Self {
        self.latency = latency;
        self
    }

    pub fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// How many image parts the n-th recorded request carried.
    pub fn images_in(&self, index: usize) -> usize {
        self.requests()
            .get(index)
            .map(|r| {
                r.messages
                    .iter()
                    .map(|m| {
                        m.content
                            .iter()
                            .filter(|p| matches!(p, ContentPart::Image { .. }))
                            .count()
                    })
                    .sum()
            })
            .unwrap_or(0)
    }

    pub fn remaining(&self) -> usize {
        self.replies.lock().map(|r| r.len()).unwrap_or(0)
    }
}

#[async_trait]
impl ChatProvider for ScriptedProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        "scripted"
    }

    fn endpoint(&self) -> Option<&str> {
        None
    }

    fn pricing(&self) -> Option<Pricing> {
        None
    }

    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let text = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(req.clone());
            let mut replies = self.replies.lock().unwrap();
            replies.pop_front().ok_or_else(|| {
                ProviderError::NotConfigured("the scripted provider ran out of replies".into())
            })?
        };
        let input_chars: usize = req.messages.iter().map(|m| m.text_only().len()).sum();
        tokio::time::sleep(self.latency).await;
        Ok(ChatResponse {
            usage: Usage::estimate(input_chars, text.len()),
            text,
            latency: self.latency,
        })
    }
}

/// A provider that always answers with an error, for testing failure paths.
pub struct FailingProvider {
    pub message: String,
}

#[async_trait]
impl ChatProvider for FailingProvider {
    fn name(&self) -> &str {
        "failing"
    }

    fn kind(&self) -> &'static str {
        "failing"
    }

    fn endpoint(&self) -> Option<&str> {
        None
    }

    fn pricing(&self) -> Option<Pricing> {
        None
    }

    async fn chat(&self, _req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        Err(ProviderError::Network(self.message.clone()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hosts_are_parsed_and_only_loopback_is_local() {
        assert_eq!(
            host_of("https://api.openai.com/v1").as_deref(),
            Some("api.openai.com")
        );
        assert_eq!(host_of("localhost:11434/v1").as_deref(), Some("localhost"));
        assert_eq!(host_of("http://[::1]:8080/v1").as_deref(), Some("::1"));
        assert_eq!(host_of(""), None);
        assert!(is_local_endpoint("http://127.0.0.1:1234/v1"));
        assert!(is_local_endpoint("http://127.8.8.8:1234/v1"));
        assert!(is_local_endpoint("http://[::1]:8080/v1"));
        assert!(is_local_endpoint("localhost:11434"));
        // A name that starts with "127." is still some other machine.
        assert!(!is_local_endpoint("https://127.example.com/v1"));
        // A backslash cannot hide the real host behind a loopback address.
        assert!(!is_local_endpoint("http://example.com\\@127.0.0.1/v1"));
        // Not a URL: it does not get to count as local.
        assert!(!is_local_endpoint("not a url"));
        assert!(!is_local_endpoint(""));
    }

    use super::*;

    #[test]
    fn openai_body_carries_images_and_limits() {
        let p = OpenAiCompat::new(
            "https://api.example.com/v1/",
            Some("k".into()),
            "m",
            HttpOptions::default(),
        )
        .unwrap();
        let mut msg = ChatMessage::text(Role::User, "look");
        msg.content
            .push(ContentPart::image("image/png", vec![1, 2, 3]));
        let req = ChatRequest {
            messages: vec![ChatMessage::text(Role::System, "s"), msg],
            max_tokens: Some(77),
            temperature: Some(0.1),
        };
        let body = p.body(&req);
        assert_eq!(body["model"], "m");
        assert_eq!(body["max_tokens"], 77);
        assert_eq!(body["messages"][0]["content"], "s");
        let url = body["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with("data:image/png;base64,AQID"), "{url}");
        assert_eq!(p.name(), "openai:m");
        assert_eq!(
            host_of("https://api.example.com/v1").as_deref(),
            Some("api.example.com")
        );
    }

    #[test]
    fn local_endpoints_are_recognised() {
        assert!(is_local_endpoint("http://localhost:11434"));
        assert!(is_local_endpoint("http://127.0.0.1:8080/v1"));
        assert!(is_local_endpoint("http://[::1]:1234"));
        assert!(!is_local_endpoint("https://openrouter.ai/api/v1"));
        assert_eq!(host_of("http://[::1]:1234/x").as_deref(), Some("::1"));
        assert_eq!(
            host_of("http://user:pw@Host.example:8443/a").as_deref(),
            Some("host.example")
        );
        assert_eq!(host_of("localhost:1234").as_deref(), Some("localhost"));
    }

    #[tokio::test]
    async fn scripted_provider_records_and_runs_out() {
        let p = ScriptedProvider::new(["one", "two"]);
        let mut msg = ChatMessage::text(Role::User, "hi");
        msg.content.push(ContentPart::image("image/jpeg", vec![9]));
        let r = p
            .chat(&ChatRequest {
                messages: vec![msg],
                max_tokens: None,
                temperature: None,
            })
            .await
            .unwrap();
        assert_eq!(r.text, "one");
        assert_eq!(p.images_in(0), 1);
        assert_eq!(p.images_in(1), 0);
        assert_eq!(p.remaining(), 1);
    }

    #[test]
    fn cost_needs_prices() {
        let p = Pricing {
            input_per_mtok: 2.0,
            output_per_mtok: 8.0,
        };
        assert!(
            (p.cost(&Usage {
                input_tokens: 500_000,
                output_tokens: 125_000
            }) - 2.0)
                .abs()
                < 1e-9
        );
    }
}
