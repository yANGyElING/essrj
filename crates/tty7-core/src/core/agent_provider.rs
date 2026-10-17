//! A place an agent's requests can be pointed at: an official API, or one of
//! the relay gateways ("中转站") that re-expose several vendors behind one
//! OpenAI-shaped endpoint.
//!
//! tty7 never calls these itself for inference — it starts a CLI in a pane and
//! the CLI does the talking. A provider record exists to do two things: ask the
//! endpoint what models it offers, and hand a spawned pane the environment that
//! points its CLI at the same place.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What an endpoint speaks.
///
/// This decides which environment variables a pane pointed at the provider
/// needs — it is *not* about the model-list call, which is the same
/// `GET {base_url}/models` either way. A relay that re-exposes Anthropic's
/// Messages shape wants a client configured the way `claude` expects; one
/// speaking OpenAI's wants the OpenAI variables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiFormat {
    /// `POST /v1/chat/completions` — what nearly every relay speaks.
    #[default]
    OpenAiChat,
    /// `POST /v1/responses`.
    OpenAiResponses,
    /// `POST /v1/messages`.
    AnthropicMessages,
}

impl ApiFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAiChat => "OpenAI Chat Completions",
            Self::OpenAiResponses => "OpenAI Response API",
            Self::AnthropicMessages => "Anthropic Messages",
        }
    }

    /// The `(base-url variable, api-key variable)` a CLI of this shape reads.
    ///
    /// These are the documented override points for the official CLIs, which is
    /// why pointing a pane at a relay is an environment change rather than an
    /// edit to somebody's config file: it is scoped to the one process, it
    /// leaves nothing behind, and it never writes a key into a working tree.
    pub fn env_vars(self) -> (&'static str, &'static str) {
        match self {
            Self::OpenAiChat | Self::OpenAiResponses => ("OPENAI_BASE_URL", "OPENAI_API_KEY"),
            Self::AnthropicMessages => ("ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY"),
        }
    }

    pub const ALL: &'static [Self] = &[
        Self::OpenAiChat,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
    ];

    /// The Pi wire shape this format maps to: the `api` string Pi's
    /// `registerProvider` expects when the bridge registers a pane-local
    /// provider (bridge protocol v2). tty7's enum names are its own; these
    /// are Pi's.
    pub fn pi_api(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai-completions",
            Self::OpenAiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
        }
    }

    /// The variable that names the model, where one is documented.
    ///
    /// `ANTHROPIC_MODEL` is documented by Claude Code as overriding its `model`
    /// setting, with `--model` still winning for a single session — exactly the
    /// layering this picker wants: tty7 states a default, the command line can
    /// still override it.
    ///
    /// `None` for the OpenAI shapes on purpose. No equivalent is documented
    /// that this was able to verify, and exporting a variable on a guess is
    /// worse than exporting nothing: if some CLI does read it, it would
    /// silently override a model the user chose elsewhere.
    pub fn model_var(self) -> Option<&'static str> {
        match self {
            Self::AnthropicMessages => Some("ANTHROPIC_MODEL"),
            Self::OpenAiChat | Self::OpenAiResponses => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingProfile {
    Responses,
    Chat,
    OpenRouter,
    Zai,
    Qwen,
    DeepSeek,
    AnthropicBudget,
    AnthropicAdaptive,
}

impl ThinkingProfile {
    pub fn api(self) -> ApiFormat {
        match self {
            Self::Responses => ApiFormat::OpenAiResponses,
            Self::AnthropicBudget | Self::AnthropicAdaptive => ApiFormat::AnthropicMessages,
            _ => ApiFormat::OpenAiChat,
        }
    }

    pub fn toggle_only(self) -> bool {
        matches!(self, Self::Zai | Self::Qwen | Self::DeepSeek)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ThinkingOverride {
    Disabled,
    Template {
        provider: String,
        model: String,
        api: ApiFormat,
    },
    Custom {
        profile: ThinkingProfile,
        levels: Vec<String>,
    },
}

impl ThinkingOverride {
    pub fn valid_for(&self, format: ApiFormat) -> bool {
        const LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];
        match self {
            Self::Disabled => true,
            Self::Template {
                provider,
                model,
                api,
            } => {
                *api == format
                    && !provider.trim().is_empty()
                    && !model.trim().is_empty()
                    && provider.trim() == provider
                    && model.trim() == model
                    && !provider.chars().chain(model.chars()).any(char::is_control)
            }
            Self::Custom { profile, levels } => {
                profile.api() == format
                    && levels.len() >= 2
                    && levels.iter().any(|l| l == "off")
                    && levels.iter().all(|l| LEVELS.contains(&l.as_str()))
                    && levels
                        .iter()
                        .enumerate()
                        .all(|(i, l)| !levels[..i].contains(l))
                    && (!profile.toggle_only()
                        || (levels.len() == 2 && levels.iter().any(|l| l == "high")))
            }
        }
    }
}

/// One configured endpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentProvider {
    /// Stable across renames, because `Config::agent_provider` points at it.
    #[serde(default = "new_id")]
    pub id: Uuid,
    pub name: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub compression_threshold: CompressionThreshold,
    /// Missing in older records: retain the bridge's original 64,000 limit.
    #[serde(default = "default_max_output")]
    pub max_output: u64,
    /// Which entry of [`BUILTIN_PROVIDERS`] this record *is*, or `None` for one
    /// the user added.
    ///
    /// A built-in is the vendor's own configuration: tty7 ships its endpoint,
    /// format, context and line-up, and the settings page shows all of that
    /// read-only. The moment any of it needs changing the record is no longer
    /// the official provider — it is a custom one — which is what "save as
    /// custom" produces. Keeping the distinction in the record rather than in
    /// the UI is what lets [`seed_builtins`] refresh a vendor's endpoint when
    /// tty7 updates without touching anything the user typed.
    #[serde(default)]
    pub builtin: Option<String>,
    /// Which mark to draw for this provider — a key into [`PROVIDER_ICONS`],
    /// empty for none. Empty falls back to [`AgentProvider::mark`], so a
    /// provider without a chosen icon still gets a tile rather than a hole.
    #[serde(default)]
    pub icon: String,
    /// Where a human goes to read the docs or top up credit. Display only —
    /// never called.
    #[serde(default)]
    pub homepage: String,
    /// The API root, without a trailing `/models`, e.g. `https://host/v1`.
    #[serde(default)]
    pub base_url: String,
    /// Cleartext, by explicit choice: this keeps `config.json` self-contained
    /// and portable. `Config::save` writes the file 0600 on Unix because of it.
    /// The keychain half of `core::keychain` remains the alternative if that
    /// tradeoff is ever revisited.
    #[serde(default)]
    pub api_key: String,
    #[serde(default, deserialize_with = "crate::core::config::de_lenient")]
    pub format: ApiFormat,
    /// The requested context budget (`1m`, `200k`, or an absolute token count).
    /// Unknown legacy values survive editing, but cannot be activated.
    ///
    /// A free string rather than an enum because the form is a fixed set of
    /// buckets ([`CONTEXTS`]) but a config written by hand — or by an older
    /// build — may say anything, and a value this app cannot show is still a
    /// value it must not silently destroy. The settings page draws an unknown
    /// value in a trailing cell of its own rather than dropping it.
    #[serde(default)]
    pub context: String,
    /// What the picker shows when the live query has not run, has failed, or
    /// came back empty.
    ///
    /// Not a cache of the last successful query: it is the answer to "this
    /// endpoint is unreachable, now what". Seeded from a preset or typed by
    /// hand, and it is the only list a relay without a working `/models` route
    /// will ever show.
    #[serde(default)]
    pub models: Vec<String>,
    /// Which of them the sidebar's picker actually shows — the user's checked
    /// set from the settings page's model panel (`visible_models` there).
    ///
    /// `None` while the provider has never been curated: the picker then
    /// falls back to [`models`](Self::models), so an upgrade changes nothing
    /// until the user checks something. `Some(v)` is the curation proper —
    /// the picker draws exactly `v`, and `Some([])` (everything unchecked)
    /// hides the provider's group entirely. Do not materialize `None` on load.
    ///
    /// Deliberately not intersected with `models` or the live `/models`
    /// answer: a checked id the gateway never lists is still checkable (a
    /// relay often hides half its line-up), and the Pi catalog publishes the
    /// union so a hand-checked model routes from bare `pi` too.
    #[serde(default)]
    pub visible_models: Option<Vec<String>>,
    /// Missing entry means Auto; invalid declarations never fall back to Auto.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub thinking_overrides: BTreeMap<String, ThinkingOverride>,
}

fn new_id() -> Uuid {
    Uuid::new_v4()
}

fn default_enabled() -> bool {
    true
}

fn default_max_output() -> u64 {
    64_000
}

pub const NEW_PROVIDER_MAX_OUTPUT: u64 = 16_000;
pub const COMPRESSION_HEADROOM: u64 = 16_384;
/// The managed Node client must consume every token count without rounding.
pub const MAX_SAFE_TOKEN_COUNT: u64 = (1 << 53) - 1;

/// Serialized as `"auto"` or an absolute number of tokens, never a percentage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompressionThreshold {
    #[default]
    Auto,
    Absolute(u64),
}

