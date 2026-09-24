//! A place an agent's requests can be pointed at: an official API, or one of
//! the relay gateways ("中转站") that re-expose several vendors behind one
//! OpenAI-shaped endpoint.
//!
//! tty7 never calls these itself for inference — it starts a CLI in a pane and
//! the CLI does the talking. A provider record exists to do two things: ask the
//! endpoint what models it offers, and hand a spawned pane the environment that
//! points its CLI at the same place.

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

/// One configured endpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentProvider {
    /// Stable across renames, because `Config::agent_provider` points at it.
    #[serde(default = "new_id")]
    pub id: Uuid,
    pub name: String,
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
    /// The context window as a human wrote it (`1m`, `200k`). Display only —
    /// nothing computes with it, and no endpoint reliably reports it.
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
    /// hides the provider's group entirely. The panel never pre-checks:
    /// materializing starts from the EMPTY set, inclusion not exclusion.
    ///
    /// Deliberately not intersected with `models` or the live `/models`
    /// answer: a checked id the gateway never lists is still checkable (a
    /// relay often hides half its line-up), and the Pi catalog publishes the
    /// union so a hand-checked model routes from bare `pi` too.
    #[serde(default)]
    pub visible_models: Option<Vec<String>>,
}

fn new_id() -> Uuid {
    Uuid::new_v4()
}

/// The context sizes the settings form offers, smallest first.
///
/// Two buckets and not a free-text box because nothing computes with this — it
/// is a label on a provider, and the only distinction anyone was recording is
/// "is this the long-context variant". A stored value matching neither is kept
/// and shown in a cell of its own; see [`AgentProvider::context`].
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
            builtin: None,
            icon: String::new(),
            homepage: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            format: ApiFormat::default(),
            context: String::new(),
            models: Vec::new(),
            visible_models: None,
        }
    }
}

impl AgentProvider {
    /// Whether tty7 ships this record's configuration, which is what makes
    /// everything but the API key read-only in the settings form.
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
        if base.is_empty() || key.is_empty() {
            return Vec::new();
        }
        let (base_var, key_var) = self.format.env_vars();
        vec![
            (base_var.to_string(), base.to_string()),
            (key_var.to_string(), key.to_string()),
        ]
    }

    /// Whether this record has everything a request needs — a base URL and a
    /// key. This is the sidebar's gate: a provider without both cannot be
    /// routed, so it is hidden from the model menu, and a stored selection
    /// pointing at it is inert rather than wrong.
    pub fn routable(&self) -> bool {
        !self.pane_env().is_empty()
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

    /// The context window as a token count for the pane-local model spec.
    /// The stored string is a display bucket (`200k`, `1m`); anything unknown
    /// takes the smaller bucket, because an over-reported window is a lie a
    /// provider cannot take back mid-conversation.
    pub fn context_window_tokens(&self) -> u64 {
        if self.is_1m_context() {
            1_000_000
        } else {
            200_000
        }
    }

    /// The id this provider registers under inside a Pi pane: namespaced
    /// with `tty7-` so it can never collide with a provider Pi already
    /// knows — a built-in vendor, a hand-added models.json entry — while
    /// still mapping back to this row when Pi confirms the switch.
    ///
    /// Builtins are a fixed, unique set, so their stem is used as-is. A
    /// custom name is not: "OpenAI 副本" and "OpenAI" both slug to
    /// "openai" (non-ASCII folds away), and two customs colliding here
    /// would publish over each other in the models.json catalog and
    /// silently route traffic to the wrong endpoint. A stable suffix —
    /// the first 6 hex of the row's own Uuid, constant across restarts
    /// — keeps every custom id unique while staying greppable to its row.
    pub fn pi_provider_id(&self) -> String {
        let stem = match self
            .builtin
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            Some(builtin) => builtin.to_ascii_lowercase(),
            None => {
                let suffix = &self.id.as_simple().to_string()[..6];
                format!("{}-{}", slug_stem(&self.name), suffix)
            }
        };
        format!("tty7-{stem}")
    }

    /// The pane-local model file payload (bridge protocol v2): the whole
    /// route — provider id, endpoint, key, wire shape, window — so the
    /// bridge can register the provider inside the Pi process and switch
    /// to it. The sidebar's choice is the routing authority; Pi's own
    /// provider table is never consulted for it. `None` when the record
    /// is not routable, so a half-filled provider is simply never written.
    pub fn pi_model_payload(&self, model: &str) -> Option<String> {
        self.routable().then(|| {
            serde_json::json!({
                "v": 2,
                "provider": self.pi_provider_id(),
                "id": model,
                "name": model,
                "baseUrl": self.base_url.trim(),
                "apiKey": self.api_key.trim(),
                "api": self.format.pi_api(),
                "contextWindow": self.context_window_tokens(),
            })
            .to_string()
        })
    }
}

/// The stem half of [`AgentProvider::pi_provider_id`]: lowercase
/// alphanumeric with runs of anything else collapsed to one `-`, and never
/// empty — a named provider still needs a registrable stem.
fn slug_stem(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "custom".to_string()
    } else {
        out.to_string()
    }
}

/// Why a typed provider form cannot be saved yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderFormError {
    NameRequired,
    /// A base URL was typed but is not an absolute http(s) URL. Empty is fine —
    /// that just means "no live model query for this one".
    BaseUrlNotHttp,
}

/// The provider form as plain text, lifted out of the `InputState` entities it
/// lives in.
///
/// Same split the SSH profile form uses, for the same reason: the rules that
/// turn typed text into a record are the part worth testing, and a GPUI entity
/// is not something a unit test can hand them. The window layer's job stops at
/// reading the strings out.
#[derive(Clone, Debug, Default, PartialEq)]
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
}

