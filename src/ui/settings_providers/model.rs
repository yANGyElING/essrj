use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Provider {
    pub id: String,
    pub name: String,
    pub url: String,
    pub key: String,
    pub api: usize,
    pub models: Vec<String>,
    pub enabled: bool,
    pub icon: String,
    pub mark: String,
    pub context: usize,
    pub compression: usize,
    pub output: usize,
}

impl Provider {
    pub fn domain(&self) -> Option<String> {
        url::Url::parse(&self.url).ok().and_then(|url| {
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        })
    }

    pub fn valid_url(&self) -> bool {
        url::Url::parse(self.url.trim())
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
    }

    pub fn mask(&self) -> Option<String> {
        let chars: Vec<_> = self.key.chars().collect();
        if chars.is_empty() {
            None
        } else if chars.len() <= 8 {
            Some("••••••".into())
        } else {
            Some(format!(
                "{}…{}",
                chars[..3].iter().collect::<String>(),
                chars[chars.len() - 4..].iter().collect::<String>()
            ))
        }
    }
}

pub(super) struct Store {
    pub records: Vec<Provider>,
    pub drafts: HashMap<String, Provider>,
    pub catalogs: HashMap<String, Vec<String>>,
    pub selection: Option<String>,
    pub editor: Option<String>,
    pub closing: bool,
    next_id: usize,
}

impl Store {
    pub fn new() -> Self {
        let records = fixtures();
        let catalogs = records
            .iter()
            .map(|p| (p.id.clone(), p.models.clone()))
            .collect();
        Self {
            records,
            catalogs,
            drafts: HashMap::new(),
            selection: None,
            editor: None,
            closing: false,
            next_id: 0,
        }
    }

    pub fn open(&mut self, id: &str) -> bool {
        if self.editor.as_deref() == Some(id) && !self.closing {
            return false;
        }
        let Some(saved) = self.records.iter().find(|p| p.id == id) else {
            return false;
        };
        self.drafts
            .entry(id.to_string())
            .or_insert_with(|| saved.clone());
        self.selection = Some(id.to_string());
        self.editor = Some(id.to_string());
        self.closing = false;
        true
    }

    pub fn draft(&self) -> Option<&Provider> {
        self.drafts.get(self.editor.as_ref()?)
    }
    pub fn draft_mut(&mut self) -> Option<&mut Provider> {
        self.drafts.get_mut(self.editor.as_ref()?)
    }

    pub fn hide(&mut self) {
        self.editor = None;
        self.closing = false;
    }

    pub fn save(&mut self) -> Result<(), &'static str> {
        let Some(draft) = self.draft_mut() else {
            return Ok(());
        };
        if draft.name.trim().is_empty() {
            return Err("name");
        }
        if !draft.valid_url() {
            return Err("url");
        }
        draft.name = draft.name.trim().to_string();
        draft.url = draft.url.trim().to_string();
        let candidate = draft.clone();
        if let Some(saved) = self.records.iter_mut().find(|p| p.id == candidate.id) {
            *saved = candidate;
        }
        Ok(())
    }

    pub fn add(&mut self, name: &str) -> String {
        self.next_id += 1;
        let id = format!("custom-{}", self.next_id);
        self.records.push(Provider {
            id: id.clone(),
            name: name.into(),
            url: String::new(),
            key: String::new(),
            api: 0,
            models: vec![],
            enabled: false,
            icon: String::new(),
            mark: "自定义".into(),
            context: 0,
            compression: 0,
            output: 0,
        });
        self.catalogs.insert(id.clone(), vec![]);
        id
    }

    pub fn toggle(&mut self, id: &str) {
        if self.editor.is_some() {
            return;
        }
        if let Some(p) = self.records.iter_mut().find(|p| p.id == id) {
            p.enabled = !p.enabled;
            if let Some(draft) = self.drafts.get_mut(id) {
                draft.enabled = p.enabled;
            }
        }
    }

    pub fn add_model(&mut self, value: &str) -> bool {
        let value = value.trim();
        if value.is_empty() {
            return false;
        }
        let Some(draft) = self.draft_mut() else {
            return false;
        };
        if draft.models.iter().any(|model| model == value) {
            return false;
        }
        draft.models.push(value.into());
        true
    }

    pub fn candidates(&self, query: &str) -> Vec<(String, bool)> {
        let Some(draft) = self.draft() else {
            return vec![];
        };
        let query = query.trim().to_lowercase();
        let mut result = Vec::new();
        for model in self
            .catalogs
            .get(&draft.id)
            .into_iter()
            .flatten()
            .chain(&draft.models)
        {
            if model.to_lowercase().contains(&query)
                && !result.iter().any(|(name, _)| name == model)
            {
                result.push((model.clone(), draft.models.contains(model)));
            }
        }
        result
    }

    pub fn refresh(&mut self) -> bool {
        let Some(draft) = self.draft() else {
            return false;
        };
        if !draft.valid_url() {
            return false;
        }
        let api = draft.api;
        let id = draft.id.clone();
        let models = match api {
            1 => &["gpt-5", "gpt-5-codex", "gpt-5-mini"][..],
            2 => &["claude-opus-4-1", "claude-sonnet-4", "claude-haiku-4-5"][..],
            _ => &["gpt-5", "gpt-5-mini", "gpt-5-codex", "deepseek-chat"][..],
        };
        let catalog = self.catalogs.entry(id).or_default();
        for model in models {
            if !catalog.iter().any(|m| m == model) {
                catalog.push((*model).into());
            }
        }
        true
    }
}