impl Serialize for CompressionThreshold {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Absolute(tokens) => serializer.serialize_u64(*tokens),
        }
    }
}

impl<'de> Deserialize<'de> for CompressionThreshold {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ThresholdVisitor;
        impl serde::de::Visitor<'_> for ThresholdVisitor {
            type Value = CompressionThreshold;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("\"auto\" or an unsigned integer token count")
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(CompressionThreshold::Absolute(value))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value == "auto" {
                    Ok(CompressionThreshold::Auto)
                } else {
                    Err(E::invalid_value(serde::de::Unexpected::Str(value), &self))
                }
            }
        }
        deserializer.deserialize_any(ThresholdVisitor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderCapacityError {
    ContextInvalid,
    MaxOutputInvalid,
    NoCompressionBudget,
    ThresholdInvalid,
}

impl std::fmt::Display for ProviderCapacityError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::ContextInvalid => "context must be a positive integer token count, 200k, or 1m",
            Self::MaxOutputInvalid => "maximum output must be positive and smaller than context",
            Self::NoCompressionBudget => "context must exceed maximum output plus 16,384 tokens",
            Self::ThresholdInvalid => {
                "compression threshold must be positive and within the remaining context budget"
            }
        })
    }
}

impl std::error::Error for ProviderCapacityError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderCapacity {
    pub context_window: u64,
    pub max_output: u64,
    /// Largest permitted absolute threshold: C - O - 16,384.
    pub compression_budget: u64,
    /// Resolved threshold, including the automatic policy.
    pub compression_threshold: u64,
    /// Pi's native reserve setting: C - T.
    pub reserve_tokens: u64,
}

/// Only complete ASCII integers in Node's safe range and the two historical
/// bucket spellings are accepted. No decimals, scientific notation, partial
/// parses or fallback.
pub fn parse_context_tokens(value: &str) -> Option<u64> {
    let value = value.trim();
    if value.eq_ignore_ascii_case(CONTEXT_200K) {
        return Some(200_000);
    }
    if value.eq_ignore_ascii_case(CONTEXT_1M) {
        return Some(1_000_000);
    }
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|tokens| *tokens > 0 && *tokens <= MAX_SAFE_TOKEN_COUNT)
}

pub fn validate_provider_capacity(
    context: &str,
    threshold: CompressionThreshold,
    max_output: u64,
) -> Result<ProviderCapacity, ProviderCapacityError> {
    let context_window =
        parse_context_tokens(context).ok_or(ProviderCapacityError::ContextInvalid)?;
    if max_output == 0 || max_output > MAX_SAFE_TOKEN_COUNT || max_output >= context_window {
        return Err(ProviderCapacityError::MaxOutputInvalid);
    }
    let compression_budget = context_window
        .checked_sub(max_output)
        .and_then(|tokens| tokens.checked_sub(COMPRESSION_HEADROOM))
        .filter(|tokens| *tokens > 0)
        .ok_or(ProviderCapacityError::NoCompressionBudget)?;
    let compression_threshold = match threshold {
        CompressionThreshold::Auto => compression_budget,
        CompressionThreshold::Absolute(tokens)
            if tokens > 0 && tokens <= MAX_SAFE_TOKEN_COUNT && tokens <= compression_budget =>
        {
            tokens
        }
        CompressionThreshold::Absolute(_) => return Err(ProviderCapacityError::ThresholdInvalid),
    };
    Ok(ProviderCapacity {
        context_window,
        max_output,
        compression_budget,
        compression_threshold,
        reserve_tokens: context_window - compression_threshold,
    })
}

/// The context sizes the settings form offers, smallest first.
///
/// A stored value matching neither is kept and shown in a cell of its own;
/// legal absolute token counts are consumed without rounding to these buckets.
pub const CONTEXTS: &[&str] = &[CONTEXT_200K, CONTEXT_1M];

/// The two spellings [`CONTEXTS`] writes.
pub const CONTEXT_200K: &str = "200k";
pub const CONTEXT_1M: &str = "1m";

/// Which cell of [`CONTEXTS`] a stored value lights up, or `None` when it
/// matches none of them and the form has to show it as its own cell.
///
/// Case-insensitive because the free-text box this replaced accepted whatever
/// was typed, and `1M` was as likely as `1m`.
pub fn context_index(value: &str) -> Option<usize> {
    let value = value.trim();
    CONTEXTS.iter().position(|c| c.eq_ignore_ascii_case(value))
}

