//! LLM provider abstraction and the DeepSeek client: chat and agentic
//! tool-calling completions, SSE streaming, and a typed provider-error taxonomy.

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fmt::{Display, Formatter};
use std::io::{BufRead, BufReader};
use std::thread;
use std::time::Duration;

use raptor_core::{is_safe_hyphen_name, is_safe_model_id};
use serde::{Deserialize, Serialize};

/// Fail fast when a connection cannot be established.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Client-wide timeout. In reqwest's blocking client it bounds the wait for
/// response headers and each individual body read, not the whole body, so a
/// streamed response may run as long as chunks (or DeepSeek's `: keep-alive`
/// comments) keep arriving. It is the full ceiling for the small model-list
/// and balance calls.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
/// Ceiling for one non-streamed generation, whose body arrives in one piece
/// only when the model has finished: long max-effort turns need far more
/// than [`REQUEST_TIMEOUT`].
const NON_STREAMING_GENERATION_TIMEOUT: Duration = Duration::from_secs(3600);
/// Total attempts (initial try + retries) for transport failures and 5xx.
const MAX_ATTEMPTS: u32 = 3;
/// Total attempts for 429 (rate or concurrency limit) and 503 (overloaded):
/// those clear only as other generations finish, so they get more patience.
const MAX_ATTEMPTS_WHEN_BUSY: u32 = 5;
/// Base delay for exponential backoff between retries.
const RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
/// Upper bound on a computed backoff wait.
const RETRY_MAX_DELAY: Duration = Duration::from_secs(60);
/// Longest server `Retry-After` that is honoured as given.
const RETRY_AFTER_CEILING: Duration = Duration::from_secs(120);

pub const CRATE_PURPOSE: &str = "Provider integration boundaries for RaptorCode.";
pub const DEEPSEEK_API_KEY_ENV: &str = "DEEPSEEK_API_KEY";
pub const DEEPSEEK_API_KEY_URL: &str = "https://platform.deepseek.com/api_keys";
pub const DEEPSEEK_CHAT_COMPLETIONS_ENDPOINT: &str = "https://api.deepseek.com/chat/completions";
/// DeepSeek V4 Pro (`DeepSeek-V4-Pro-0813` on the API): the default model.
pub const DEEPSEEK_PRO_MODEL: &str = "deepseek-v4-pro";
/// DeepSeek V4.1 Flash (`DeepSeek-V4.1-Flash-1017` on the API). DeepSeek renamed
/// the Flash model to `deepseek-flash` with the V4.1 release on 2026-09-10.
pub const DEEPSEEK_FLASH_MODEL: &str = "deepseek-flash";
pub const DEEPSEEK_DEFAULT_MODEL: &str = DEEPSEEK_PRO_MODEL;
pub const DEEPSEEK_MODELS_ENDPOINT: &str = "https://api.deepseek.com/models";
pub const DEEPSEEK_USER_BALANCE_ENDPOINT: &str = "https://api.deepseek.com/user/balance";
/// Where DeepSeek users add funds; quoted when the API answers HTTP 402.
pub const DEEPSEEK_TOP_UP_URL: &str = "https://platform.deepseek.com/top_up";
/// Context window of both current DeepSeek models (input plus output), 1M tokens.
pub const DEEPSEEK_CONTEXT_WINDOW_TOKENS: u32 = 1_048_576;
/// Largest `max_tokens` value the DeepSeek API accepts (384K).
pub const DEEPSEEK_MAX_OUTPUT_TOKENS: u32 = 393_216;
/// `max_tokens` sent with every generation. The API defaults are 8K without
/// thinking and 64K at `high` effort (reasoning included), which can cut a
/// large `write_file` call off mid-arguments; 128K matches the `max`-effort
/// default and leaves room for the context guard, which compacts well before
/// prompt plus output could pass the 1M window. Output is billed as generated,
/// so a larger budget costs nothing by itself.
const DEFAULT_MAX_TOKENS: u32 = 131_072;

/// Retired or renamed DeepSeek model names, mapped to the model the API serves
/// for them today. `deepseek-v4-flash` and `deepseek-v4-flash-vision-exp` still
/// work on the API but are routed to V4.1 Flash; `deepseek-chat` and
/// `deepseek-reasoner` were discontinued on 2026-07-24.
const DEEPSEEK_LEGACY_MODEL_ALIASES: &[(&str, &str)] = &[
    ("deepseek-v4-flash", DEEPSEEK_FLASH_MODEL),
    ("deepseek-v4-flash-vision-exp", DEEPSEEK_FLASH_MODEL),
    ("deepseek-chat", DEEPSEEK_FLASH_MODEL),
    ("deepseek-reasoner", DEEPSEEK_FLASH_MODEL),
];

/// Returns the current API name for a DeepSeek model id: legacy names map to
/// the model DeepSeek serves for them, and anything else is returned trimmed
/// and unchanged, so a model DeepSeek adds later keeps working without a
/// RaptorCode release.
pub fn canonical_deepseek_model_id(model_id: &str) -> &str {
    let trimmed = model_id.trim();
    DEEPSEEK_LEGACY_MODEL_ALIASES
        .iter()
        .find(|(legacy, _)| legacy.eq_ignore_ascii_case(trimmed))
        .map(|(_, current)| *current)
        .unwrap_or(trimmed)
}