fn fixtures() -> Vec<Provider> {
    [
        (
            "local",
            "本地网关",
            "http://127.0.0.1:3425/v1",
            "magpie",
            0,
            &["group/auto-gpt-6-astra"][..],
            true,
            "",
            "本地",
        ),
        (
            "bai",
            "BAI",
            "https://api.b.ai/v1",
            "sk-demo-bai-prth",
            0,
            &["gpt-5", "gpt-5-mini", "gpt-5-codex"][..],
            true,
            "",
            "BAI",
        ),
        (
            "mint",
            "薄荷API",
            "https://x666.me/v1",
            "sk-demo-mint-I7Ag",
            2,
            &["claude-opus-4-1", "claude-sonnet-4", "claude-haiku-4-5"][..],
            true,
            "claude",
            "薄荷",
        ),
        (
            "sense",
            "商汤日日新",
            "https://token.sensenova.cn/v1",
            "sk-demo-sense-iOrX",
            0,
            &["SenseChat-5", "SenseChat-Turbo"][..],
            true,
            "",
            "商汤",
        ),
        (
            "jun",
            "君",
            "https://muyuan.do/v1",
            "sk-demo-jun-Pqlv",
            1,
            &["gpt-5", "gpt-5-codex"][..],
            true,
            "",
            "君",
        ),
        (
            "router",
            "AnyRouter",
            "https://anyrouter.top/v1",
            "sk-demo-router-su1P",
            2,
            &["claude-opus-4-1", "claude-sonnet-4", "gpt-5", "gpt-5-codex"][..],
            true,
            "claude",
            "AR",
        ),
        (
            "wong",
            "Wong（签到）",
            "https://wzw.pp.ua/v1",
            "demo-wong-bZdn",
            0,
            &[
                "gpt-5",
                "gpt-5-mini",
                "gpt-5-codex",
                "gemini-2.5-pro",
                "claude-sonnet-4",
                "deepseek-chat",
            ][..],
            false,
            "",
            "W",
        ),
        (
            "gemini",
            "Google Gemini",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "",
            0,
            &["gemini-2.5-pro", "gemini-2.5-flash"][..],
            false,
            "gemini",
            "G",
        ),
    ]
    .into_iter()
    .map(
        |(id, name, url, key, api, models, enabled, icon, mark)| Provider {
            id: id.into(),
            name: name.into(),
            url: url.into(),
            key: key.into(),
            api,
            models: models.iter().map(|m| (*m).into()).collect(),
            enabled,
            icon: icon.into(),
            mark: mark.into(),
            context: 0,
            compression: 0,
            output: 0,
        },
    )
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_and_drafts_outlive_editor() {
        let mut store = Store::new();
        assert!(store.open("local"));
        store.draft_mut().unwrap().name = "changed".into();
        assert!(!store.open("local"));
        store.open("bai");
        store.open("local");
        assert_eq!(store.draft().unwrap().name, "changed");
        store.hide();
        assert_eq!(store.selection.as_deref(), Some("local"));
        store.open("local");
        assert_eq!(store.draft().unwrap().name, "changed");
    }
    #[test]
    fn save_stays_open_cancel_only_discards_current_draft() {
        let mut store = Store::new();
        store.open("local");
        store.draft_mut().unwrap().name = "  saved  ".into();
        store.save().unwrap();
        assert_eq!(store.editor.as_deref(), Some("local"));
        assert_eq!(store.records[0].name, "saved");
        store.draft_mut().unwrap().name = "discard".into();
        store.drafts.remove("local");
        store.hide();
        store.open("local");
        assert_eq!(store.draft().unwrap().name, "saved");
        let id = store.add("new");
        store.open(&id);
        store.drafts.remove(&id);
        store.hide();
        assert!(store.records.iter().any(|p| p.id == id));
    }
    #[test]
    fn models_are_deduplicated_and_refresh_keeps_selection() {
        let mut store = Store::new();
        store.open("local");
        assert!(store.add_model(" custom "));
        assert!(!store.add_model("custom"));
        let models = store.draft().unwrap().models.clone();
        assert!(store.refresh());
        assert_eq!(store.draft().unwrap().models, models);
        assert_eq!(store.candidates("GPT-5").len(), 3);
        assert_eq!(store.records[0].models.len(), 1);
    }
    #[test]
    fn fixture_masking_validation_and_toggle_isolation() {
        let mut store = Store::new();
        assert_eq!(store.records.len(), 8);
        assert_eq!(store.records[0].domain().as_deref(), Some("127.0.0.1:3425"));
        assert_eq!(store.records[0].mask().as_deref(), Some("••••••"));
        assert_eq!(store.records[1].mask().as_deref(), Some("sk-…prth"));
        store.open("local");
        store.toggle("bai");
        assert!(store.records[1].enabled);
        store.draft_mut().unwrap().url = "file:///tmp/test".into();
        assert_eq!(store.save(), Err("url"));
        assert!(!store.refresh());
    }
}