/// The marks a provider can be given, as `(key, label)`.
///
/// The key is both what [`AgentProvider::icon`] stores and the stem of the file
/// under `assets/icons/agents/`, so adding a vendor is one row here plus one
/// SVG. Order is the order the picker draws.
pub const PROVIDER_ICONS: &[(&str, &str)] = &[
    ("claude", "Claude"),
    ("openai", "OpenAI"),
    ("deepseek", "DeepSeek"),
    ("zhipu", "智谱 GLM"),
    ("kimi", "Kimi"),
    ("qwen", "Qwen"),
    ("gemini", "Gemini"),
    ("grok", "Grok"),
    ("copilot", "Copilot"),
    ("cursor", "Cursor"),
    ("codex", "Codex"),
    ("amp", "Amp"),
    ("droid", "Droid"),
    ("goose", "Goose"),
    ("opencode", "OpenCode"),
    // Pi is a CLI agent mark rather than a vendor, but it is in the picker
    // because a provider a user adds here is, in this build, most likely the
    // relay their pi-based agent talks to — and it is the icon a new provider
    // starts on ([`DEFAULT_PROVIDER_ICON`]).
    ("pi", "Pi"),
];

/// The mark a provider with no icon of its own starts on. Empty has always
/// meant "draw the two-letter monogram", so a default chosen here has to be an
/// explicit key — and the form applies it only where the record has nothing
/// yet, never over a mark the user picked.
pub const DEFAULT_PROVIDER_ICON: &str = "pi";

impl Default for AgentProvider {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: String::new(),
            enabled: default_enabled(),
            compression_threshold: CompressionThreshold::Auto,
            max_output: default_max_output(),
            builtin: None,
            icon: String::new(),
            homepage: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            format: ApiFormat::default(),
            context: String::new(),
            models: Vec::new(),
            visible_models: None,
            thinking_overrides: BTreeMap::new(),
        }
    }
}

impl AgentProvider {
    /// Whether tty7 ships this record's connection metadata.
    pub fn is_builtin(&self) -> bool {
        self.builtin.is_some()
    }

    /// Whether this endpoint was marked as the 1M-context variant.
    ///
    /// Case-insensitive because the old free-text box accepted whatever was
    /// typed, and `1M` was as likely as `1m`.
    pub fn is_1m_context(&self) -> bool {
        self.context.trim().eq_ignore_ascii_case(CONTEXT_1M)
    }

    /// The path of this provider's mark, or `None` to fall back to [`mark`].
    ///
    /// [`mark`]: AgentProvider::mark
    pub fn icon_path(&self) -> Option<String> {
        let key = self.icon.trim();
        PROVIDER_ICONS
            .iter()
            .any(|(k, _)| *k == key)
            .then(|| format!("icons/agents/{key}.svg"))
    }

    /// The two-letter mark the picker draws in a bordered tile. Derived rather
    /// than stored: a user naming a relay should not also have to invent a
    /// monogram for it.
    pub fn mark(&self) -> String {
        let letters: Vec<char> = self
            .name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .collect();
        if letters.is_empty() {
            return "··".to_string();
        }
        letters
            .iter()
            .flat_map(|c| c.to_uppercase())
            .collect::<String>()
    }

    /// Where to ask for the model list. `None` when no base URL is configured,
    /// which is the signal to skip the network entirely and use `models`.
    ///
    /// Anthropic base URLs are inconsistent about carrying the API version:
    /// the official endpoint in our built-ins ends in `/v1`, while Claude Code
    /// relays such as AgentRouter use the origin and let the client add `/v1`.
    /// Keep that inference base untouched and derive the catalogue path here.
    pub fn models_url(&self) -> Option<String> {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        let version = matches!(self.format, ApiFormat::AnthropicMessages) && !base.ends_with("/v1");
        Some(format!("{base}{}/models", if version { "/v1" } else { "" }))
    }

    /// The environment a pane needs to reach this provider. Empty when the
    /// record is not complete enough to point anything at — a half-filled
    /// provider must not inject a base URL with no key beside it, because that
    /// silently breaks a CLI that was working from its own configuration.
    pub fn pane_env(&self) -> Vec<(String, String)> {
        let base = self.base_url.trim();
        let key = self.api_key.trim();
        if !self.routable() {
            return Vec::new();
        }
        let (base_var, key_var) = self.format.env_vars();
        vec![
            (base_var.to_string(), base.to_string()),
            (key_var.to_string(), key.to_string()),
        ]
    }

    /// Request gate, independent of model curation. Unknown legacy capacity
    /// and disabled records remain stored, but must never reach a client.
    pub fn routable(&self) -> bool {
        self.enabled
            && is_http_url(self.base_url.trim())
            && !self.api_key.trim().is_empty()
            && self.capacity().is_ok()
            && self.valid_thinking_overrides()
    }

    pub fn valid_thinking_overrides(&self) -> bool {
        self.thinking_overrides.iter().all(|(model, declaration)| {
            !model.is_empty()
                && model.trim() == model
                && !model.chars().any(char::is_control)
                && declaration.valid_for(self.format)
        })
    }

    pub fn capacity(&self) -> Result<ProviderCapacity, ProviderCapacityError> {
        validate_provider_capacity(&self.context, self.compression_threshold, self.max_output)
    }

    /// Use before enabling a record or selecting it as an active route.
    pub fn validate_activation(&self) -> Result<ProviderCapacity, ProviderFormError> {
        if !self.enabled {
            return Err(ProviderFormError::Disabled);
        }
        if self.name.trim().is_empty() {
            return Err(ProviderFormError::NameRequired);
        }
        if !is_http_url(self.base_url.trim()) {
            return Err(ProviderFormError::BaseUrlNotHttp);
        }
        if self.api_key.trim().is_empty() {
            return Err(ProviderFormError::ApiKeyRequired);
        }
        if !self
            .picker_models()
            .iter()
            .any(|model| !model.trim().is_empty())
        {
            return Err(ProviderFormError::ModelRequired);
        }
        if !self.valid_thinking_overrides() {
            return Err(ProviderFormError::ThinkingInvalid);
        }
        self.capacity().map_err(ProviderFormError::Capacity)
    }

    /// The models the sidebar's picker draws for this provider: the checked
    /// set, or — while never curated — the typed/preset `models` list as the
    /// fallback the app has always shown. Never the live `/models` answer:
    /// the menu is the user's curation, not a query.
    ///
    /// Callers trim and drop blanks themselves (the config may be hand-edited);
    /// this only picks which list is authoritative.
    pub fn picker_models(&self) -> &[String] {
        self.visible_models.as_deref().unwrap_or(&self.models)
    }

    /// Strictly parsed tokens, with no fallback for unknown legacy strings.
    pub fn context_window_tokens(&self) -> Option<u64> {
        parse_context_tokens(&self.context)
    }

    /// Full UUID identity is independent of editable names and builtin keys.
    pub fn pi_provider_id(&self) -> String {
        format!("tty7-{}", self.id)
    }