/// Human-readable name for a DeepSeek model id, e.g. `DeepSeek V4 Pro`.
pub fn deepseek_model_display_name(model_id: &str) -> Option<&'static str> {
    match canonical_deepseek_model_id(model_id) {
        DEEPSEEK_PRO_MODEL => Some("DeepSeek V4 Pro"),
        DEEPSEEK_FLASH_MODEL => Some("DeepSeek V4.1 Flash"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProviderId(String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCapabilities {
    pub chat_completion: bool,
    pub local_execution: bool,
    pub network_required: bool,
    pub streaming: bool,
    pub system_prompt: bool,
    pub tool_calls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionMessage {
    pub role: CompletionMessageRole,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionMessageRole {
    Assistant,
    System,
    Tool,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionRequest {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub messages: Vec<CompletionMessage>,
    pub options: DeepSeekRequestOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResponse {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub content: String,
    pub finish_reason: Option<String>,
    pub reasoning_content: Option<String>,
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionStreamDelta {
    pub content: Option<String>,
    pub finish_reason: Option<String>,
    pub reasoning_content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenUsage {
    pub completion_tokens: Option<u32>,
    pub prompt_tokens: Option<u32>,
    pub prompt_cache_hit_tokens: Option<u32>,
    pub prompt_cache_miss_tokens: Option<u32>,
    pub total_tokens: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepSeekThinkingMode {
    Enabled,
    Disabled,
}

/// Thinking effort levels the DeepSeek V4 models accept (`reasoning_effort`).
/// DeepSeek recommends `low` for simple tasks, `high` (the API default) for
/// everyday agent work and `max` for the hardest problems.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepSeekReasoningEffort {
    Low,
    High,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepSeekResponseFormat {
    Text,
    JsonObject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekRequestOptions {
    pub reasoning_effort: DeepSeekReasoningEffort,
    pub response_format: DeepSeekResponseFormat,
    pub thinking_mode: DeepSeekThinkingMode,
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDefinition {
    id: ProviderId,
    display_name: String,
    default_model: Option<ModelId>,
    models: Vec<ModelId>,
    capabilities: ProviderCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConfiguration {
    pub enabled: bool,
    pub provider_id: ProviderId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSummary {
    pub capabilities: ProviderCapabilities,
    pub configured: bool,
    pub default_model: Option<ModelId>,
    pub display_name: String,
    pub enabled: bool,
    pub provider_id: ProviderId,
    pub registered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCatalog {
    providers: Vec<ProviderDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    AuthenticationFailed(String),
    ExecutionDisabled(String),
    HttpStatus {
        detail: String,
        status: u16,
    },
    HttpTransport(String),
    InvalidModelId(String),
    InvalidProviderId(String),
    MalformedResponse(String),
    MissingApiKey,
    RateLimited(String),
    /// HTTP 402: the DeepSeek account has run out of balance.
    InsufficientBalance(String),
    /// A stream ended without `[DONE]` or a finish reason: the connection
    /// dropped or the server closed it mid-generation.
    StreamInterrupted(String),
    /// DeepSeek answered HTTP 200 but reported an error in the body or in a
    /// stream chunk instead of a completion.
    GenerationFailed(String),
    /// DeepSeek stopped the generation on its side (`insufficient_system_resource`
    /// or `aborted`) more times in a row than the agent loop retries.
    GenerationInterrupted(String),
}

impl ProviderError {
    /// Failures that say nothing about the request itself (network trouble,
    /// rate limits, overload, a dropped stream, a server-side error), so the
    /// same request is worth sending again after a pause. Authentication,
    /// balance and request-shape errors are not.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::HttpTransport(_)
            | Self::RateLimited(_)
            | Self::StreamInterrupted(_)
            | Self::GenerationFailed(_) => true,
            Self::HttpStatus { status, .. } => matches!(status, 500 | 502 | 503 | 504),
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub struct AgentMessage {
    pub role: AgentMessageRole,
    pub content: Option<String>,
    pub reasoning_content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub tool_call_id: Option<String>,
}

/// Role of one message in an agent (tool-calling) conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMessageRole {
    Assistant,
    System,
    Tool,
    User,
}

impl AgentMessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Tool => "tool",
            Self::User => "user",
        }
    }
}

impl AgentMessage {
    fn plain(role: AgentMessageRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::plain(AgentMessageRole::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::plain(AgentMessageRole::User, content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::plain(AgentMessageRole::Assistant, content)
    }

    /// The result of one tool call, keyed to the call id the model issued.
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: AgentMessageRole::Tool,
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum AgentStepResult {
    Text(String),
    ToolCalls(Vec<ToolCall>),
}

#[derive(Debug, Clone)]
pub struct AgentStep {
    pub assistant_message: AgentMessage,
    pub result: AgentStepResult,
    pub usage: Option<TokenUsage>,
    /// Why the model stopped: `stop`, `tool_calls`, `length` (output budget
    /// exhausted, so text or tool arguments may be cut off), `content_filter`,
    /// `insufficient_system_resource` or `aborted` (interrupted server-side).
    pub finish_reason: Option<String>,
}

impl AgentStep {
    /// The output budget ran out mid-response.
    pub fn hit_output_limit(&self) -> bool {
        self.finish_reason.as_deref() == Some("length")
    }

    /// DeepSeek interrupted generation on its side; the step is worth retrying.
    pub fn interrupted_by_server(&self) -> bool {
        matches!(
            self.finish_reason.as_deref(),
            Some("insufficient_system_resource" | "aborted")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeepSeekChatRequest {
    pub model: String,
    pub messages: Vec<DeepSeekChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    pub reasoning_effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<DeepSeekResponseFormatRequest>,
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<DeepSeekStreamOptionsRequest>,
    pub thinking: DeepSeekThinkingRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepSeekChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeepSeekThinkingRequest {
    #[serde(rename = "type")]
    pub thinking_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeepSeekResponseFormatRequest {
    #[serde(rename = "type")]
    pub format_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeepSeekStreamOptionsRequest {
    pub include_usage: bool,
}

/// An `error` object DeepSeek can return with HTTP 200, in a body or in a
/// stream chunk, instead of a completion.
#[derive(Debug, Deserialize)]
struct DeepSeekErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default, rename = "type")]
    error_type: Option<String>,
}

impl DeepSeekErrorBody {
    fn into_provider_error(self) -> ProviderError {
        let message = self
            .message
            .filter(|message| !message.trim().is_empty())
            .unwrap_or_else(|| "no message".to_owned());
        ProviderError::GenerationFailed(match self.error_type {
            Some(kind) if !kind.trim().is_empty() => format!("{kind}: {message}"),
            _ => message,
        })
    }
}

#[derive(Debug, Deserialize)]
struct DeepSeekChatResponse {
    #[serde(default)]
    error: Option<DeepSeekErrorBody>,
    #[serde(default)]
    choices: Vec<DeepSeekChoice>,
    model: Option<String>,
    usage: Option<DeepSeekUsage>,
}

#[derive(Debug, Deserialize)]
struct DeepSeekChatStreamChunk {
    #[serde(default)]
    error: Option<DeepSeekErrorBody>,
    #[serde(default)]
    choices: Vec<DeepSeekStreamChoice>,
    model: Option<String>,
    usage: Option<DeepSeekUsage>,
}

#[derive(Debug, Deserialize)]
struct DeepSeekStreamChoice {
    delta: DeepSeekStreamDelta,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeepSeekStreamDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeepSeekChoice {
    finish_reason: Option<String>,
    message: DeepSeekResponseMessage,
}

#[derive(Debug, Deserialize)]
struct DeepSeekResponseMessage {
    content: Option<String>,
    reasoning_content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeepSeekUsage {
    completion_tokens: Option<u32>,
    prompt_tokens: Option<u32>,
    prompt_cache_hit_tokens: Option<u32>,
    prompt_cache_miss_tokens: Option<u32>,
    total_tokens: Option<u32>,
}

#[derive(Serialize)]
struct DeepSeekAgentRequest {
    model: String,
    messages: Vec<DeepSeekAgentRequestMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    reasoning_effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<DeepSeekResponseFormatRequest>,
    tools: Vec<DeepSeekAgentToolSpec>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<DeepSeekStreamOptionsRequest>,
    thinking: DeepSeekThinkingRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
}

#[derive(Serialize)]
struct DeepSeekAgentRequestMessage {
    role: String,
    /// `Some(Value::Null)` for an assistant turn that only called tools: the
    /// schema requires `content` on assistant messages (nullable).
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<DeepSeekAgentToolCallSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

#[derive(Serialize)]
struct DeepSeekAgentToolSpec {
    #[serde(rename = "type")]
    tool_type: String,
    function: DeepSeekAgentFunctionSpec,
}

#[derive(Serialize)]
struct DeepSeekAgentFunctionSpec {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

#[derive(Serialize)]
struct DeepSeekAgentToolCallSpec {
    id: String,
    #[serde(rename = "type")]
    tool_type: String,
    function: DeepSeekAgentToolCallFunctionSpec,
}

#[derive(Serialize)]
struct DeepSeekAgentToolCallFunctionSpec {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct DeepSeekAgentResponse {
    #[serde(default)]
    error: Option<DeepSeekErrorBody>,
    #[serde(default)]
    choices: Vec<DeepSeekAgentChoice>,
    usage: Option<DeepSeekUsage>,
}

#[derive(Deserialize)]
struct DeepSeekAgentChoice {
    finish_reason: Option<String>,
    message: DeepSeekAgentResponseMessage,
}

#[derive(Deserialize)]
struct DeepSeekAgentResponseMessage {
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<DeepSeekAgentToolCallResponse>>,
}

#[derive(Deserialize)]
struct DeepSeekAgentToolCallResponse {
    id: String,
    function: DeepSeekAgentToolCallFunctionResponse,
}

#[derive(Deserialize)]
struct DeepSeekAgentToolCallFunctionResponse {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct DeepSeekAgentStreamChunk {
    #[serde(default)]
    error: Option<DeepSeekErrorBody>,
    #[serde(default)]
    choices: Vec<DeepSeekAgentStreamChoice>,
    usage: Option<DeepSeekUsage>,
}

#[derive(Deserialize)]
struct DeepSeekAgentStreamChoice {
    delta: DeepSeekAgentStreamDelta,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct DeepSeekAgentStreamDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<DeepSeekAgentToolCallDelta>>,
}

#[derive(Deserialize)]
struct DeepSeekAgentToolCallDelta {
    index: Option<usize>,
    id: Option<String>,
    function: Option<DeepSeekAgentToolCallFunctionDelta>,
}

#[derive(Deserialize)]
struct DeepSeekAgentToolCallFunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Debug, Default)]
struct ToolCallAccumulator {
    id: Option<String>,
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct DeepSeekModelsListResponse {
    data: Vec<DeepSeekModelEntry>,
}

#[derive(Deserialize)]
struct DeepSeekModelEntry {
    id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekUserBalance {
    pub balance_infos: Vec<DeepSeekBalanceInfo>,
    pub is_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekBalanceInfo {
    pub currency: String,
    pub granted_balance: String,
    pub topped_up_balance: String,
    pub total_balance: String,
}

#[derive(Deserialize)]
struct DeepSeekUserBalanceResponse {
    is_available: bool,
    balance_infos: Vec<DeepSeekBalanceInfoResponse>,
}

#[derive(Deserialize)]
struct DeepSeekBalanceInfoResponse {
    currency: String,
    total_balance: String,
    granted_balance: String,
    topped_up_balance: String,
}

pub struct DeepSeekProvider {
    api_key: String,
    client: reqwest::blocking::Client,
    definition: ProviderDefinition,
    endpoint: String,
}

impl std::fmt::Debug for DeepSeekProvider {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DeepSeekProvider")
            .field("api_key", &"[redacted]")
            .field("definition", &self.definition)
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

/// An LLM backend. The accessor methods describe the provider; the `complete*`
/// methods execute requests. Streaming callbacks are `&mut dyn FnMut` so the
/// trait stays object-safe and callers can hold a `&dyn Provider`.
pub trait Provider {
    fn id(&self) -> &ProviderId;
    fn display_name(&self) -> &str;
    fn capabilities(&self) -> &ProviderCapabilities;
    fn default_model(&self) -> Option<&ModelId>;
    fn models(&self) -> &[ModelId];
    /// One non-streaming chat completion.
    fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, ProviderError>;
    /// One chat completion streamed through `on_delta`; returns the assembled
    /// response once the stream ends.
    fn complete_streaming(
        &self,
        request: CompletionRequest,
        on_delta: &mut dyn FnMut(CompletionStreamDelta),
    ) -> Result<CompletionResponse, ProviderError>;
    /// One tool-calling agent step over the full message history.
    fn complete_agent_step(
        &self,
        model_id: &ModelId,
        messages: &[AgentMessage],
        tools: &[ToolDefinition],
        options: &DeepSeekRequestOptions,
    ) -> Result<AgentStep, ProviderError>;
    /// The streamed form of [`Provider::complete_agent_step`].
    fn complete_agent_step_streaming(
        &self,
        model_id: &ModelId,
        messages: &[AgentMessage],
        tools: &[ToolDefinition],
        options: &DeepSeekRequestOptions,
        on_delta: &mut dyn FnMut(CompletionStreamDelta),
    ) -> Result<AgentStep, ProviderError>;
    /// Model ids the backend currently serves.
    fn list_models(&self) -> Result<Vec<String>, ProviderError>;
}

impl ProviderId {
    pub fn new(value: impl Into<String>) -> Result<Self, ProviderError> {
        let value = value.into();

        if is_safe_hyphen_name(&value) {
            Ok(Self(value))
        } else {
            Err(ProviderError::InvalidProviderId(value))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl ModelId {
    pub fn new(value: impl Into<String>) -> Result<Self, ProviderError> {
        let value = value.into();

        if is_safe_model_id(&value) {
            Ok(Self(value))
        } else {
            Err(ProviderError::InvalidModelId(value))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl ProviderCapabilities {
    pub fn network_chat() -> Self {
        Self {
            chat_completion: true,
            local_execution: false,
            network_required: true,
            streaming: true,
            system_prompt: true,
            tool_calls: true,
        }
    }

    pub fn local_model() -> Self {
        Self {
            chat_completion: true,
            local_execution: true,
            network_required: false,
            streaming: true,
            system_prompt: true,
            tool_calls: false,
        }
    }

    pub fn unavailable() -> Self {
        Self {
            chat_completion: false,
            local_execution: false,
            network_required: false,
            streaming: false,
            system_prompt: false,
            tool_calls: false,
        }
    }

    pub fn labels(&self) -> Vec<&'static str> {
        let mut labels = Vec::new();

        if self.chat_completion {
            labels.push("chat");
        }
        if self.streaming {
            labels.push("streaming");
        }
        if self.system_prompt {
            labels.push("system-prompt");
        }
        if self.tool_calls {
            labels.push("tool-calls");
        }
        if self.local_execution {
            labels.push("local");
        }
        if self.network_required {
            labels.push("network-required");
        }

        labels
    }
}

impl CompletionMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: CompletionMessageRole::System,
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: CompletionMessageRole::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: CompletionMessageRole::Assistant,
            content: content.into(),
        }
    }
}

impl CompletionMessageRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Tool => "tool",
            Self::User => "user",
        }
    }
}

impl CompletionRequest {
    pub fn new(
        provider_id: ProviderId,
        model_id: ModelId,
        messages: Vec<CompletionMessage>,
    ) -> Self {
        Self {
            provider_id,
            model_id,
            messages,
            options: DeepSeekRequestOptions::default(),
        }
    }

    pub fn with_options(mut self, options: DeepSeekRequestOptions) -> Self {
        self.options = options;
        self
    }

    pub fn for_streaming(&self) -> Result<DeepSeekChatRequest, ProviderError> {
        deepseek_chat_request_from_completion_with_stream(self, true)
    }
}

impl DeepSeekThinkingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Enabled => "thinking on",
            Self::Disabled => "thinking off",
        }
    }
}

impl DeepSeekReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "low effort",
            Self::High => "high effort",
            Self::Max => "max effort",
        }
    }

    /// The next level in the `/effort` cycle: low → high → max → low.
    pub fn next(self) -> Self {
        match self {
            Self::Low => Self::High,
            Self::High => Self::Max,
            Self::Max => Self::Low,
        }
    }

    /// Parses `low`, `high` or `max`, plus the aliases the API maps onto them
    /// (`minimal` → low; `medium`/`xhigh` → high; `ultra` → max).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "low" | "minimal" => Some(Self::Low),
            "high" | "medium" | "xhigh" => Some(Self::High),
            "max" | "ultra" => Some(Self::Max),
            _ => None,
        }
    }
}

impl DeepSeekResponseFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::JsonObject => "json_object",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::JsonObject => "json",
        }
    }

    fn request(self) -> Option<DeepSeekResponseFormatRequest> {
        match self {
            Self::Text => None,
            Self::JsonObject => Some(DeepSeekResponseFormatRequest {
                format_type: self.as_str().to_owned(),
            }),
        }
    }
}

impl Default for DeepSeekRequestOptions {
    fn default() -> Self {
        Self {
            reasoning_effort: DeepSeekReasoningEffort::High,
            response_format: DeepSeekResponseFormat::Text,
            thinking_mode: DeepSeekThinkingMode::Enabled,
            user_id: None,
        }
    }
}

impl DeepSeekRequestOptions {
    /// The `max_tokens` value sent with every generation (see
    /// [`DEFAULT_MAX_TOKENS`]).
    pub fn max_tokens(&self) -> Option<u32> {
        Some(DEFAULT_MAX_TOKENS)
    }

    pub fn with_thinking_mode(mut self, thinking_mode: DeepSeekThinkingMode) -> Self {
        self.thinking_mode = thinking_mode;
        self
    }

    pub fn with_reasoning_effort(mut self, reasoning_effort: DeepSeekReasoningEffort) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    pub fn with_response_format(mut self, response_format: DeepSeekResponseFormat) -> Self {
        self.response_format = response_format;
        self
    }

    pub fn with_user_id(mut self, user_id: impl Into<String>) -> Result<Self, ProviderError> {
        self.user_id = Some(validate_deepseek_user_id(user_id.into())?);
        Ok(self)
    }
}

impl ProviderDefinition {
    pub fn new(
        id: ProviderId,
        display_name: impl Into<String>,
        default_model: Option<ModelId>,
        models: Vec<ModelId>,
        capabilities: ProviderCapabilities,
    ) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            default_model,
            models,
            capabilities,
        }
    }
}

impl DeepSeekProvider {
    pub fn from_env() -> Result<Self, ProviderError> {
        let api_key = env::var(DEEPSEEK_API_KEY_ENV).map_err(|_| ProviderError::MissingApiKey)?;

        Self::new(api_key)
    }

    pub fn new(api_key: impl Into<String>) -> Result<Self, ProviderError> {
        Self::with_endpoint(api_key, DEEPSEEK_CHAT_COMPLETIONS_ENDPOINT)
    }

    pub fn with_endpoint(
        api_key: impl Into<String>,
        endpoint: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        let api_key = api_key.into();

        if api_key.trim().is_empty() {
            return Err(ProviderError::MissingApiKey);
        }

        let client = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| ProviderError::HttpTransport(error.to_string()))?;

        Ok(Self {
            api_key,
            client,
            definition: deepseek_definition(),
            endpoint: endpoint.into(),
        })
    }

    /// Authenticated POST to the configured endpoint. Centralizes bearer-auth so
    /// the key is attached the same way for every request.
    fn authed_post(&self) -> reqwest::blocking::RequestBuilder {
        self.client.post(&self.endpoint).bearer_auth(&self.api_key)
    }

    /// Authenticated GET to an arbitrary DeepSeek endpoint (models, balance).
    fn authed_get(&self, url: &str) -> reqwest::blocking::RequestBuilder {
        self.client.get(url).bearer_auth(&self.api_key)
    }

    /// The models listing URL, derived from the configured chat endpoint when it
    /// follows the official `.../chat/completions` shape so an endpoint override
    /// (tests, proxies) redirects every call — not just chat completions.
    fn models_endpoint(&self) -> String {
        match self.endpoint.strip_suffix("/chat/completions") {
            Some(base) => format!("{base}/models"),
            None => DEEPSEEK_MODELS_ENDPOINT.to_owned(),
        }
    }

    /// The user balance URL; same derivation rules as [`Self::models_endpoint`].
    fn balance_endpoint(&self) -> String {
        match self.endpoint.strip_suffix("/chat/completions") {
            Some(base) => format!("{base}/user/balance"),
            None => DEEPSEEK_USER_BALANCE_ENDPOINT.to_owned(),
        }
    }

    /// DeepSeek-specific account endpoint; not part of the provider-neutral
    /// [`Provider`] trait.
    pub fn get_user_balance(&self) -> Result<DeepSeekUserBalance, ProviderError> {
        let (status, body) = send_collect_with_retry(|| self.authed_get(&self.balance_endpoint()))?;

        if status != 200 {
            return Err(map_deepseek_error_status(status, &body));
        }

        parse_deepseek_user_balance_response(&body)
    }
}

impl Provider for DeepSeekProvider {
    fn id(&self) -> &ProviderId {
        self.definition.id()
    }

    fn display_name(&self) -> &str {
        self.definition.display_name()
    }

    fn capabilities(&self) -> &ProviderCapabilities {
        self.definition.capabilities()
    }

    fn default_model(&self) -> Option<&ModelId> {
        self.definition.default_model()
    }

    fn models(&self) -> &[ModelId] {
        self.definition.models()
    }

    fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, ProviderError> {
        if request.provider_id.as_str() != "deepseek" {
            return Err(ProviderError::InvalidProviderId(
                request.provider_id.as_str().to_owned(),
            ));
        }

        let request_body = deepseek_chat_request_from_completion(&request)?;
        let (status, body) = send_generation_with_retry(|| self.authed_post().json(&request_body))?;

        parse_deepseek_chat_response(status, &body, &request.provider_id, &request.model_id)
    }

    fn complete_streaming(
        &self,
        request: CompletionRequest,
        on_delta: &mut dyn FnMut(CompletionStreamDelta),
    ) -> Result<CompletionResponse, ProviderError> {
        if request.provider_id.as_str() != "deepseek" {
            return Err(ProviderError::InvalidProviderId(
                request.provider_id.as_str().to_owned(),
            ));
        }

        let request_body = request.for_streaming()?;
        let response = send_stream_with_retry(|| self.authed_post().json(&request_body))?;
        let status = response.status().as_u16();

        if status != 200 {
            let body = response
                .text()
                .map_err(|error| ProviderError::HttpTransport(error.to_string()))?;
            return Err(map_deepseek_error_status(status, &body));
        }

        read_deepseek_streaming_response(
            response,
            &request.provider_id,
            &request.model_id,
            on_delta,
        )
    }

    fn complete_agent_step(
        &self,
        model_id: &ModelId,
        messages: &[AgentMessage],
        tools: &[ToolDefinition],
        options: &DeepSeekRequestOptions,
    ) -> Result<AgentStep, ProviderError> {
        let request_body = deepseek_agent_request(model_id, messages, tools, options, false);
        let (status, body) = send_generation_with_retry(|| self.authed_post().json(&request_body))?;

        parse_deepseek_agent_response(status, &body)
    }

    fn complete_agent_step_streaming(
        &self,
        model_id: &ModelId,
        messages: &[AgentMessage],
        tools: &[ToolDefinition],
        options: &DeepSeekRequestOptions,
        on_delta: &mut dyn FnMut(CompletionStreamDelta),
    ) -> Result<AgentStep, ProviderError> {
        let request_body = deepseek_agent_request(model_id, messages, tools, options, true);
        let response = send_stream_with_retry(|| self.authed_post().json(&request_body))?;
        let status = response.status().as_u16();

        if status != 200 {
            let body = response
                .text()
                .map_err(|error| ProviderError::HttpTransport(error.to_string()))?;
            return Err(map_deepseek_error_status(status, &body));
        }

        read_deepseek_agent_streaming_response(response, on_delta)
    }

    fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        let (status, body) = send_collect_with_retry(|| self.authed_get(&self.models_endpoint()))?;

        if status != 200 {
            return Err(map_deepseek_error_status(status, &body));
        }

        let parsed: DeepSeekModelsListResponse = serde_json::from_str(&body).map_err(|e| {
            ProviderError::MalformedResponse(format!("failed to parse models list: {e}"))
        })?;

        Ok(parsed.data.into_iter().map(|m| m.id).collect())
    }
}

pub fn deepseek_chat_request_from_completion(
    request: &CompletionRequest,
) -> Result<DeepSeekChatRequest, ProviderError> {
    deepseek_chat_request_from_completion_with_stream(request, false)
}

fn deepseek_chat_request_from_completion_with_stream(
    request: &CompletionRequest,
    stream: bool,
) -> Result<DeepSeekChatRequest, ProviderError> {
    if request.provider_id.as_str() != "deepseek" {
        return Err(ProviderError::InvalidProviderId(
            request.provider_id.as_str().to_owned(),
        ));
    }

    Ok(DeepSeekChatRequest {
        model: canonical_deepseek_model_id(request.model_id.as_str()).to_owned(),
        max_tokens: request.options.max_tokens(),
        messages: request
            .messages
            .iter()
            .map(|message| DeepSeekChatMessage {
                role: message.role.as_str().to_owned(),
                content: message.content.clone(),
            })
            .collect(),
        reasoning_effort: request.options.reasoning_effort.as_str().to_owned(),
        response_format: request.options.response_format.request(),
        stream,
        stream_options: stream.then_some(DeepSeekStreamOptionsRequest {
            include_usage: true,
        }),
        thinking: DeepSeekThinkingRequest {
            thinking_type: request.options.thinking_mode.as_str().to_owned(),
        },
        user_id: request.options.user_id.clone(),
    })
}

fn deepseek_agent_request(
    model_id: &ModelId,
    messages: &[AgentMessage],
    tools: &[ToolDefinition],
    options: &DeepSeekRequestOptions,
    stream: bool,
) -> DeepSeekAgentRequest {
    let request_messages: Vec<DeepSeekAgentRequestMessage> = messages
        .iter()
        .map(|message| DeepSeekAgentRequestMessage {
            role: message.role.as_str().to_owned(),
            content: match (&message.content, message.role) {
                (Some(text), _) => Some(serde_json::Value::String(text.clone())),
                (None, AgentMessageRole::Assistant) => Some(serde_json::Value::Null),
                (None, _) => None,
            },
            reasoning_content: message.reasoning_content.clone(),
            tool_calls: message.tool_calls.as_ref().map(|calls| {
                calls
                    .iter()
                    .map(|call| DeepSeekAgentToolCallSpec {
                        id: call.id.clone(),
                        tool_type: "function".to_owned(),
                        function: DeepSeekAgentToolCallFunctionSpec {
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    })
                    .collect()
            }),
            tool_call_id: message.tool_call_id.clone(),
        })
        .collect();

    let tool_specs: Vec<DeepSeekAgentToolSpec> = tools
        .iter()
        .map(|tool| DeepSeekAgentToolSpec {
            tool_type: "function".to_owned(),
            function: DeepSeekAgentFunctionSpec {
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: tool.parameters.clone(),
            },
        })
        .collect();

    DeepSeekAgentRequest {
        model: canonical_deepseek_model_id(model_id.as_str()).to_owned(),
        messages: request_messages,
        max_tokens: options.max_tokens(),
        reasoning_effort: options.reasoning_effort.as_str().to_owned(),
        response_format: options.response_format.request(),
        tools: tool_specs,
        stream,
        stream_options: stream.then_some(DeepSeekStreamOptionsRequest {
            include_usage: true,
        }),
        thinking: DeepSeekThinkingRequest {
            thinking_type: options.thinking_mode.as_str().to_owned(),
        },
        user_id: options.user_id.clone(),
    }
}

pub fn parse_deepseek_chat_response(
    status: u16,
    body: &str,
    provider_id: &ProviderId,
    fallback_model_id: &ModelId,
) -> Result<CompletionResponse, ProviderError> {
    if status != 200 {
        return Err(map_deepseek_error_status(status, body));
    }

    let parsed: DeepSeekChatResponse = serde_json::from_str(body).map_err(|error| {
        ProviderError::MalformedResponse(format!("failed to parse DeepSeek response JSON: {error}"))
    })?;
    if let Some(error) = parsed.error {
        return Err(error.into_provider_error());
    }
    let choice = parsed
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| ProviderError::MalformedResponse("missing choices[0]".to_owned()))?;
    let content = choice.message.content.ok_or_else(|| {
        ProviderError::MalformedResponse("missing choices[0].message.content".to_owned())
    })?;
    let model_id = match parsed.model {
        Some(model) if !model.trim().is_empty() => ModelId::new(model)?,
        _ => fallback_model_id.clone(),
    };

    Ok(CompletionResponse {
        provider_id: provider_id.clone(),
        model_id,
        content,
        finish_reason: choice.finish_reason,
        reasoning_content: choice
            .message
            .reasoning_content
            .filter(|reasoning| !reasoning.is_empty()),
        usage: parsed.usage.map(token_usage_from_deepseek_usage),
    })
}

/// Parses a non-streaming agent (tool-calling) completion. Assistant text that
/// accompanies tool calls is kept on the history message: the model may
/// narrate what it is about to do before calling tools, and the API accepts
/// `content` alongside `tool_calls` when the message is sent back. Tool calls
/// are recognised whenever the message carries them, not only when
/// `finish_reason` is `tool_calls`: a `length` stop can end a response in the
/// middle of a call, and the agent loop needs to see that call to answer it.
pub fn parse_deepseek_agent_response(status: u16, body: &str) -> Result<AgentStep, ProviderError> {
    if status != 200 {
        return Err(map_deepseek_error_status(status, body));
    }

    let parsed: DeepSeekAgentResponse = serde_json::from_str(body).map_err(|error| {
        ProviderError::MalformedResponse(format!("failed to parse agent response: {error}"))
    })?;
    if let Some(error) = parsed.error {
        return Err(error.into_provider_error());
    }
    let choice = parsed.choices.into_iter().next().ok_or_else(|| {
        ProviderError::MalformedResponse("missing choices[0] in agent response".to_owned())
    })?;
    let usage = parsed.usage.map(token_usage_from_deepseek_usage);
    let reasoning_content = choice
        .message
        .reasoning_content
        .filter(|reasoning| !reasoning.is_empty());
    let finish_reason = choice.finish_reason;
    let raw_calls = choice.message.tool_calls.unwrap_or_default();

    if raw_calls.is_empty() && finish_reason.as_deref() == Some("tool_calls") {
        return Err(ProviderError::MalformedResponse(
            "finish_reason=tool_calls but no tool_calls in message".to_owned(),
        ));
    }

    if !raw_calls.is_empty() {
        let calls: Vec<ToolCall> = raw_calls
            .into_iter()
            .map(|call| ToolCall {
                id: call.id,
                name: call.function.name,
                arguments: call.function.arguments,
            })
            .collect();
        Ok(AgentStep {
            assistant_message: AgentMessage {
                role: AgentMessageRole::Assistant,
                content: choice
                    .message
                    .content
                    .filter(|content| !content.trim().is_empty()),
                reasoning_content,
                tool_calls: Some(calls.clone()),
                tool_call_id: None,
            },
            result: AgentStepResult::ToolCalls(calls),
            usage,
            finish_reason,
        })
    } else {
        let content = choice.message.content.unwrap_or_default();
        Ok(AgentStep {
            assistant_message: AgentMessage {
                role: AgentMessageRole::Assistant,
                content: Some(content.clone()),
                reasoning_content,
                tool_calls: None,
                tool_call_id: None,
            },
            result: AgentStepResult::Text(content),
            usage,
            finish_reason,
        })
    }
}

/// Iterates the `data:` payloads of a Server-Sent Events stream: blank lines and
/// `:` comments are skipped and `[DONE]` ends the stream. The SSE framing lives
/// here so the chat and agent stream readers share one correct implementation
/// and differ only in how they handle each decoded payload.
fn for_each_sse_data_line<F>(
    response: reqwest::blocking::Response,
    mut handle: F,
) -> Result<bool, ProviderError>
where
    F: FnMut(&str) -> Result<(), ProviderError>,
{
    let reader = BufReader::new(response);

    for line in reader.lines() {
        let line = line.map_err(|error| ProviderError::HttpTransport(error.to_string()))?;
        let trimmed = line.trim();

        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }

        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            // Clean end-of-stream marker.
            return Ok(true);
        }

        handle(data)?;
    }

    // Reached EOF without a `[DONE]` marker — the connection may have been cut
    // mid-stream. The caller decides whether that is a truncation.
    Ok(false)
}

fn read_deepseek_streaming_response(
    response: reqwest::blocking::Response,
    provider_id: &ProviderId,
    fallback_model_id: &ModelId,
    on_delta: &mut dyn FnMut(CompletionStreamDelta),
) -> Result<CompletionResponse, ProviderError> {
    let mut content = String::new();
    let mut finish_reason = None;
    let mut model_id = fallback_model_id.clone();
    let mut reasoning_content = String::new();
    let mut usage = None;

    let stream_completed = for_each_sse_data_line(response, |data| {
        apply_deepseek_chat_stream_data(
            data,
            &mut content,
            &mut reasoning_content,
            &mut finish_reason,
            &mut model_id,
            &mut usage,
            on_delta,
        )
    })?;

    // A stream that ended without `[DONE]` and without a finish reason was cut
    // off; surface it rather than recording a truncated turn as complete.
    if !stream_completed && finish_reason.is_none() {
        return Err(ProviderError::StreamInterrupted(
            "the stream ended before completion; the response may be truncated".to_owned(),
        ));
    }

    Ok(CompletionResponse {
        provider_id: provider_id.clone(),
        model_id,
        content,
        finish_reason,
        reasoning_content: if reasoning_content.is_empty() {
            None
        } else {
            Some(reasoning_content)
        },
        usage,
    })
}

fn apply_deepseek_chat_stream_data(
    data: &str,
    content: &mut String,
    reasoning_content: &mut String,
    finish_reason: &mut Option<String>,
    model_id: &mut ModelId,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut dyn FnMut(CompletionStreamDelta),
) -> Result<(), ProviderError> {
    let parsed: DeepSeekChatStreamChunk = serde_json::from_str(data).map_err(|error| {
        ProviderError::MalformedResponse(format!("failed to parse DeepSeek stream chunk: {error}"))
    })?;
    if let Some(error) = parsed.error {
        return Err(error.into_provider_error());
    }

    if let Some(model) = parsed.model.filter(|model| !model.trim().is_empty()) {
        *model_id = ModelId::new(model)?;
    }
    if let Some(chunk_usage) = parsed.usage {
        *usage = Some(token_usage_from_deepseek_usage(chunk_usage));
    }

    let Some(choice) = parsed.choices.into_iter().next() else {
        return Ok(());
    };
    if choice.finish_reason.is_some() {
        *finish_reason = choice.finish_reason.clone();
    }
    if let Some(reasoning_delta) = choice.delta.reasoning_content {
        reasoning_content.push_str(&reasoning_delta);
        on_delta(CompletionStreamDelta {
            content: None,
            finish_reason: choice.finish_reason.clone(),
            reasoning_content: Some(reasoning_delta),
        });
    }
    if let Some(content_delta) = choice.delta.content {
        content.push_str(&content_delta);
        on_delta(CompletionStreamDelta {
            content: Some(content_delta),
            finish_reason: choice.finish_reason,
            reasoning_content: None,
        });
    }

    Ok(())
}

fn read_deepseek_agent_streaming_response(
    response: reqwest::blocking::Response,
    on_delta: &mut dyn FnMut(CompletionStreamDelta),
) -> Result<AgentStep, ProviderError> {
    let mut content = String::new();
    let mut reasoning_content = String::new();
    let mut tool_calls = BTreeMap::new();
    let mut finish_reason = None;
    let mut usage = None;

    let stream_completed = for_each_sse_data_line(response, |data| {
        apply_deepseek_agent_stream_data(
            data,
            &mut content,
            &mut reasoning_content,
            &mut tool_calls,
            &mut finish_reason,
            &mut usage,
            on_delta,
        )
    })?;

    // A stream that ended without `[DONE]` and without a finish reason was cut
    // off; surface it rather than recording a truncated turn as complete.
    if !stream_completed && finish_reason.is_none() {
        return Err(ProviderError::StreamInterrupted(
            "the stream ended before completion; the response may be truncated".to_owned(),
        ));
    }

    finish_deepseek_agent_stream(content, reasoning_content, tool_calls, finish_reason, usage)
}

fn apply_deepseek_agent_stream_data(
    data: &str,
    content: &mut String,
    reasoning_content: &mut String,
    tool_calls: &mut BTreeMap<usize, ToolCallAccumulator>,
    finish_reason: &mut Option<String>,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut dyn FnMut(CompletionStreamDelta),
) -> Result<(), ProviderError> {
    let parsed: DeepSeekAgentStreamChunk = serde_json::from_str(data).map_err(|error| {
        ProviderError::MalformedResponse(format!(
            "failed to parse DeepSeek agent stream chunk: {error}"
        ))
    })?;
    if let Some(error) = parsed.error {
        return Err(error.into_provider_error());
    }
    if let Some(chunk_usage) = parsed.usage {
        *usage = Some(token_usage_from_deepseek_usage(chunk_usage));
    }
    let Some(choice) = parsed.choices.into_iter().next() else {
        return Ok(());
    };

    if choice.finish_reason.is_some() {
        *finish_reason = choice.finish_reason.clone();
    }

    if let Some(reasoning_delta) = choice.delta.reasoning_content {
        reasoning_content.push_str(&reasoning_delta);
        on_delta(CompletionStreamDelta {
            content: None,
            finish_reason: choice.finish_reason.clone(),
            reasoning_content: Some(reasoning_delta),
        });
    }

    if let Some(content_delta) = choice.delta.content {
        content.push_str(&content_delta);
        on_delta(CompletionStreamDelta {
            content: Some(content_delta),
            finish_reason: choice.finish_reason.clone(),
            reasoning_content: None,
        });
    }

    for tool_delta in choice.delta.tool_calls.unwrap_or_default() {
        let index = tool_delta.index.unwrap_or(0);
        let entry = tool_calls.entry(index).or_default();
        if let Some(id) = tool_delta.id.filter(|id| !id.trim().is_empty()) {
            entry.id = Some(id);
        }
        if let Some(function) = tool_delta.function {
            if let Some(name) = function.name {
                entry.name.push_str(&name);
            }
            if let Some(arguments) = function.arguments {
                entry.arguments.push_str(&arguments);
            }
        }
    }

    Ok(())
}

fn finish_deepseek_agent_stream(
    content: String,
    reasoning_content: String,
    tool_calls: BTreeMap<usize, ToolCallAccumulator>,
    finish_reason: Option<String>,
    usage: Option<TokenUsage>,
) -> Result<AgentStep, ProviderError> {
    let reasoning_content = if reasoning_content.is_empty() {
        None
    } else {
        Some(reasoning_content)
    };
    let has_tool_calls = finish_reason.as_deref() == Some("tool_calls")
        || tool_calls
            .values()
            .any(|call| !call.name.is_empty() || !call.arguments.is_empty());

    if has_tool_calls {
        if tool_calls.is_empty() {
            return Err(ProviderError::MalformedResponse(
                "finish_reason=tool_calls but the stream carried no tool calls".to_owned(),
            ));
        }
        // A call that arrived without a name is kept (with an empty name)
        // rather than failing the whole step: the agent loop answers it as an
        // unknown tool and the model corrects itself on the next step.
        let calls: Vec<ToolCall> = tool_calls
            .into_values()
            .map(|call| ToolCall {
                id: call.id.unwrap_or_else(fallback_tool_call_id),
                name: call.name,
                arguments: call.arguments,
            })
            .collect();
        let assistant_msg = AgentMessage {
            role: AgentMessageRole::Assistant,
            // Keep any narration streamed ahead of the tool calls, as the
            // non-streaming parser does.
            content: if content.trim().is_empty() {
                None
            } else {
                Some(content)
            },
            reasoning_content,
            tool_calls: Some(calls.clone()),
            tool_call_id: None,
        };
        Ok(AgentStep {
            assistant_message: assistant_msg,
            result: AgentStepResult::ToolCalls(calls),
            usage,
            finish_reason,
        })
    } else {
        let assistant_msg = AgentMessage {
            role: AgentMessageRole::Assistant,
            content: Some(content.clone()),
            reasoning_content,
            tool_calls: None,
            tool_call_id: None,
        };
        Ok(AgentStep {
            assistant_message: assistant_msg,
            result: AgentStepResult::Text(content),
            usage,
            finish_reason,
        })
    }
}

/// An id for a streamed tool call that arrived without one. The API rejects
/// duplicate tool-call ids within a conversation, so a per-index fallback
/// such as `call_0` would collide on the next turn; this one never repeats
/// within the process.
fn fallback_tool_call_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("call_raptor_{id}")
}

fn token_usage_from_deepseek_usage(usage: DeepSeekUsage) -> TokenUsage {
    TokenUsage {
        completion_tokens: usage.completion_tokens,
        prompt_tokens: usage.prompt_tokens,
        prompt_cache_hit_tokens: usage.prompt_cache_hit_tokens,
        prompt_cache_miss_tokens: usage.prompt_cache_miss_tokens,
        total_tokens: usage.total_tokens,
    }
}

pub fn parse_deepseek_user_balance_response(
    body: &str,
) -> Result<DeepSeekUserBalance, ProviderError> {
    let parsed: DeepSeekUserBalanceResponse = serde_json::from_str(body).map_err(|error| {
        ProviderError::MalformedResponse(format!("failed to parse user balance JSON: {error}"))
    })?;

    Ok(DeepSeekUserBalance {
        is_available: parsed.is_available,
        balance_infos: parsed
            .balance_infos
            .into_iter()
            .map(|balance| DeepSeekBalanceInfo {
                currency: balance.currency,
                granted_balance: balance.granted_balance,
                topped_up_balance: balance.topped_up_balance,
                total_balance: balance.total_balance,
            })
            .collect(),
    })
}

/// Catalog metadata accessors. A definition describes a provider; it is not an
/// executor, so it deliberately does not implement [`Provider`].
impl ProviderDefinition {
    pub fn id(&self) -> &ProviderId {
        &self.id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn capabilities(&self) -> &ProviderCapabilities {
        &self.capabilities
    }

    pub fn default_model(&self) -> Option<&ModelId> {
        self.default_model.as_ref()
    }

    pub fn models(&self) -> &[ModelId] {
        &self.models
    }
}

impl ProviderConfiguration {
    pub fn new(provider_id: ProviderId, enabled: bool) -> Self {
        Self {
            enabled,
            provider_id,
        }
    }
}

impl ProviderCatalog {
    pub fn built_in() -> Self {
        let providers = vec![
            deepseek_definition(),
            ProviderDefinition::new(
                ProviderId::new("openai").expect("built-in provider id is valid"),
                "OpenAI / Codex",
                Some(ModelId::new("gpt-5.4").expect("built-in model id is valid")),
                vec![ModelId::new("gpt-5.4").expect("built-in model id is valid")],
                ProviderCapabilities::network_chat(),
            ),
            ProviderDefinition::new(
                ProviderId::new("openrouter").expect("built-in provider id is valid"),
                "OpenRouter",
                None,
                Vec::new(),
                ProviderCapabilities::network_chat(),
            ),
            ProviderDefinition::new(
                ProviderId::new("gemini").expect("built-in provider id is valid"),
                "Gemini",
                None,
                Vec::new(),
                ProviderCapabilities::network_chat(),
            ),
            ProviderDefinition::new(
                ProviderId::new("local").expect("built-in provider id is valid"),
                "Local Models",
                None,
                Vec::new(),
                ProviderCapabilities::local_model(),
            ),
        ];

        Self { providers }
    }

    pub fn empty() -> Self {
        Self {
            providers: Vec::new(),
        }
    }

    pub fn providers(&self) -> &[ProviderDefinition] {
        &self.providers
    }

    pub fn summaries(&self, configurations: &[ProviderConfiguration]) -> Vec<ProviderSummary> {
        let mut summaries = Vec::new();

        for provider in &self.providers {
            let configuration = configurations
                .iter()
                .find(|configuration| configuration.provider_id == provider.id);

            summaries.push(ProviderSummary {
                capabilities: provider.capabilities.clone(),
                configured: configuration.is_some(),
                default_model: provider.default_model.clone(),
                display_name: provider.display_name.clone(),
                enabled: configuration
                    .map(|configuration| configuration.enabled)
                    .unwrap_or(false),
                provider_id: provider.id.clone(),
                registered: true,
            });
        }

        for configuration in configurations {
            if self
                .providers
                .iter()
                .any(|provider| provider.id == configuration.provider_id)
            {
                continue;
            }

            summaries.push(ProviderSummary {
                capabilities: ProviderCapabilities::unavailable(),
                configured: true,
                default_model: None,
                display_name: configuration.provider_id.as_str().to_owned(),
                enabled: configuration.enabled,
                provider_id: configuration.provider_id.clone(),
                registered: false,
            });
        }

        summaries
    }
}

fn deepseek_definition() -> ProviderDefinition {
    ProviderDefinition::new(
        ProviderId::new("deepseek").expect("built-in provider id is valid"),
        "DeepSeek",
        Some(ModelId::new(DEEPSEEK_DEFAULT_MODEL).expect("built-in model id is valid")),
        vec![
            ModelId::new(DEEPSEEK_PRO_MODEL).expect("built-in model id is valid"),
            ModelId::new(DEEPSEEK_FLASH_MODEL).expect("built-in model id is valid"),
        ],
        ProviderCapabilities::network_chat(),
    )
}

/// Sends a prepared request, mapping any transport failure to a uniform error.
/// Used by the streaming paths, which need the raw [`reqwest::blocking::Response`]
/// to read the SSE body.
fn send_request(
    builder: reqwest::blocking::RequestBuilder,
) -> Result<reqwest::blocking::Response, ProviderError> {
    builder
        .send()
        .map_err(|error| ProviderError::HttpTransport(error.to_string()))
}

/// Delay before a retry: exponential backoff (1s, 2s, 4s, …) capped at
/// [`RETRY_MAX_DELAY`] with up to 25% jitter, so parallel swarm workers that
/// failed together do not retry together; a server-provided `Retry-After`
/// is honoured up to [`RETRY_AFTER_CEILING`].
fn backoff_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    let shift = attempt.clamp(1, 7) - 1;
    let exponential = RETRY_BASE_DELAY
        .saturating_mul(1u32 << shift)
        .min(RETRY_MAX_DELAY);
    let jittered = exponential + exponential.mul_f64(jitter_fraction() * 0.25);
    match retry_after {
        Some(server) => server.min(RETRY_AFTER_CEILING).max(jittered),
        None => jittered,
    }
}

/// A pseudo-random fraction in `[0, 1)` from the clock's sub-second nanos;
/// good enough to spread retries without a random-number dependency.
fn jitter_fraction() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or(0);
    f64::from(nanos % 1_000) / 1_000.0
}

/// How many attempts a status deserves: more for "busy" answers (429 and
/// 503) than for other server errors.
fn attempts_for_status(status: u16) -> u32 {
    if matches!(status, 429 | 503) {
        MAX_ATTEMPTS_WHEN_BUSY
    } else {
        MAX_ATTEMPTS
    }
}

/// Parses a `Retry-After` header given in whole seconds (the form DeepSeek and
/// most JSON APIs use). The HTTP-date form is ignored; backoff then falls back
/// to the exponential delay, which is safe.
fn retry_after_delay(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

/// Statuses worth retrying: rate limiting and server-side errors.
fn is_retryable_status(status: u16) -> bool {
    status == 429 || (500..=599).contains(&status)
}

/// Sends a request with bounded retries on transient failures (429, 5xx, and
/// transport errors), rebuilding it each attempt and honoring `Retry-After`.
/// Returns the final `(status, body)`; non-retryable statuses (including other
/// 4xx) return on the first response for the caller to map.
fn send_collect_with_retry(
    build: impl Fn() -> reqwest::blocking::RequestBuilder,
) -> Result<(u16, String), ProviderError> {
    send_collect_with_retry_within(build, None)
}

/// A non-streamed generation: the same retry policy, with the long
/// [`NON_STREAMING_GENERATION_TIMEOUT`] because the body only arrives once
/// the model has finished.
fn send_generation_with_retry(
    build: impl Fn() -> reqwest::blocking::RequestBuilder,
) -> Result<(u16, String), ProviderError> {
    send_collect_with_retry_within(build, Some(NON_STREAMING_GENERATION_TIMEOUT))
}

fn send_collect_with_retry_within(
    build: impl Fn() -> reqwest::blocking::RequestBuilder,
    timeout: Option<Duration>,
) -> Result<(u16, String), ProviderError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let builder = match timeout {
            Some(timeout) => build().timeout(timeout),
            None => build(),
        };
        let response = match send_request(builder) {
            Ok(response) => response,
            Err(error) => {
                if attempt < MAX_ATTEMPTS {
                    thread::sleep(backoff_delay(attempt, None));
                    continue;
                }
                return Err(error);
            }
        };
        let status = response.status().as_u16();
        let retry_after = retry_after_delay(response.headers());
        let body = response
            .text()
            .map_err(|error| ProviderError::HttpTransport(error.to_string()))?;
        if is_retryable_status(status) && attempt < attempts_for_status(status) {
            thread::sleep(backoff_delay(attempt, retry_after));
            continue;
        }
        return Ok((status, body));
    }
}

/// Establishes a streaming request with the same retry policy, returning the
/// response ready for the SSE reader. A retryable status is retried on a fresh
/// connection; a 200 or an exhausted/non-retryable status is returned as-is for
/// the caller to stream or map.
fn send_stream_with_retry(
    build: impl Fn() -> reqwest::blocking::RequestBuilder,
) -> Result<reqwest::blocking::Response, ProviderError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        match send_request(build()) {
            Ok(response) => {
                let status = response.status().as_u16();
                if is_retryable_status(status) && attempt < attempts_for_status(status) {
                    let retry_after = retry_after_delay(response.headers());
                    thread::sleep(backoff_delay(attempt, retry_after));
                    continue;
                }
                return Ok(response);
            }
            Err(error) => {
                if attempt < MAX_ATTEMPTS {
                    thread::sleep(backoff_delay(attempt, None));
                    continue;
                }
                return Err(error);
            }
        }
    }
}

fn map_deepseek_error_status(status: u16, body: &str) -> ProviderError {
    let detail = response_error_detail(body);

    match status {
        401 | 403 => ProviderError::AuthenticationFailed(detail),
        402 => ProviderError::InsufficientBalance(detail),
        429 => ProviderError::RateLimited(detail),
        _ => ProviderError::HttpStatus { detail, status },
    }
}

fn response_error_detail(body: &str) -> String {
    let trimmed = body.trim();

    if trimmed.is_empty() {
        return "empty response body".to_owned();
    }

    let parsed = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(|message| message.as_str())
                .or_else(|| value.get("message").and_then(|message| message.as_str()))
                .map(ToOwned::to_owned)
        });
    let detail = parsed.unwrap_or_else(|| trimmed.to_owned());

    let truncated = detail.chars().take(300).collect::<String>();

    if truncated.len() < detail.len() {
        format!("{truncated}...")
    } else {
        detail
    }
}

fn validate_deepseek_user_id(value: String) -> Result<String, ProviderError> {
    let valid = !value.is_empty()
        && value.len() <= 512
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));

    if valid {
        Ok(value)
    } else {
        Err(ProviderError::HttpStatus {
            detail: "DeepSeek user_id must match [a-zA-Z0-9\\-_]+ and be at most 512 characters"
                .to_owned(),
            status: 422,
        })
    }
}