impl ProviderDraft {
    pub fn of(p: &AgentProvider) -> Self {
        Self {
            id: Some(p.id),
            builtin: p.builtin.clone(),
            name: p.name.clone(),
            icon: p.icon.clone(),
            homepage: p.homepage.clone(),
            base_url: p.base_url.clone(),
            api_key: p.api_key.clone(),
            format: p.format,
            context: p.context.clone(),
            models: p.models.join("\n"),
            visible_models: p.visible_models.clone(),
        }
    }

    /// The typed form as a record, or the first reason it is not one yet.
    ///
    /// Only the name is mandatory. A provider with no base URL is legitimate —
    /// it just never gets a live model list and shows whatever was typed — and
    /// a provider with no key is a half-finished one the picker will show but
    /// `pane_env` refuses to inject.
    pub fn validate(&self) -> Result<AgentProvider, ProviderFormError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(ProviderFormError::NameRequired);
        }
        let base_url = self.base_url.trim();
        if !base_url.is_empty() && !is_http_url(base_url) {
            return Err(ProviderFormError::BaseUrlNotHttp);
        }
        Ok(AgentProvider {
            id: self.id.unwrap_or_else(new_id),
            name: name.to_string(),
            builtin: self.builtin.clone(),
            icon: self.icon.trim().to_string(),
            homepage: self.homepage.trim().to_string(),
            base_url: base_url.to_string(),
            api_key: self.api_key.trim().to_string(),
            format: self.format,
            context: self.context.trim().to_string(),
            models: parse_models(&self.models),
            visible_models: self.visible_models.as_ref().map(|list| clean_checked(list)),
        })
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
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    // A scheme with nothing after it is not a URL, and neither is a bare host
    // — the CLIs this feeds want an absolute base.
    rest.is_some_and(|rest| !rest.trim().is_empty() && !rest.starts_with('/'))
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
            builtin: Some(self.id.to_string()),
            icon: self.icon.to_string(),
            homepage: self.homepage.to_string(),
            base_url: self.base_url.to_string(),
            api_key: String::new(),
            format: self.format,
            context: self.context.to_string(),
            models: self.models.iter().map(|m| m.to_string()).collect(),
            visible_models: None,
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
/// Only the API key survives from the stored record, because only the API key
/// was ever the user's — everything else on a built-in is read-only in the UI,
/// so a difference here means tty7 changed the vendor's details (a moved
/// endpoint, a renamed brand) and the stored copy is the stale one.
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
                fresh.api_key = old.api_key.clone();
                if !old.models.is_empty() {
                    fresh.models = old.models.clone();
                }
                fresh.visible_models = old.visible_models.clone();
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
mod tests {
    use super::*;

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
        assert_eq!(v["provider"], "tty7-relay-3fa2b1");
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
    fn pi_provider_id_never_collides_with_pi_or_a_namesake() {
        let builtin = AgentProvider {
            name: "Anthropic".into(),
            builtin: Some("anthropic".into()),
            ..Default::default()
        };
        // Namespaced under `tty7-`, so it can neither be mistaken for Pi's
        // own `anthropic` nor for a hand-added catalog entry of the same
        // stem. Builtins are a fixed unique set, so no suffix is needed.
        assert_eq!(builtin.pi_provider_id(), "tty7-anthropic");
        let named = |name: &str, builtin: Option<String>, id: &str| {
            let mut p = AgentProvider {
                name: name.to_string(),
                builtin,
                ..Default::default()
            };
            p.id = id.parse().unwrap();
            p
        };
        // A custom provider slugs its name and carries a stable suffix —
        // the first 6 hex of its own Uuid — because the slug alone is
        // not unique: a forked "OpenAI 副本" slugs to the same stem as
        // "OpenAI" (non-ASCII folds away), and two rows sharing an id
        // would publish over each other in the models.json catalog and
        // silently route traffic to the wrong endpoint.
        assert_eq!(
            named(
                "BAI 中转 -- One",
                None,
                "11111100-0000-0000-0000-000000000000"
            )
            .pi_provider_id(),
            "tty7-bai-one-111111"
        );
        assert_ne!(
            named("OpenAI 副本", None, "22222200-0000-0000-0000-000000000000").pi_provider_id(),
            named("OpenAI", None, "11111100-0000-0000-0000-000000000000").pi_provider_id(),
            "a namesake fork must not share its id"
        );
        // Junk collapses to single dashes and never yields an empty stem.
        assert_eq!(
            named("!!!", None, "33333300-0000-0000-0000-000000000000").pi_provider_id(),
            "tty7-custom-333333"
        );
        // A blank builtin key falls back to the name slug rather than
        // registering as bare "tty7-".
        assert_eq!(
            named(
                "Relay",
                Some("  ".into()),
                "44444400-0000-0000-0000-000000000000"
            )
            .pi_provider_id(),
            "tty7-relay-444444"
        );
    }

    #[test]
    fn pi_api_names_pis_wire_shapes() {
        assert_eq!(ApiFormat::OpenAiChat.pi_api(), "openai-completions");
        assert_eq!(ApiFormat::OpenAiResponses.pi_api(), "openai-responses");
        assert_eq!(ApiFormat::AnthropicMessages.pi_api(), "anthropic-messages");
        // An unknown context bucket reports the smaller one.
        let p = AgentProvider {
            context: "??".into(),
            ..Default::default()
        };
        assert_eq!(p.context_window_tokens(), 200_000);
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