    /// The pane-local model file payload (bridge protocol v2): the whole
    /// route — provider id, endpoint, key, wire shape, window — so the
    /// bridge can register the provider inside the Pi process and switch
    /// to it. The sidebar's choice is the routing authority; Pi's own
    /// provider table is never consulted for it. `None` when the record
    /// is not routable, so a half-filled provider is simply never written.
    /// An empty model is permitted for a shared provider registration snapshot;
    /// the pane-local selection layer must require a nonempty model id.
    pub fn pi_model_payload(&self, model: &str) -> Option<String> {
        if !self.routable() {
            return None;
        }
        let capacity = self.capacity().ok()?;
        Some(
            serde_json::json!({
                "v": 2,
                "provider": self.pi_provider_id(),
                "providerUuid": self.id,
                "enabled": self.enabled,
                "id": model,
                "name": model,
                "baseUrl": self.base_url.trim(),
                "apiKey": self.api_key.trim(),
                "api": self.format.pi_api(),
                "contextWindow": capacity.context_window,
                "compressionThreshold": self.compression_threshold,
                "compressionThresholdTokens": capacity.compression_threshold,
                "maxOutput": self.max_output,
                "maxTokens": self.max_output,
                "reserveTokens": capacity.reserve_tokens,
                "thinkingOverrides": self.thinking_overrides,
                "builtin": self.builtin.as_deref().filter(|id| builtin(id).is_some_and(|preset| {
                    self.format == preset.format && self.base_url.trim().trim_end_matches('/') == preset.base_url.trim_end_matches('/')
                })),
            })
            .to_string(),
        )
    }
}

/// Why a typed provider form cannot be saved yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderFormError {
    NameRequired,
    /// A base URL was typed but is not an absolute http(s) URL. Empty is fine —
    /// that just means "no live model query for this one".
    BaseUrlNotHttp,
    ApiKeyRequired,
    ModelRequired,
    Disabled,
    Capacity(ProviderCapacityError),
    ThinkingInvalid,
}

/// The provider form as plain text, lifted out of the `InputState` entities it
/// lives in.
///
/// Same split the SSH profile form uses, for the same reason: the rules that
/// turn typed text into a record are the part worth testing, and a GPUI entity
/// is not something a unit test can hand them. The window layer's job stops at
/// reading the strings out.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderDraft {
    /// `None` for a provider being added, so saving cannot silently overwrite
    /// an existing one.
    pub id: Option<Uuid>,
    /// Carried through untouched. A draft never converts one kind into the
    /// other: a built-in's form cannot reach these fields at all, and "save as
    /// custom" builds a fresh record with `builtin: None` rather than editing
    /// this one.
    pub builtin: Option<String>,
    pub name: String,
    pub enabled: bool,
    pub compression_threshold: CompressionThreshold,
    pub max_output: u64,
    pub icon: String,
    pub homepage: String,
    pub base_url: String,
    pub api_key: String,
    pub format: ApiFormat,
    /// One of [`CONTEXTS`], or whatever the stored record already said when it
    /// matched none of them — the form shows an unrecognised value in a cell of
    /// its own so it survives a save it was not involved in.
    pub context: String,
    /// One model per line, which is how a human pastes a list.
    pub models: String,
    /// The curation, verbatim from the checkbox panel: which of the candidates
    /// the sidebar shows. `None` while never curated, `Some([])` when the
    /// user checked nothing — two different states the record must keep apart.
    pub visible_models: Option<Vec<String>>,
    pub thinking_overrides: BTreeMap<String, ThinkingOverride>,
}

impl Default for ProviderDraft {
    fn default() -> Self {
        Self::of(&AgentProvider {
            context: CONTEXT_200K.to_string(),
            ..AgentProvider::default()
        })
        .without_id()
    }
}

impl ProviderDraft {
    fn without_id(mut self) -> Self {
        self.id = None;
        self
    }

    pub fn of(p: &AgentProvider) -> Self {
        Self {
            id: Some(p.id),
            builtin: p.builtin.clone(),
            name: p.name.clone(),
            enabled: p.enabled,
            compression_threshold: p.compression_threshold,
            max_output: p.max_output,
            icon: p.icon.clone(),
            homepage: p.homepage.clone(),
            base_url: p.base_url.clone(),
            api_key: p.api_key.clone(),
            format: p.format,
            context: p.context.clone(),
            models: p.models.join("\n"),
            visible_models: p.visible_models.clone(),
            thinking_overrides: p.thinking_overrides.clone(),
        }
    }

    /// Validate a settings save against its actual stored predecessor. Enabled
    /// records require a complete route; only unchanged, unparseable or oversized
    /// legacy capacity may be preserved without activation.
    pub fn validate_for_save(
        &self,
        previous: Option<&AgentProvider>,
    ) -> Result<AgentProvider, ProviderFormError> {
        let candidate = self.validate()?;
        if candidate.context_window_tokens().is_none() || self.has_oversized_capacity() {
            let unchanged_legacy = previous.is_some_and(|old| {
                self.id == Some(old.id)
                    && self.context == old.context
                    && self.compression_threshold == old.compression_threshold
                    && self.max_output == old.max_output
                    && (!self.enabled || old.enabled)
            });
            if (self.enabled || self.has_oversized_capacity()) && !unchanged_legacy {
                return Err(ProviderFormError::Capacity(
                    candidate.capacity().unwrap_err(),
                ));
            }
        } else if candidate.enabled {
            candidate.validate_activation()?;
        }
        Ok(candidate)
    }

    /// The typed form as a record, or the first reason it is not one yet.
    ///
    /// Storage validation is separate from activation: disabled incomplete
    /// drafts and unparseable or oversized legacy capacity can be preserved. Call
    /// `validate_activation` when enabling or selecting the saved candidate.
    pub fn validate(&self) -> Result<AgentProvider, ProviderFormError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(ProviderFormError::NameRequired);
        }
        let base_url = self.base_url.trim();
        if !base_url.is_empty() && !is_http_url(base_url) {
            return Err(ProviderFormError::BaseUrlNotHttp);
        }
        match validate_provider_capacity(&self.context, self.compression_threshold, self.max_output)
        {
            Ok(_) => {}
            Err(ProviderCapacityError::ContextInvalid) if self.id.is_some() || !self.enabled => {}
            Err(_) if self.id.is_some() && self.has_oversized_capacity() => {}
            Err(error) => return Err(ProviderFormError::Capacity(error)),
        }
        if !self.thinking_overrides.iter().all(|(model, declaration)| {
            !model.is_empty()
                && model.trim() == model
                && !model.chars().any(char::is_control)
                && declaration.valid_for(self.format)
        }) {
            return Err(ProviderFormError::ThinkingInvalid);
        }
        Ok(AgentProvider {
            id: self.id.unwrap_or_else(new_id),
            name: name.to_string(),
            enabled: self.enabled,
            compression_threshold: self.compression_threshold,
            max_output: self.max_output,
            builtin: self.builtin.clone(),
            icon: self.icon.trim().to_string(),
            homepage: self.homepage.trim().to_string(),
            base_url: base_url.to_string(),
            api_key: self.api_key.trim().to_string(),
            format: self.format,
            context: self.context.clone(),
            models: parse_models(&self.models),
            visible_models: self.visible_models.as_ref().map(|list| clean_checked(list)),
            thinking_overrides: self.thinking_overrides.clone(),
        })
    }

    fn has_oversized_capacity(&self) -> bool {
        self.context
            .trim()
            .parse::<u64>()
            .is_ok_and(|tokens| tokens > MAX_SAFE_TOKEN_COUNT)
            || self.max_output > MAX_SAFE_TOKEN_COUNT
            || matches!(self.compression_threshold, CompressionThreshold::Absolute(tokens) if tokens > MAX_SAFE_TOKEN_COUNT)
    }
}