impl Display for ProviderError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthenticationFailed(detail) => {
                write!(formatter, "DeepSeek authentication failed: {detail}")
            }
            Self::ExecutionDisabled(provider_id) => {
                write!(
                    formatter,
                    "provider execution is not implemented for {provider_id}"
                )
            }
            Self::HttpStatus { detail, status } => {
                write!(formatter, "DeepSeek API returned HTTP {status}: {detail}")
            }
            Self::HttpTransport(detail) => {
                write!(formatter, "DeepSeek API request failed: {detail}")
            }
            Self::InvalidModelId(model_id) => write!(formatter, "model id is not safe: {model_id}"),
            Self::InvalidProviderId(provider_id) => {
                write!(formatter, "provider id is not safe: {provider_id}")
            }
            Self::MalformedResponse(detail) => {
                write!(formatter, "DeepSeek API response was malformed: {detail}")
            }
            Self::MissingApiKey => {
                write!(
                    formatter,
                    "{DEEPSEEK_API_KEY_ENV} is required for DeepSeek execution. Get a DeepSeek API key at {DEEPSEEK_API_KEY_URL}"
                )
            }
            Self::RateLimited(detail) => {
                write!(formatter, "DeepSeek API rate limit reached: {detail}")
            }
            Self::InsufficientBalance(detail) => {
                write!(
                    formatter,
                    "DeepSeek account balance is too low ({detail}). Top up at {DEEPSEEK_TOP_UP_URL} and retry"
                )
            }
            Self::StreamInterrupted(detail) => {
                write!(formatter, "DeepSeek stream was interrupted: {detail}")
            }
            Self::GenerationFailed(detail) => {
                write!(formatter, "DeepSeek reported an error: {detail}")
            }
            Self::GenerationInterrupted(detail) => {
                write!(
                    formatter,
                    "DeepSeek kept interrupting the generation: {detail}"
                )
            }
        }
    }
}