/// The checked set as a stored set: trimmed, blanks dropped, first of any
/// repeat kept. A hand-edited config.json can say anything, but the picker
/// and the Pi catalog both treat this as a set — store it as one.
fn clean_checked(models: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    models
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty() && seen.insert(m.to_string()))
        .map(ToOwned::to_owned)
        .collect()
}

/// Split a pasted block into model ids: one per line, trimmed, blanks dropped,
/// first of any repeat kept.
///
/// Order is the user's, not sorted — someone who puts their everyday model at
/// the top means it.
pub fn parse_models(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(str::trim)
        // A list copied out of a UI often arrives with bullets or commas still
        // attached; strip the punctuation rather than store a model id that
        // will never match anything.
        .map(|line| line.trim_start_matches(['-', '*', '•']).trim())
        .map(|line| line.trim_end_matches(',').trim())
        .filter(|line| !line.is_empty() && seen.insert(line.to_string()))
        .map(ToOwned::to_owned)
        .collect()
}

fn is_http_url(value: &str) -> bool {
    // Keep the form's strict spelling/path rules: the standard parser otherwise
    // repairs missing authority slashes and normalizes whitespace/backslashes.
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    if !rest.is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
        || value.chars().any(char::is_whitespace)
        || value.contains(['@', '?', '#', '\\'])
    {
        return false;
    }
    url::Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

/// a vendor's current line-up, so a user picking "this relay serves Anthropic"
/// does not have to type five model ids from memory.
///
/// A snapshot, and this kind of snapshot rots — the mockup this picker came
/// from shipped two Anthropic ids that no longer existed. That is exactly why
/// these are only ever *seeds* for a provider's editable `models` list, never
/// the thing the picker reads directly.
pub const PRESETS: &[(&str, &[&str])] = &[
    ("OpenAI", OPENAI_MODELS),
    ("Anthropic", ANTHROPIC_MODELS),
    ("DeepSeek", DEEPSEEK_MODELS),
    ("智谱", ZHIPU_MODELS),
    ("Kimi", KIMI_MODELS),
];

const OPENAI_MODELS: &[&str] = &["gpt-6-astra", "gpt-5.6-sol", "gpt-5.6-luna", "gpt-5.6-tera"];
const ANTHROPIC_MODELS: &[&str] = &[
    "claude-fable-5-1",
    "claude-opus-5",
    "claude-sonnet-5",
    "claude-opus-4-8",
    "claude-fable-5",
    "claude-haiku-4-5",
];
const DEEPSEEK_MODELS: &[&str] = &["deepseek-v4-flash", "deepseek-v4-pro"];
const ZHIPU_MODELS: &[&str] = &["glm-5.3", "glm-5.2"];
const KIMI_MODELS: &[&str] = &["kimi-3"];

/// A vendor tty7 ships the configuration for.
///
/// Everything here is the vendor's, not the user's: the settings page renders
/// all of it read-only and offers exactly one field, the API key. That is the
/// whole point of the distinction — a provider whose endpoint you can edit is
/// not the official one, so editing any of this forks the record into a custom
/// provider instead.
pub struct BuiltinProvider {
    /// Stable key, stored in [`AgentProvider::builtin`]. Never shown.
    pub id: &'static str,
    /// Fixed so the record keeps its identity across restarts without the
    /// seeding step having to match on anything fuzzy. `Config::agent_provider`
    /// points at these, so they must not move.
    pub uuid: u128,
    pub name: &'static str,
    pub icon: &'static str,
    pub homepage: &'static str,
    pub base_url: &'static str,
    pub format: ApiFormat,
    pub context: &'static str,
    pub models: &'static [&'static str],
}

/// The vendors tty7 ships, in the order the settings list draws them.
///
/// The uuids are literal and fixed. They spell `tty7` in the first four bytes
/// so they are recognisable in a config file, and they must never change:
/// `Config::agent_provider` stores one of them the moment a user picks a model.
pub const BUILTIN_PROVIDERS: &[BuiltinProvider] = &[
    BuiltinProvider {
        id: "openai",
        uuid: 0x74747937_0001_4000_8000_000000000001,
        name: "OpenAI",
        icon: "openai",
        homepage: "https://platform.openai.com",
        base_url: "https://api.openai.com/v1",
        format: ApiFormat::OpenAiChat,
        context: CONTEXT_200K,
        models: OPENAI_MODELS,
    },
    BuiltinProvider {
        id: "anthropic",
        uuid: 0x74747937_0002_4000_8000_000000000002,
        name: "Anthropic",
        icon: "claude",
        homepage: "https://console.anthropic.com",
        base_url: "https://api.anthropic.com/v1",
        format: ApiFormat::AnthropicMessages,
        context: CONTEXT_1M,
        models: ANTHROPIC_MODELS,
    },
    BuiltinProvider {
        id: "deepseek",
        uuid: 0x74747937_0003_4000_8000_000000000003,
        name: "DeepSeek",
        icon: "deepseek",
        homepage: "https://platform.deepseek.com",
        base_url: "https://api.deepseek.com/v1",
        format: ApiFormat::OpenAiChat,
        context: CONTEXT_200K,
        models: DEEPSEEK_MODELS,
    },
    BuiltinProvider {
        id: "zhipu",
        uuid: 0x74747937_0004_4000_8000_000000000004,
        name: "智谱 GLM",
        icon: "zhipu",
        homepage: "https://open.bigmodel.cn",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        format: ApiFormat::OpenAiChat,
        context: CONTEXT_200K,
        models: ZHIPU_MODELS,
    },
    BuiltinProvider {
        id: "kimi",
        uuid: 0x74747937_0005_4000_8000_000000000005,
        name: "Kimi",
        icon: "kimi",
        homepage: "https://platform.moonshot.cn",
        base_url: "https://api.moonshot.cn/v1",
        format: ApiFormat::OpenAiChat,
        context: CONTEXT_200K,
        models: KIMI_MODELS,
    },
];

impl BuiltinProvider {
    /// This vendor as a record, with no key. `seed_builtins` is what actually
    /// puts it in a config; this is the shape it takes when it gets there.
    pub fn to_provider(&self) -> AgentProvider {
        AgentProvider {
            id: Uuid::from_u128(self.uuid),
            name: self.name.to_string(),
            enabled: default_enabled(),
            compression_threshold: CompressionThreshold::Auto,
            max_output: default_max_output(),
            builtin: Some(self.id.to_string()),
            icon: self.icon.to_string(),
            homepage: self.homepage.to_string(),
            base_url: self.base_url.to_string(),
            api_key: String::new(),
            format: self.format,
            context: self.context.to_string(),
            models: self.models.iter().map(|m| m.to_string()).collect(),
            visible_models: None,
            thinking_overrides: BTreeMap::new(),
        }
    }
}

pub fn builtin(id: &str) -> Option<&'static BuiltinProvider> {
    BUILTIN_PROVIDERS.iter().find(|b| b.id == id)
}

/// Bring a loaded config's provider list up to date with the built-ins this
/// build ships: add the ones it has never seen, and re-derive the vendor-owned
/// fields of the ones it has.
///
/// Credentials, UUID, enabled state and capacity policy survive from the stored
/// record. Vendor-owned connection metadata is refreshed from the template.
///
/// `models` and `visible_models` are the exceptions: `models` is left alone
/// once seeded (the static list is a snapshot that rots, and the user's
/// Refresh button asks the endpoint itself), and `visible_models` is the
/// user's curation — losing it on every launch would silently re-expand a
/// built-in's group in the sidebar.
///
/// Built-ins keep their position at the front of the list, ahead of whatever
/// the user added, which is the order the settings page and the model picker
/// both draw.
pub fn seed_builtins(providers: &mut Vec<AgentProvider>) {
    let mut merged: Vec<AgentProvider> = BUILTIN_PROVIDERS
        .iter()
        .map(|b| {
            let mut fresh = b.to_provider();
            if let Some(old) = providers
                .iter()
                .find(|p| p.builtin.as_deref() == Some(b.id) || p.id == fresh.id)
            {
                fresh.id = old.id;
                fresh.api_key = old.api_key.clone();
                fresh.enabled = old.enabled;
                // Context is persisted capacity policy too: preserve even an
                // unknown legacy spelling rather than silently making it routable.
                fresh.context = old.context.clone();
                fresh.compression_threshold = old.compression_threshold;
                fresh.max_output = old.max_output;
                if !old.models.is_empty() {
                    fresh.models = old.models.clone();
                }
                fresh.visible_models = old.visible_models.clone();
                fresh.thinking_overrides = old.thinking_overrides.clone();
            }
            fresh
        })
        .collect();
    // Anything that is not one of this build's built-ins stays a custom
    // provider. That includes a record marked `builtin` for a vendor this build
    // no longer ships: dropping it would delete an endpoint and a key the user
    // may still be relying on, so it is demoted rather than removed.
    for mut p in providers.drain(..) {
        if merged.iter().any(|m| m.id == p.id) {
            continue;
        }
        p.builtin = None;
        merged.push(p);
    }
    *providers = merged;
}