impl Error for ProviderError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_registry_lists_deepseek_first_and_future_boundaries() {
        let catalog = ProviderCatalog::built_in();
        let ids = catalog
            .providers()
            .iter()
            .map(|provider| provider.id().as_str())
            .collect::<Vec<_>>();

        assert_eq!(ids[0], "deepseek");
        assert!(ids.contains(&"openai"));
        assert!(ids.contains(&"openrouter"));
        assert!(ids.contains(&"gemini"));
        assert!(ids.contains(&"local"));
    }

    #[test]
    fn provider_id_validation_rejects_unsafe_values() {
        assert!(ProviderId::new("deepseek").is_ok());
        assert!(ProviderId::new("deepseek-v4-pro").is_ok());
        assert!(ProviderId::new("DeepSeek").is_err());
        assert!(ProviderId::new("../deepseek").is_err());
        assert!(ProviderId::new("-deepseek").is_err());
    }

    #[test]
    fn model_id_validation_supports_common_model_names() {
        assert!(ModelId::new("deepseek-v4-pro").is_ok());
        assert!(ModelId::new("gpt-5.4").is_ok());
        assert!(ModelId::new("local/qwen3-coder").is_ok());
        assert!(ModelId::new("../secret").is_err());
    }

    #[test]
    fn provider_summaries_apply_configuration_without_execution() {
        let catalog = ProviderCatalog::built_in();
        let configuration = ProviderConfiguration::new(ProviderId::new("deepseek").unwrap(), true);
        let summaries = catalog.summaries(&[configuration]);
        let deepseek = summaries
            .iter()
            .find(|summary| summary.provider_id.as_str() == "deepseek")
            .unwrap();
        let openai = summaries
            .iter()
            .find(|summary| summary.provider_id.as_str() == "openai")
            .unwrap();

        assert!(deepseek.registered);
        assert!(deepseek.configured);
        assert!(deepseek.enabled);
        assert_eq!(
            deepseek.default_model.as_ref().unwrap().as_str(),
            "deepseek-v4-pro"
        );
        assert!(deepseek.capabilities.labels().contains(&"network-required"));
        assert!(!openai.configured);
        assert!(!openai.enabled);
    }

    #[test]
    fn deepseek_provider_exposes_v0_1_defaults() {
        let provider = DeepSeekProvider::with_endpoint("test-key", "https://example.invalid")
            .expect("test key should build provider");

        assert_eq!(provider.id().as_str(), "deepseek");
        assert_eq!(provider.display_name(), "DeepSeek");
        assert_eq!(
            provider.default_model().unwrap().as_str(),
            DEEPSEEK_DEFAULT_MODEL
        );
        assert!(provider
            .models()
            .iter()
            .any(|model| model.as_str() == "deepseek-v4-pro"));
        assert!(provider.capabilities().network_required);
    }

    #[test]
    fn missing_deepseek_api_key_is_clear_and_does_not_leak_values() {
        let error = DeepSeekProvider::with_endpoint("   ", "https://example.invalid").unwrap_err();
        let message = error.to_string();

        assert!(matches!(error, ProviderError::MissingApiKey));
        assert!(message.contains(DEEPSEEK_API_KEY_ENV));
        assert!(message.contains(DEEPSEEK_API_KEY_URL));
        assert!(!message.contains("secret"));
    }

    #[test]
    fn deepseek_request_serialization_matches_chat_completion_shape() {
        let request = CompletionRequest::new(
            ProviderId::new("deepseek").unwrap(),
            ModelId::new("deepseek-v4-pro").unwrap(),
            vec![
                CompletionMessage::system("You are RaptorCode."),
                CompletionMessage::user("Hello"),
            ],
        );
        let deepseek_request = deepseek_chat_request_from_completion(&request).unwrap();
        let json = serde_json::to_value(deepseek_request).unwrap();

        assert_eq!(json["model"], "deepseek-v4-pro");
        assert_eq!(json["stream"], false);
        assert!(json.get("stream_options").is_none());
        assert_eq!(json["thinking"]["type"], "enabled");
        assert_eq!(json["reasoning_effort"], "high");
        assert!(json.get("response_format").is_none());
        assert_eq!(json["messages"][0]["role"], "system");
        assert_eq!(json["messages"][0]["content"], "You are RaptorCode.");
        assert_eq!(json["messages"][1]["role"], "user");
        assert_eq!(json["messages"][1]["content"], "Hello");
    }

    #[test]
    fn deepseek_request_serialization_supports_streaming_shape() {
        let request = CompletionRequest::new(
            ProviderId::new("deepseek").unwrap(),
            ModelId::new("deepseek-v4-pro").unwrap(),
            vec![CompletionMessage::user("Hello")],
        );
        let deepseek_request = request.for_streaming().unwrap();
        let json = serde_json::to_value(deepseek_request).unwrap();

        assert_eq!(json["stream"], true);
        assert_eq!(json["stream_options"]["include_usage"], true);
        assert_eq!(json["thinking"]["type"], "enabled");
        assert_eq!(json["reasoning_effort"], "high");
    }

    #[test]
    fn deepseek_request_serialization_applies_thinking_effort_and_user_id() {
        let options = DeepSeekRequestOptions::default()
            .with_thinking_mode(DeepSeekThinkingMode::Disabled)
            .with_reasoning_effort(DeepSeekReasoningEffort::Max)
            .with_user_id("raptor-session_1")
            .unwrap();
        let request = CompletionRequest::new(
            ProviderId::new("deepseek").unwrap(),
            ModelId::new("deepseek-v4-pro").unwrap(),
            vec![CompletionMessage::user("Hello")],
        )
        .with_options(options);
        let deepseek_request = deepseek_chat_request_from_completion(&request).unwrap();
        let json = serde_json::to_value(deepseek_request).unwrap();

        assert_eq!(json["thinking"]["type"], "disabled");
        assert_eq!(json["reasoning_effort"], "max");
        assert_eq!(json["user_id"], "raptor-session_1");
    }

    #[test]
    fn deepseek_request_serialization_supports_json_output_mode() {
        let options = DeepSeekRequestOptions::default()
            .with_response_format(DeepSeekResponseFormat::JsonObject);
        let request = CompletionRequest::new(
            ProviderId::new("deepseek").unwrap(),
            ModelId::new("deepseek-v4-pro").unwrap(),
            vec![CompletionMessage::user("Return json.")],
        )
        .with_options(options);
        let deepseek_request = deepseek_chat_request_from_completion(&request).unwrap();
        let json = serde_json::to_value(deepseek_request).unwrap();

        assert_eq!(json["response_format"]["type"], "json_object");
    }

    #[test]
    fn deepseek_agent_request_serialization_includes_stream_usage_options() {
        let request = deepseek_agent_request(
            &ModelId::new("deepseek-v4-pro").unwrap(),
            &[AgentMessage::user("Read a file")],
            &[ToolDefinition {
                name: "read_file".to_owned(),
                description: "Read a file".to_owned(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"}
                    },
                    "required": ["path"]
                }),
            }],
            &DeepSeekRequestOptions::default(),
            true,
        );
        let json = serde_json::to_value(request).unwrap();

        assert_eq!(json["stream"], true);
        assert_eq!(json["stream_options"]["include_usage"], true);
        assert_eq!(json["tools"][0]["type"], "function");
    }

    #[test]
    fn deepseek_response_parsing_succeeds() {
        let provider_id = ProviderId::new("deepseek").unwrap();
        let model_id = ModelId::new("deepseek-v4-pro").unwrap();
        let body = r#"{
            "id": "abc",
            "object": "chat.completion",
            "model": "deepseek-v4-pro",
            "choices": [
                {
                    "index": 0,
                    "message": {"role": "assistant", "content": "Hello from DeepSeek"},
                    "finish_reason": "stop"
                }
            ],
            "usage": {
                "prompt_tokens": 3,
                "completion_tokens": 4,
                "prompt_cache_hit_tokens": 2,
                "prompt_cache_miss_tokens": 1,
                "total_tokens": 7
            }
        }"#;

        let response = parse_deepseek_chat_response(200, body, &provider_id, &model_id).unwrap();

        assert_eq!(response.provider_id.as_str(), "deepseek");
        assert_eq!(response.model_id.as_str(), "deepseek-v4-pro");
        assert_eq!(response.content, "Hello from DeepSeek");
        assert_eq!(response.finish_reason.as_deref(), Some("stop"));
        let usage = response.usage.unwrap();
        assert_eq!(usage.total_tokens, Some(7));
        assert_eq!(usage.prompt_cache_hit_tokens, Some(2));
        assert_eq!(usage.prompt_cache_miss_tokens, Some(1));
    }

    #[test]
    fn deepseek_user_balance_response_parses() {
        let balance = parse_deepseek_user_balance_response(
            r#"{
                "is_available": true,
                "balance_infos": [
                    {
                        "currency": "USD",
                        "total_balance": "12.34",
                        "granted_balance": "2.34",
                        "topped_up_balance": "10.00"
                    }
                ]
            }"#,
        )
        .unwrap();

        assert!(balance.is_available);
        assert_eq!(balance.balance_infos[0].currency, "USD");
        assert_eq!(balance.balance_infos[0].total_balance, "12.34");
    }

    #[test]
    fn derived_endpoints_follow_a_chat_completions_override() {
        let overridden = DeepSeekProvider::with_endpoint(
            "test-key",
            "https://proxy.example.invalid/v1/chat/completions",
        )
        .unwrap();
        assert_eq!(
            overridden.models_endpoint(),
            "https://proxy.example.invalid/v1/models"
        );
        assert_eq!(
            overridden.balance_endpoint(),
            "https://proxy.example.invalid/v1/user/balance"
        );

        let unshaped =
            DeepSeekProvider::with_endpoint("test-key", "https://example.invalid").unwrap();
        assert_eq!(unshaped.models_endpoint(), DEEPSEEK_MODELS_ENDPOINT);
        assert_eq!(unshaped.balance_endpoint(), DEEPSEEK_USER_BALANCE_ENDPOINT);
    }

    #[test]
    fn deepseek_response_parsing_surfaces_reasoning_content() {
        let provider_id = ProviderId::new("deepseek").unwrap();
        let fallback = ModelId::new("deepseek-v4-pro").unwrap();
        let body = r#"{"choices":[{"finish_reason":"stop","message":{"content":"Answer.","reasoning_content":"Chain of thought."}}]}"#;

        let response = parse_deepseek_chat_response(200, body, &provider_id, &fallback).unwrap();

        assert_eq!(response.content, "Answer.");
        assert_eq!(
            response.reasoning_content.as_deref(),
            Some("Chain of thought.")
        );

        let without = r#"{"choices":[{"finish_reason":"stop","message":{"content":"Answer."}}]}"#;
        let response = parse_deepseek_chat_response(200, without, &provider_id, &fallback).unwrap();
        assert_eq!(response.reasoning_content, None);
    }

    #[test]
    fn deepseek_chat_stream_accumulates_content_reasoning_model_and_usage() {
        let mut content = String::new();
        let mut reasoning_content = String::new();
        let mut finish_reason = None;
        let mut model_id = ModelId::new("fallback-model").unwrap();
        let mut usage = None;
        let mut deltas = Vec::new();

        apply_deepseek_chat_stream_data(
            r#"{"choices":[{"delta":{"reasoning_content":"think"},"finish_reason":null}],"model":"deepseek-v4-pro"}"#,
            &mut content,
            &mut reasoning_content,
            &mut finish_reason,
            &mut model_id,
            &mut usage,
            &mut |delta| deltas.push(delta),
        )
        .unwrap();
        apply_deepseek_chat_stream_data(
            r#"{"choices":[{"delta":{"content":"Hello"},"finish_reason":null}]}"#,
            &mut content,
            &mut reasoning_content,
            &mut finish_reason,
            &mut model_id,
            &mut usage,
            &mut |delta| deltas.push(delta),
        )
        .unwrap();
        apply_deepseek_chat_stream_data(
            r#"{"choices":[{"delta":{"content":" world"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}}"#,
            &mut content,
            &mut reasoning_content,
            &mut finish_reason,
            &mut model_id,
            &mut usage,
            &mut |delta| deltas.push(delta),
        )
        .unwrap();

        // The streamed `model` overrides the fallback, deltas accumulate in order,
        // and the final finish_reason plus usage are captured.
        assert_eq!(model_id.as_str(), "deepseek-v4-pro");
        assert_eq!(content, "Hello world");
        assert_eq!(reasoning_content, "think");
        assert_eq!(finish_reason.as_deref(), Some("stop"));
        assert_eq!(usage.as_ref().unwrap().total_tokens, Some(7));
        assert_eq!(deltas.len(), 3);
        assert_eq!(deltas[0].reasoning_content.as_deref(), Some("think"));
        assert_eq!(deltas[1].content.as_deref(), Some("Hello"));
    }

    #[test]
    fn deepseek_agent_stream_assembles_tool_call_deltas() {
        let mut content = String::new();
        let mut reasoning_content = String::new();
        let mut tool_calls = BTreeMap::new();
        let mut finish_reason = None;
        let mut usage = None;
        let mut deltas = Vec::new();

        apply_deepseek_agent_stream_data(
            r#"{"choices":[{"delta":{"reasoning_content":"thinking","tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"path\""}}]},"finish_reason":null}]}"#,
            &mut content,
            &mut reasoning_content,
            &mut tool_calls,
            &mut finish_reason,
            &mut usage,
            &mut |delta| deltas.push(delta),
        )
        .unwrap();
        apply_deepseek_agent_stream_data(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":\"src/lib.rs\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":5,"completion_tokens":3,"prompt_cache_hit_tokens":4,"prompt_cache_miss_tokens":1,"total_tokens":8}}"#,
            &mut content,
            &mut reasoning_content,
            &mut tool_calls,
            &mut finish_reason,
            &mut usage,
            &mut |delta| deltas.push(delta),
        )
        .unwrap();

        let step = finish_deepseek_agent_stream(
            content,
            reasoning_content,
            tool_calls,
            finish_reason,
            usage,
        )
        .unwrap();

        assert_eq!(
            step.assistant_message.reasoning_content.as_deref(),
            Some("thinking")
        );
        assert_eq!(
            step.usage.as_ref().unwrap().prompt_cache_hit_tokens,
            Some(4)
        );
        match step.result {
            AgentStepResult::ToolCalls(calls) => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].id, "call_1");
                assert_eq!(calls[0].name, "read_file");
                assert_eq!(calls[0].arguments, r#"{"path":"src/lib.rs"}"#);
            }
            AgentStepResult::Text(_) => panic!("expected streamed tool call"),
        }
        assert_eq!(deltas[0].reasoning_content.as_deref(), Some("thinking"));
    }

    #[test]
    fn deepseek_agent_response_keeps_narration_alongside_tool_calls() {
        let body = r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"Creating the file now.","reasoning_content":"plan","tool_calls":[{"id":"call_1","function":{"name":"write_file","arguments":"{\"path\":\"a.txt\",\"content\":\"hi\"}"}}]}}],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}"#;

        let step = parse_deepseek_agent_response(200, body).unwrap();

        assert_eq!(
            step.assistant_message.content.as_deref(),
            Some("Creating the file now.")
        );
        assert_eq!(
            step.assistant_message.reasoning_content.as_deref(),
            Some("plan")
        );
        assert_eq!(step.usage.unwrap().total_tokens, Some(8));
        match step.result {
            AgentStepResult::ToolCalls(calls) => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].name, "write_file");
            }
            AgentStepResult::Text(_) => panic!("expected tool calls"),
        }

        // Empty content is normalized to None so history stays tidy.
        let empty = r#"{"choices":[{"finish_reason":"tool_calls","message":{"content":"","tool_calls":[{"id":"c","function":{"name":"read_file","arguments":"{}"}}]}}]}"#;
        assert_eq!(
            parse_deepseek_agent_response(200, empty)
                .unwrap()
                .assistant_message
                .content,
            None
        );
    }

    #[test]
    fn deepseek_agent_response_maps_non_200_and_malformed_bodies() {
        let auth =
            parse_deepseek_agent_response(401, r#"{"error":{"message":"bad key"}}"#).unwrap_err();
        let malformed = parse_deepseek_agent_response(200, r#"{"choices":[]}"#).unwrap_err();

        assert!(matches!(auth, ProviderError::AuthenticationFailed(_)));
        assert!(matches!(malformed, ProviderError::MalformedResponse(_)));
    }

    #[test]
    fn deepseek_agent_stream_keeps_narration_alongside_tool_calls() {
        let mut tool_calls = BTreeMap::new();
        tool_calls.insert(
            0,
            ToolCallAccumulator {
                id: Some("call_1".to_owned()),
                name: "read_file".to_owned(),
                arguments: "{}".to_owned(),
            },
        );

        let step = finish_deepseek_agent_stream(
            "Let me look first.".to_owned(),
            String::new(),
            tool_calls,
            Some("tool_calls".to_owned()),
            None,
        )
        .unwrap();

        assert_eq!(
            step.assistant_message.content.as_deref(),
            Some("Let me look first.")
        );
        assert!(matches!(step.result, AgentStepResult::ToolCalls(_)));
    }

    #[test]
    fn deepseek_user_id_validation_matches_api_contract() {
        let options = DeepSeekRequestOptions::default()
            .with_user_id("safe-user_123")
            .unwrap();
        assert_eq!(options.user_id.as_deref(), Some("safe-user_123"));

        let invalid = DeepSeekRequestOptions::default().with_user_id("unsafe user");
        assert!(invalid.is_err());
    }

    #[test]
    fn deepseek_response_parsing_rejects_malformed_response() {
        let provider_id = ProviderId::new("deepseek").unwrap();
        let model_id = ModelId::new("deepseek-v4-pro").unwrap();
        let body = r#"{"choices":[{"message":{},"finish_reason":"stop"}]}"#;

        let error = parse_deepseek_chat_response(200, body, &provider_id, &model_id).unwrap_err();

        assert!(matches!(error, ProviderError::MalformedResponse(_)));
        assert!(error.to_string().contains("message.content"));
    }

    #[test]
    fn deepseek_non_200_responses_are_explicit() {
        let provider_id = ProviderId::new("deepseek").unwrap();
        let model_id = ModelId::new("deepseek-v4-pro").unwrap();

        let auth = parse_deepseek_chat_response(
            401,
            r#"{"error":{"message":"invalid auth"}}"#,
            &provider_id,
            &model_id,
        )
        .unwrap_err();
        let rate = parse_deepseek_chat_response(
            429,
            r#"{"error":{"message":"slow down"}}"#,
            &provider_id,
            &model_id,
        )
        .unwrap_err();
        let generic =
            parse_deepseek_chat_response(500, "server error", &provider_id, &model_id).unwrap_err();

        assert!(matches!(auth, ProviderError::AuthenticationFailed(_)));
        assert!(auth.to_string().contains("authentication failed"));
        assert!(matches!(rate, ProviderError::RateLimited(_)));
        assert!(rate.to_string().contains("rate limit"));
        assert!(matches!(
            generic,
            ProviderError::HttpStatus { status: 500, .. }
        ));
        assert!(generic.to_string().contains("HTTP 500"));
    }

    #[test]
    fn empty_provider_catalog_returns_empty_summaries() {
        let catalog = ProviderCatalog::empty();

        assert!(catalog.summaries(&[]).is_empty());
    }

    #[test]
    fn built_in_catalog_lists_deepseek_first_with_its_default_model() {
        let catalog = ProviderCatalog::built_in();
        let deepseek = catalog.providers().first().unwrap();

        assert_eq!(deepseek.id().as_str(), "deepseek");
        assert_eq!(deepseek.display_name(), "DeepSeek");
        assert_eq!(
            deepseek.default_model().unwrap().as_str(),
            DEEPSEEK_DEFAULT_MODEL
        );
        assert!(deepseek
            .models()
            .iter()
            .any(|model| model.as_str() == DEEPSEEK_FLASH_MODEL));
        assert!(!deepseek
            .models()
            .iter()
            .any(|model| model.as_str() == "deepseek-v4-flash"));
        assert!(deepseek.capabilities().tool_calls);
    }

    #[test]
    fn legacy_model_names_map_to_current_api_names() {
        assert_eq!(
            canonical_deepseek_model_id("deepseek-v4-flash"),
            "deepseek-flash"
        );
        assert_eq!(
            canonical_deepseek_model_id(" DeepSeek-V4-Flash-Vision-Exp "),
            "deepseek-flash"
        );
        assert_eq!(
            canonical_deepseek_model_id("deepseek-chat"),
            "deepseek-flash"
        );
        assert_eq!(
            canonical_deepseek_model_id("deepseek-reasoner"),
            "deepseek-flash"
        );
        assert_eq!(
            canonical_deepseek_model_id("deepseek-v4-pro"),
            "deepseek-v4-pro"
        );
        assert_eq!(
            canonical_deepseek_model_id("deepseek-v5-pro"),
            "deepseek-v5-pro"
        );
        assert_eq!(
            deepseek_model_display_name("deepseek-v4-flash"),
            Some("DeepSeek V4.1 Flash")
        );
        assert_eq!(
            deepseek_model_display_name("deepseek-v4-pro"),
            Some("DeepSeek V4 Pro")
        );
        assert_eq!(deepseek_model_display_name("other"), None);
    }

    #[test]
    fn reasoning_effort_covers_low_high_max_and_api_aliases() {
        assert_eq!(DeepSeekReasoningEffort::Low.as_str(), "low");
        assert_eq!(
            DeepSeekReasoningEffort::Low.next(),
            DeepSeekReasoningEffort::High
        );
        assert_eq!(
            DeepSeekReasoningEffort::High.next(),
            DeepSeekReasoningEffort::Max
        );
        assert_eq!(
            DeepSeekReasoningEffort::Max.next(),
            DeepSeekReasoningEffort::Low
        );
        assert_eq!(
            DeepSeekReasoningEffort::parse("minimal"),
            Some(DeepSeekReasoningEffort::Low)
        );
        assert_eq!(
            DeepSeekReasoningEffort::parse("XHIGH"),
            Some(DeepSeekReasoningEffort::High)
        );
        assert_eq!(
            DeepSeekReasoningEffort::parse("ultra"),
            Some(DeepSeekReasoningEffort::Max)
        );
        assert_eq!(DeepSeekReasoningEffort::parse("none"), None);
    }

    #[test]
    fn agent_requests_use_current_model_names_max_tokens_and_null_tool_only_content() {
        let mut tool_turn = AgentMessage::assistant("unused");
        tool_turn.content = None;
        tool_turn.reasoning_content = Some("plan".to_owned());
        tool_turn.tool_calls = Some(vec![ToolCall {
            id: "call_1".to_owned(),
            name: "read_file".to_owned(),
            arguments: "{}".to_owned(),
        }]);
        let request = deepseek_agent_request(
            &ModelId::new("deepseek-v4-flash").unwrap(),
            &[
                AgentMessage::user("go"),
                tool_turn,
                AgentMessage::tool("call_1", "ok"),
            ],
            &[],
            &DeepSeekRequestOptions::default()
                .with_thinking_mode(DeepSeekThinkingMode::Disabled)
                .with_reasoning_effort(DeepSeekReasoningEffort::Low),
            false,
        );
        let json = serde_json::to_value(request).unwrap();

        assert_eq!(json["model"], "deepseek-flash");
        assert_eq!(json["max_tokens"], DEFAULT_MAX_TOKENS);
        assert!(json["max_tokens"].as_u64().unwrap() <= u64::from(DEEPSEEK_MAX_OUTPUT_TOKENS));
        assert_eq!(json["reasoning_effort"], "low");
        assert_eq!(json["thinking"]["type"], "disabled");
        let messages = json["messages"].as_array().unwrap();
        assert!(messages[1]["content"].is_null());
        assert!(messages[1].as_object().unwrap().contains_key("content"));
        assert_eq!(messages[1]["reasoning_content"], "plan");
        assert!(!messages[2]
            .as_object()
            .unwrap()
            .contains_key("reasoning_content"));
    }

    #[test]
    fn balance_and_transient_errors_are_classified() {
        assert!(matches!(
            map_deepseek_error_status(402, r#"{"error":{"message":"Insufficient Balance"}}"#),
            ProviderError::InsufficientBalance(detail) if detail == "Insufficient Balance"
        ));
        let balance = ProviderError::InsufficientBalance("Insufficient Balance".to_owned());
        assert!(balance.to_string().contains(DEEPSEEK_TOP_UP_URL));
        assert!(!balance.is_transient());
        assert!(!ProviderError::AuthenticationFailed("x".to_owned()).is_transient());
        assert!(!ProviderError::HttpStatus {
            detail: String::new(),
            status: 400
        }
        .is_transient());
        assert!(!ProviderError::HttpStatus {
            detail: String::new(),
            status: 422
        }
        .is_transient());
        assert!(ProviderError::HttpStatus {
            detail: String::new(),
            status: 503
        }
        .is_transient());
        assert!(ProviderError::RateLimited("busy".to_owned()).is_transient());
        assert!(ProviderError::HttpTransport("reset".to_owned()).is_transient());
        assert!(ProviderError::StreamInterrupted("eof".to_owned()).is_transient());
        assert!(ProviderError::GenerationFailed("x".to_owned()).is_transient());
        assert!(!ProviderError::GenerationInterrupted("x".to_owned()).is_transient());
    }

    #[test]
    fn agent_responses_keep_finish_reason_and_tool_calls_cut_off_by_length() {
        let body = r#"{"choices":[{"finish_reason":"length","message":{"content":"","reasoning_content":"r","tool_calls":[{"id":"call_9","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"a.rs\",\"content\":\"fn ma"}}]}}]}"#;
        let step = parse_deepseek_agent_response(200, body).unwrap();

        assert!(step.hit_output_limit());
        assert!(!step.interrupted_by_server());
        match step.result {
            AgentStepResult::ToolCalls(calls) => assert_eq!(calls[0].name, "write_file"),
            AgentStepResult::Text(text) => panic!("expected tool calls, got text {text:?}"),
        }

        let interrupted = r#"{"choices":[{"finish_reason":"insufficient_system_resource","message":{"content":"partial"}}]}"#;
        assert!(parse_deepseek_agent_response(200, interrupted)
            .unwrap()
            .interrupted_by_server());
    }

    #[test]
    fn errors_reported_inside_a_200_body_or_stream_chunk_surface_as_generation_failures() {
        let body = r#"{"error":{"message":"service busy","type":"server_error"}}"#;
        assert!(matches!(
            parse_deepseek_agent_response(200, body),
            Err(ProviderError::GenerationFailed(detail)) if detail == "server_error: service busy"
        ));

        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();
        let mut finish = None;
        let mut usage = None;
        let result = apply_deepseek_agent_stream_data(
            r#"{"error":{"message":"overloaded"}}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
            &mut finish,
            &mut usage,
            &mut |_| {},
        );
        assert!(
            matches!(result, Err(ProviderError::GenerationFailed(detail)) if detail == "overloaded")
        );
    }

    #[test]
    fn streamed_tool_calls_without_a_name_or_id_still_produce_a_step() {
        let mut calls = BTreeMap::new();
        calls.insert(
            0,
            ToolCallAccumulator {
                id: None,
                name: String::new(),
                arguments: "{}".to_owned(),
            },
        );
        let step = finish_deepseek_agent_stream(
            String::new(),
            String::new(),
            calls,
            Some("tool_calls".to_owned()),
            None,
        )
        .unwrap();
        match step.result {
            AgentStepResult::ToolCalls(calls) => {
                assert_eq!(calls[0].name, "");
                assert!(calls[0].id.starts_with("call_raptor_"));
            }
            AgentStepResult::Text(text) => panic!("expected a tool call, got {text:?}"),
        }
        assert_ne!(fallback_tool_call_id(), fallback_tool_call_id());
    }

    #[test]
    fn backoff_grows_with_jitter_and_honours_a_capped_retry_after() {
        let first = backoff_delay(1, None);
        assert!(first >= RETRY_BASE_DELAY && first <= RETRY_BASE_DELAY.mul_f64(1.25));
        let late = backoff_delay(20, None);
        assert!(late >= RETRY_MAX_DELAY && late <= RETRY_MAX_DELAY.mul_f64(1.25));
        assert_eq!(
            backoff_delay(1, Some(Duration::from_secs(90))),
            Duration::from_secs(90)
        );
        assert_eq!(
            backoff_delay(1, Some(Duration::from_secs(900))),
            RETRY_AFTER_CEILING
        );
        assert_eq!(attempts_for_status(429), MAX_ATTEMPTS_WHEN_BUSY);
        assert_eq!(attempts_for_status(503), MAX_ATTEMPTS_WHEN_BUSY);
        assert_eq!(attempts_for_status(500), MAX_ATTEMPTS);
    }
}