#[cfg(test)]
#[path = "agent_provider_capacity_tests.rs"]
mod capacity_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_declarations_round_trip_publish_seed_and_copy() {
        let mut provider = builtin("anthropic").unwrap().to_provider();
        provider.api_key = "fictional".into();
        provider.thinking_overrides.insert(
            "relay".into(),
            ThinkingOverride::Custom {
                profile: ThinkingProfile::AnthropicAdaptive,
                levels: vec!["off".into(), "high".into(), "max".into()],
            },
        );
        assert_eq!(ProviderDraft::of(&provider).validate().unwrap(), provider);
        let serialized = serde_json::to_string(&provider).unwrap();
        assert_eq!(
            serde_json::from_str::<AgentProvider>(&serialized).unwrap(),
            provider
        );
        let payload: serde_json::Value =
            serde_json::from_str(&provider.pi_model_payload("relay").unwrap()).unwrap();
        assert_eq!(
            payload["thinkingOverrides"]["relay"]["profile"],
            "anthropic_adaptive"
        );
        assert_eq!(payload["builtin"], "anthropic");
        let declarations = provider.thinking_overrides.clone();
        let mut providers = vec![provider.clone()];
        seed_builtins(&mut providers);
        assert_eq!(
            providers
                .iter()
                .find(|p| p.id == provider.id)
                .unwrap()
                .thinking_overrides,
            declarations
        );
        let mut copy = ProviderDraft::of(&provider);
        copy.builtin = None;
        copy.id = None;
        assert_eq!(copy.validate().unwrap().thinking_overrides, declarations);
        assert!(
            !serde_json::to_string(&AgentProvider::default())
                .unwrap()
                .contains("thinking_overrides")
        );
    }

    #[test]
    fn invalid_thinking_declarations_block_storage_activation_and_publication() {
        let mut provider = AgentProvider {
            name: "fixture".into(),
            base_url: "http://127.0.0.1/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["relay".into()],
            ..Default::default()
        };
        for declaration in [
            ThinkingOverride::Custom {
                profile: ThinkingProfile::Responses,
                levels: vec!["off".into(), "high".into()],
            },
            ThinkingOverride::Custom {
                profile: ThinkingProfile::Zai,
                levels: vec!["off".into(), "low".into()],
            },
            ThinkingOverride::Custom {
                profile: ThinkingProfile::Chat,
                levels: vec!["off".into(), "high".into(), "high".into()],
            },
            ThinkingOverride::Custom {
                profile: ThinkingProfile::Chat,
                levels: vec!["off".into(), "unknown".into()],
            },
            ThinkingOverride::Template {
                provider: "openai".into(),
                model: "gpt-5".into(),
                api: ApiFormat::OpenAiResponses,
            },
        ] {
            provider
                .thinking_overrides
                .insert("relay".into(), declaration);
            assert_eq!(
                ProviderDraft::of(&provider).validate().unwrap_err(),
                ProviderFormError::ThinkingInvalid
            );
            assert_eq!(
                provider.validate_activation().unwrap_err(),
                ProviderFormError::ThinkingInvalid
            );
            assert!(!provider.routable());
            assert!(provider.pi_model_payload("relay").is_none());
        }
        provider
            .thinking_overrides
            .insert("relay".into(), ThinkingOverride::Disabled);
        assert!(provider.routable());
    }

    #[test]
    fn mark_takes_two_letters_and_survives_junk_names() {
        let named = |name: &str| AgentProvider {
            name: name.to_string(),
            ..Default::default()
        };
        assert_eq!(named("OpenAI").mark(), "OP");
        assert_eq!(named("deepseek").mark(), "DE");
        // Punctuation and spaces are skipped, not counted.
        assert_eq!(named("  -x9zz").mark(), "X9");
        assert_eq!(named("智谱").mark(), "智谱");
        assert_eq!(named("").mark(), "··");
        assert_eq!(named("!!!").mark(), "··");
    }

    #[test]
    fn models_url_keeps_inference_base_separate_from_the_catalogue_path() {
        let based = |base: &str, format: ApiFormat| AgentProvider {
            base_url: base.to_string(),
            format,
            ..Default::default()
        };
        assert_eq!(
            based("https://h/v1", ApiFormat::OpenAiChat)
                .models_url()
                .as_deref(),
            Some("https://h/v1/models")
        );
        // A trailing slash is the most common way to type it, and must not
        // produce a double slash the gateway then 404s on.
        assert_eq!(
            based("https://h/v1/", ApiFormat::OpenAiResponses)
                .models_url()
                .as_deref(),
            Some("https://h/v1/models")
        );
        // Claude Code relays take an origin as their inference base but expose
        // the model catalogue under /v1. A base already versioned stays so.
        assert_eq!(
            based("https://agentrouter.org", ApiFormat::AnthropicMessages)
                .models_url()
                .as_deref(),
            Some("https://agentrouter.org/v1/models")
        );
        assert_eq!(
            based("https://api.anthropic.com/v1", ApiFormat::AnthropicMessages)
                .models_url()
                .as_deref(),
            Some("https://api.anthropic.com/v1/models")
        );
        assert_eq!(based("   ", ApiFormat::OpenAiChat).models_url(), None);
        assert_eq!(based("", ApiFormat::OpenAiChat).models_url(), None);
    }

    #[test]
    fn a_half_filled_provider_injects_nothing() {
        let mut p = AgentProvider {
            name: "relay".into(),
            base_url: "https://h/v1".into(),
            format: ApiFormat::AnthropicMessages,
            context: CONTEXT_200K.into(),
            ..Default::default()
        };
        // Base URL but no key: injecting the URL alone would point a working
        // CLI at an endpoint it cannot authenticate against.
        assert!(p.pane_env().is_empty());
        p.api_key = "sk-x".into();
        assert_eq!(
            p.pane_env(),
            vec![
                ("ANTHROPIC_BASE_URL".to_string(), "https://h/v1".to_string()),
                ("ANTHROPIC_API_KEY".to_string(), "sk-x".to_string()),
            ]
        );
        // Both OpenAI shapes share one pair of variables.
        p.format = ApiFormat::OpenAiResponses;
        assert_eq!(p.pane_env()[0].0, "OPENAI_BASE_URL");
    }

    #[test]
    fn pi_payload_carries_the_whole_route_only_when_routable() {
        let mut p = AgentProvider {
            name: "relay".into(),
            base_url: "https://h/v1".into(),
            api_key: "sk-x".into(),
            format: ApiFormat::AnthropicMessages,
            context: "1m".into(),
            ..Default::default()
        };
        // The v2 file is the whole route, not a model id: the bridge
        // registers the provider pane-locally from these fields.
        p.id = "3fa2b100-0000-0000-0000-000000000000".parse().unwrap();
        let payload = p.pi_model_payload("claude-opus-5").unwrap();
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v["v"], 2);
        assert_eq!(v["provider"], "tty7-3fa2b100-0000-0000-0000-000000000000");
        assert_eq!(v["providerUuid"], p.id.to_string());
        assert_eq!(v["enabled"], true);
        assert_eq!(v["maxOutput"], 64_000);
        assert_eq!(v["maxTokens"], 64_000);
        assert_eq!(v["compressionThreshold"], "auto");
        assert_eq!(v["compressionThresholdTokens"], 919_616);
        assert_eq!(v["reserveTokens"], 80_384);
        assert_eq!(v["id"], "claude-opus-5");
        assert_eq!(v["baseUrl"], "https://h/v1");
        assert_eq!(v["apiKey"], "sk-x");
        assert_eq!(v["api"], "anthropic-messages");
        assert_eq!(v["contextWindow"], 1_000_000);
        // Not routable — no key — and nothing is written for the bridge to
        // act on: such a row is not pickable in the first place.
        p.api_key = " ".into();
        assert!(!p.routable());
        assert_eq!(p.pi_model_payload("claude-opus-5"), None);
    }

    #[test]
    fn pi_provider_identity_survives_rename_and_uses_the_entire_uuid() {
        let mut provider = builtin("anthropic").unwrap().to_provider();
        let identity = provider.pi_provider_id();
        assert_eq!(identity, format!("tty7-{}", provider.id));
        provider.name = "Renamed 中转".into();
        provider.builtin = None;
        assert_eq!(provider.pi_provider_id(), identity);
        let mut namesake = provider.clone();
        namesake.id = Uuid::from_u128(provider.id.as_u128() + 1);
        assert_ne!(namesake.pi_provider_id(), identity);
    }

    #[test]
    fn pi_api_names_pis_wire_shapes() {
        assert_eq!(ApiFormat::OpenAiChat.pi_api(), "openai-completions");
        assert_eq!(ApiFormat::OpenAiResponses.pi_api(), "openai-responses");
        assert_eq!(ApiFormat::AnthropicMessages.pi_api(), "anthropic-messages");
        // Unknown context is retained, never converted to a guessed window.
        let p = AgentProvider {
            context: "??".into(),
            ..Default::default()
        };
        assert_eq!(p.context_window_tokens(), None);
        assert!(!p.routable());
    }

    #[test]
    fn only_the_name_is_mandatory() {
        let named = |name: &str| ProviderDraft {
            name: name.to_string(),
            ..Default::default()
        };
        assert_eq!(
            named("  ").validate().unwrap_err(),
            ProviderFormError::NameRequired
        );
        // No base URL and no key is a legitimate record: it simply never gets a
        // live model list, and injects nothing.
        let bare = named("relay").validate().unwrap();
        assert_eq!(bare.name, "relay");
        assert_eq!(bare.models_url(), None);
        assert!(bare.pane_env().is_empty());
    }

    #[test]
    fn a_base_url_must_be_absolute_http_when_given_at_all() {
        let with_base = |base: &str| ProviderDraft {
            name: "relay".into(),
            base_url: base.to_string(),
            ..Default::default()
        };
        assert!(with_base("https://h/v1").validate().is_ok());
        assert!(with_base("http://127.0.0.1:3000/v1").validate().is_ok());
        // Typing a bare host is the most likely mistake, and it has to fail
        // loudly here rather than become an unusable request later.
        for bad in ["h/v1", "ftp://h/v1", "https://", "https:// ", "https:///v1"] {
            assert_eq!(
                with_base(bad).validate().unwrap_err(),
                ProviderFormError::BaseUrlNotHttp,
                "{bad} must not pass"
            );
        }
    }

    #[test]
    fn a_pasted_model_list_survives_the_punctuation_people_paste_with() {
        assert_eq!(
            parse_models("  gpt-5.6-sol \n\n- gpt-5.6-luna,\n* gpt-5.6-tera\n  \ngpt-5.6-sol"),
            ["gpt-5.6-sol", "gpt-5.6-luna", "gpt-5.6-tera"],
            "bullets and trailing commas stripped, blanks and repeats dropped, order kept"
        );
        assert!(parse_models("   \n\n  ").is_empty());
    }

    #[test]
    fn editing_a_provider_round_trips_through_the_draft() {
        let original = AgentProvider {
            name: "My relay".into(),
            icon: "claude".into(),
            homepage: "https://example.test".into(),
            base_url: "https://h/v1".into(),
            api_key: "sk-x".into(),
            format: ApiFormat::AnthropicMessages,
            context: "1m".into(),
            models: vec!["a".into(), "b".into()],
            ..Default::default()
        };
        let back = ProviderDraft::of(&original).validate().unwrap();
        // The id above all: editing must not mint a new provider and orphan
        // whatever `Config::agent_provider` was pointing at.
        assert_eq!(back.id, original.id);
        assert_eq!(back, original);

        // The curation is part of the record now: an edit that never touched
        // the model panel must not silently un-curate the provider, and the
        // empty curation (`Some([])`) is a state, not a blank to discard.
        let mut curated = original.clone();
        curated.visible_models = Some(vec!["a".into()]);
        let back = ProviderDraft::of(&curated).validate().unwrap();
        assert_eq!(back.visible_models, Some(vec!["a".into()]));
        curated.visible_models = Some(Vec::new());
        let back = ProviderDraft::of(&curated).validate().unwrap();
        assert_eq!(back.visible_models, Some(Vec::new()));
        // A hand-edited config.json can say anything; the stored set is a set.
        let mut dirty = ProviderDraft {
            visible_models: Some(vec![" b ".into(), "".into(), "b".into()]),
            ..ProviderDraft::of(&curated)
        };
        dirty.name = "relay".into();
        let cleaned = dirty.validate().unwrap();
        assert_eq!(cleaned.visible_models, Some(vec!["b".into()]));
    }

    #[test]
    fn picker_models_prefers_the_curation_and_falls_back_while_uncurated() {
        let mut p = AgentProvider {
            name: "relay".into(),
            models: vec!["a".into(), "b".into()],
            ..Default::default()
        };
        // Never curated: the fallback list is what the picker draws, the
        // behaviour an upgrading user sees before touching the panel.
        assert_eq!(p.picker_models(), &["a".to_string(), "b".to_string()]);
        p.visible_models = Some(vec!["b".into()]);
        assert_eq!(p.picker_models(), &["b".to_string()]);
        // A checked id the fallback never listed is still checkable — a relay
        // often hides half its line-up, and the panel takes hand-typed names.
        p.visible_models = Some(vec!["hand-typed".into()]);
        assert_eq!(p.picker_models(), &["hand-typed".to_string()]);
        // Everything unchecked: the group hides, not falls back.
        p.visible_models = Some(Vec::new());
        assert!(p.picker_models().is_empty());
    }

    #[test]
    fn a_context_the_form_does_not_know_survives_a_save() {
        let with_context = |context: &str| AgentProvider {
            name: "relay".into(),
            context: context.to_string(),
            ..Default::default()
        };
        assert_eq!(context_index("200k"), Some(0));
        assert_eq!(context_index(" 1M "), Some(1));
        // The bucket list is not the whole world, and a value outside it is the
        // exact case the old checkbox destroyed: `200k` read as unchecked and
        // was written back empty. It has to round-trip instead, so the settings
        // page can show it and the user can correct it.
        assert_eq!(context_index("128k"), None);
        let kept = ProviderDraft::of(&with_context("128k")).validate().unwrap();
        assert_eq!(kept.context, "128k");
        assert!(with_context("1m").is_1m_context());
        assert!(!with_context("200k").is_1m_context());
    }

    #[test]
    fn seeding_adds_every_builtin_and_keeps_only_the_key_from_the_old_copy() {
        let mut providers = Vec::new();
        seed_builtins(&mut providers);
        assert_eq!(providers.len(), BUILTIN_PROVIDERS.len());
        assert!(providers.iter().all(|p| p.is_builtin()));
        assert_eq!(providers[0].name, "OpenAI");
        // Seeding twice is what every launch does, and it must not duplicate.
        seed_builtins(&mut providers);
        assert_eq!(providers.len(), BUILTIN_PROVIDERS.len());

        // The key is the user's and survives; a stale endpoint is tty7's and
        // does not — that is what lets a moved base URL reach existing users.
        providers[0].api_key = "sk-mine".into();
        providers[0].base_url = "https://stale.example/v1".into();
        providers[0].name = "renamed by hand".into();
        // The curation is the user's too — including the deliberately-empty
        // one, which re-seeding must not read as "never curated" and undo.
        providers[0].visible_models = Some(vec!["gpt-5.6-sol".into()]);
        providers[1].visible_models = Some(Vec::new());
        seed_builtins(&mut providers);
        assert_eq!(providers[0].api_key, "sk-mine");
        assert_eq!(providers[0].base_url, "https://api.openai.com/v1");
        assert_eq!(providers[0].name, "OpenAI");
        assert_eq!(
            providers[0].visible_models,
            Some(vec!["gpt-5.6-sol".into()])
        );
        assert_eq!(providers[1].visible_models, Some(Vec::new()));
    }

    #[test]
    fn seeding_keeps_custom_providers_and_puts_them_after_the_builtins() {
        let mine = AgentProvider {
            name: "my relay".into(),
            base_url: "https://relay.test/v1".into(),
            api_key: "sk-x".into(),
            ..Default::default()
        };
        let mut providers = vec![mine.clone()];
        seed_builtins(&mut providers);
        assert_eq!(providers.len(), BUILTIN_PROVIDERS.len() + 1);
        assert_eq!(providers.last().unwrap(), &mine);
        assert!(
            providers[..BUILTIN_PROVIDERS.len()]
                .iter()
                .all(|p| p.is_builtin())
        );
    }

    #[test]
    fn a_builtin_this_build_no_longer_ships_is_demoted_not_deleted() {
        // Deleting it would take an endpoint and a working key with it.
        let orphan = AgentProvider {
            name: "Retired vendor".into(),
            builtin: Some("retired-vendor".into()),
            base_url: "https://retired.test/v1".into(),
            api_key: "sk-still-works".into(),
            ..Default::default()
        };
        let mut providers = vec![orphan.clone()];
        seed_builtins(&mut providers);
        let kept = providers.last().unwrap();
        assert_eq!(kept.id, orphan.id);
        assert_eq!(kept.api_key, "sk-still-works");
        assert!(!kept.is_builtin(), "demoted to a custom provider");
    }

    #[test]
    fn a_refreshed_model_list_outlives_the_static_snapshot() {
        let mut providers = Vec::new();
        seed_builtins(&mut providers);
        // What the endpoint itself answered beats a table that ships with the
        // binary and rots between releases.
        providers[0].models = vec!["gpt-from-the-endpoint".into()];
        seed_builtins(&mut providers);
        assert_eq!(providers[0].models, ["gpt-from-the-endpoint"]);
    }

    #[test]
    fn builtin_uuids_are_distinct_and_stable() {
        let mut uuids = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        for b in BUILTIN_PROVIDERS {
            assert!(uuids.insert(b.uuid), "{} reuses a uuid", b.id);
            assert!(ids.insert(b.id), "{} reuses an id", b.id);
        }
        // Pinned: `Config::agent_provider` stores these, so a change here would
        // silently orphan every saved selection.
        assert_eq!(
            builtin("openai").unwrap().uuid,
            0x74747937_0001_4000_8000_000000000001
        );
        assert!(builtin("not-a-vendor").is_none());
    }

    #[test]
    fn every_builtin_icon_is_one_the_picker_offers() {
        for b in BUILTIN_PROVIDERS {
            assert!(
                PROVIDER_ICONS.iter().any(|(k, _)| *k == b.icon),
                "{} points at an icon key `{}` that PROVIDER_ICONS does not list",
                b.id,
                b.icon
            );
            assert!(b.to_provider().icon_path().is_some());
        }
    }
}
