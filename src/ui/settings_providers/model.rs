use crate::core::agent_provider::{
    AgentProvider, ApiFormat, CompressionThreshold, NEW_PROVIDER_MAX_OUTPUT, ProviderDraft,
    ProviderFormError,
};
use crate::core::config::Config;
use std::collections::{HashMap, HashSet};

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
    pub context: String,
    pub compression: CompressionThreshold,
    pub output: u64,
    pub source: AgentProvider,
    pub models_edited: bool,
}

impl Provider {
    pub fn of(source: &AgentProvider) -> Self {
        Self {
            id: source.id.to_string(),
            name: source.name.clone(),
            url: source.base_url.clone(),
            key: source.api_key.clone(),
            api: ApiFormat::ALL
                .iter()
                .position(|format| *format == source.format)
                .unwrap_or(0),
            models: source
                .visible_models
                .as_ref()
                .unwrap_or(&source.models)
                .clone(),
            enabled: source.enabled,
            icon: source.icon.clone(),
            mark: source.mark(),
            context: source.context.clone(),
            compression: source.compression_threshold,
            output: source.max_output,
            source: source.clone(),
            models_edited: false,
        }
    }

    pub fn candidate(&self) -> Result<AgentProvider, ProviderFormError> {
        let mut draft = ProviderDraft::of(&self.source);
        if self.source.builtin.is_none() {
            draft.name = self.name.clone();
            draft.base_url = self.url.clone();
            draft.format = ApiFormat::ALL[self.api];
            draft.icon = self.icon.clone();
            draft.context = self.context.clone();
        }
        draft.api_key = self.key.clone();
        draft.enabled = self.enabled;
        draft.compression_threshold = self.compression;
        draft.max_output = self.output;
        if self.models_edited {
            draft.visible_models = Some(self.models.clone());
        }
        let mut candidate = draft.validate_for_save(Some(&self.source))?;
        // These fields have no editor in this page. Validation must not normalize
        // or replace legacy metadata or materialize None as Some([]).
        candidate.homepage = self.source.homepage.clone();
        candidate.models = self.source.models.clone();
        if !self.models_edited {
            candidate.visible_models = self.source.visible_models.clone();
        }
        Ok(candidate)
    }

    pub fn segment_values(&self, field: &str) -> Vec<String> {
        let (mut values, current) = match field {
            "context" => (vec!["200k".into(), "1m".into()], self.context.clone()),
            "compression" => (
                vec![
                    "auto".into(),
                    "200000".into(),
                    "400000".into(),
                    "1000000".into(),
                ],
                match self.compression {
                    CompressionThreshold::Auto => "auto".into(),
                    CompressionThreshold::Absolute(value) => value.to_string(),
                },
            ),
            "output" => (
                vec!["16000".into(), "32000".into(), "64000".into()],
                self.output.to_string(),
            ),
            _ => return vec![],
        };
        if !values.contains(&current) {
            values.push(current);
        }
        values
    }

    pub fn segment_index(&self, field: &str) -> usize {
        let current = match field {
            "context" => self.context.clone(),
            "compression" => match self.compression {
                CompressionThreshold::Auto => "auto".into(),
                CompressionThreshold::Absolute(value) => value.to_string(),
            },
            "output" => self.output.to_string(),
            _ => return self.api,
        };
        self.segment_values(field)
            .iter()
            .position(|value| *value == current)
            .unwrap_or(0)
    }

    pub fn select_segment(&mut self, field: &str, index: usize) {
        if self.source.is_builtin() && matches!(field, "api" | "context") {
            return;
        }
        if field == "api" {
            self.api = index;
            return;
        }
        let Some(value) = self.segment_values(field).get(index).cloned() else {
            return;
        };
        match field {
            "context" => self.context = value,
            "compression" => {
                self.compression = if value == "auto" {
                    CompressionThreshold::Auto
                } else {
                    CompressionThreshold::Absolute(value.parse().unwrap_or(0))
                }
            }
            "output" => self.output = value.parse().unwrap_or(0),
            _ => {}
        }
    }

    pub fn dirty(&self) -> bool {
        Self::of(&self.source) != *self
    }

    pub fn domain(&self) -> Option<String> {
        url::Url::parse(&self.url).ok().and_then(|url| {
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        })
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
    pending: HashSet<String>,
}

impl Store {
    pub fn new(config: &Config) -> Self {
        let records: Vec<_> = config.agent_providers.iter().map(Provider::of).collect();
        let catalogs = records
            .iter()
            .map(|p| (p.id.clone(), p.source.models.clone()))
            .collect();
        Self {
            records,
            catalogs,
            drafts: HashMap::new(),
            selection: None,
            editor: None,
            closing: false,
            pending: HashSet::new(),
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

    pub fn has_unsaved(&self) -> bool {
        !self.pending.is_empty() || self.drafts.values().any(Provider::dirty)
    }

    pub fn discard(&mut self, id: &str) {
        self.drafts.remove(id);
        if self.pending.remove(id) {
            self.records.retain(|provider| provider.id != id);
            self.catalogs.remove(id);
            if self.selection.as_deref() == Some(id) {
                self.selection = None;
            }
        }
    }

    /// Refresh clean records only. Dirty drafts retain their original predecessor,
    /// so a later save detects a same-UUID external update instead of overwriting it.
    pub fn reconcile(&mut self, config: &Config) {
        let mut records: Vec<_> = config.agent_providers.iter().map(Provider::of).collect();
        for record in &self.records {
            if self.pending.contains(&record.id) {
                records.push(record.clone());
            }
        }
        self.drafts.retain(|id, draft| {
            if self.pending.contains(id) || draft.dirty() || self.editor.as_ref() == Some(id) {
                return true;
            }
            if let Some(record) = records.iter().find(|record| &record.id == id) {
                *draft = record.clone();
                true
            } else {
                false
            }
        });
        self.records = records;
    }

    pub fn save_with(
        &mut self,
        config: &mut Config,
        persist: impl FnOnce(&Config) -> std::io::Result<()>,
    ) -> Result<(), StoreError> {
        let Some(draft) = self.draft() else {
            return Ok(());
        };
        let candidate = draft.candidate().map_err(StoreError::Validation)?;
        self.commit(candidate, config, persist)
    }

    fn commit(
        &mut self,
        candidate: AgentProvider,
        config: &mut Config,
        persist: impl FnOnce(&Config) -> std::io::Result<()>,
    ) -> Result<(), StoreError> {
        let id = candidate.id.to_string();
        let baseline = self
            .drafts
            .get(&id)
            .or_else(|| self.records.iter().find(|p| p.id == id))
            .ok_or(StoreError::Conflict)?;
        let current = config
            .agent_providers
            .iter()
            .position(|p| p.id == candidate.id);
        if self.pending.contains(&id) {
            if current.is_some() {
                return Err(StoreError::Conflict);
            }
        } else if current.is_none_or(|index| config.agent_providers[index] != baseline.source) {
            return Err(StoreError::Conflict);
        }
        // Copy the latest Config, never the page's whole record snapshot.
        let mut next = config.clone();
        if let Some(index) = current {
            next.agent_providers[index] = candidate.clone();
        } else {
            next.agent_providers.push(candidate.clone());
        }
        persist(&next).map_err(|_| StoreError::Persistence)?;
        *config = next;
        self.pending.remove(&id);
        self.drafts.insert(id, Provider::of(&candidate));
        self.reconcile(config);
        Ok(())
    }

    pub fn toggle_with(
        &mut self,
        id: &str,
        config: &mut Config,
        persist: impl FnOnce(&Config) -> std::io::Result<()>,
    ) -> Result<(), StoreError> {
        if self.pending.contains(id) {
            return Err(StoreError::Unsaved);
        }
        if self.drafts.get(id).is_some_and(Provider::dirty) {
            return Err(StoreError::Unsaved);
        }
        self.reconcile(config);
        let mut candidate = self
            .records
            .iter()
            .find(|p| p.id == id)
            .ok_or(StoreError::Conflict)?
            .source
            .clone();
        candidate.enabled = !candidate.enabled;
        if candidate.enabled {
            candidate
                .validate_activation()
                .map_err(StoreError::Validation)?;
        }
        self.commit(candidate, config, persist)
    }

    pub fn delete_with(
        &mut self,
        id: &str,
        config: &mut Config,
        persist: impl FnOnce(&Config) -> std::io::Result<()>,
    ) -> Result<(), StoreError> {
        if self.pending.contains(id) {
            self.discard(id);
            self.hide();
            return Ok(());
        }
        let baseline = self
            .drafts
            .get(id)
            .or_else(|| self.records.iter().find(|p| p.id == id))
            .ok_or(StoreError::Conflict)?;
        let current = config
            .agent_providers
            .iter()
            .find(|p| p.id.to_string() == id)
            .ok_or(StoreError::Conflict)?;
        if *current != baseline.source {
            return Err(StoreError::Conflict);
        }
        if current.is_builtin() {
            return Err(StoreError::ReadOnly);
        }
        let mut next = config.clone();
        next.agent_providers.retain(|p| p.id.to_string() != id);
        if next
            .agent_provider
            .is_some_and(|provider| provider.to_string() == id)
        {
            next.agent_provider = None;
            next.agent_model = None;
        }
        persist(&next).map_err(|_| StoreError::Persistence)?;
        *config = next;
        self.drafts.remove(id);
        self.selection = None;
        self.hide();
        self.reconcile(config);
        Ok(())
    }

    pub fn add(&mut self, name: &str) -> String {
        let record = AgentProvider {
            name: name.into(),
            enabled: false,
            context: "200k".into(),
            max_output: NEW_PROVIDER_MAX_OUTPUT,
            ..AgentProvider::default()
        };
        self.add_record(record)
    }

    pub fn copy_custom(&mut self) -> Option<String> {
        let mut custom = self.draft()?.clone();
        custom.source.builtin = None;
        custom.enabled = false;
        let mut record = custom.candidate().ok()?;
        record.id = uuid::Uuid::new_v4();
        record.builtin = None;
        record.enabled = false;
        Some(self.add_record(record))
    }

    fn add_record(&mut self, record: AgentProvider) -> String {
        let id = record.id.to_string();
        self.records.push(Provider::of(&record));
        self.pending.insert(id.clone());
        self.catalogs.insert(id.clone(), record.models);
        id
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
        draft.models_edited = true;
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
            .chain(&draft.source.models)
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

    pub fn replace_catalog(&mut self, id: &str, models: Vec<String>) {
        self.catalogs.insert(id.to_string(), models);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoreError {
    Validation(ProviderFormError),
    Persistence,
    Conflict,
    Unsaved,
    ReadOnly,
}

#[cfg(test)]
pub(super) fn test_config() -> Config {
    let mut config = Config::default();
    config.agent_providers = (1..=2)
        .map(|id| AgentProvider {
            id: uuid::Uuid::from_u128(id),
            name: format!("Test {id}"),
            base_url: "https://example.invalid/v1".into(),
            api_key: "test-only-key".into(),
            context: "200k".into(),
            models: vec!["test-model".into()],
            ..AgentProvider::default()
        })
        .collect();
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_transactions_conflicts_and_curation() {
        let mut config = test_config();
        let ids: Vec<_> = config
            .agent_providers
            .iter()
            .map(|p| p.id.to_string())
            .collect();
        let mut store = Store::new(&config);
        store.open(&ids[0]);
        store.draft_mut().unwrap().name = "  changed  ".into();
        assert!(!store.open(&ids[0]));
        store.open(&ids[1]);
        store.draft_mut().unwrap().name = "other draft".into();
        store.open(&ids[0]);
        store.hide();
        assert_eq!(store.selection.as_ref(), Some(&ids[0]));
        store.open(&ids[0]);
        let before = config.agent_providers.clone();
        assert_eq!(
            store.save_with(&mut config, |_| Err(std::io::Error::other("test"))),
            Err(StoreError::Persistence)
        );
        assert_eq!(config.agent_providers, before);
        assert_eq!(store.draft().unwrap().name, "  changed  ");
        // An update to another UUID must survive saving this record.
        config.agent_providers[1].homepage = "https://other.invalid".into();
        store.save_with(&mut config, |_| Ok(())).unwrap();
        assert_eq!(config.agent_providers[0].name, "changed");
        assert_eq!(config.agent_providers[0].visible_models, None);
        assert_eq!(config.agent_providers[1].homepage, "https://other.invalid");
        assert_eq!(store.drafts[&ids[1]].name, "other draft");
        store.draft_mut().unwrap().models.clear();
        store.draft_mut().unwrap().models_edited = true;
        // Disable to allow an intentionally empty visible model list.
        store.draft_mut().unwrap().enabled = false;
        store.save_with(&mut config, |_| Ok(())).unwrap();
        assert_eq!(config.agent_providers[0].visible_models, Some(vec![]));
        assert_eq!(config.agent_providers[0].models, vec!["test-model"]);
        store.draft_mut().unwrap().key = "new-test-key".into();
        config.agent_providers[0].homepage = "https://external.invalid".into();
        store.reconcile(&config);
        assert_eq!(
            store.save_with(&mut config, |_| Ok(())),
            Err(StoreError::Conflict)
        );
        assert_eq!(store.draft().unwrap().key, "new-test-key");
        let new_id = store.add("new");
        store.open(&new_id);
        assert!(uuid::Uuid::parse_str(&new_id).is_ok());
        store.discard(&new_id);
        store.hide();
        assert!(!store.records.iter().any(|p| p.id == new_id));
        assert!(store.drafts.contains_key(&ids[1]));
    }

    #[test]
    fn enabling_deleting_and_new_save_are_transactional() {
        let mut config = test_config();
        let mut store = Store::new(&config);
        let id = config.agent_providers[0].id.to_string();
        config.agent_provider = Some(config.agent_providers[0].id);
        config.agent_model = Some("test-model".into());
        store.toggle_with(&id, &mut config, |_| Ok(())).unwrap();
        assert!(!config.agent_providers[0].enabled);
        assert!(config.agent_provider.is_some());
        let before = config.agent_providers.clone();
        assert_eq!(
            store.delete_with(&id, &mut config, |_| Err(std::io::Error::other("test"))),
            Err(StoreError::Persistence)
        );
        assert_eq!(config.agent_providers, before);
        assert!(config.agent_model.is_some());
        store.delete_with(&id, &mut config, |_| Ok(())).unwrap();
        assert_eq!(config.agent_provider, None);
        assert_eq!(config.agent_model, None);
        let id = store.add("incomplete disabled");
        store.open(&id);
        store.save_with(&mut config, |_| Ok(())).unwrap();
        assert!(
            config
                .agent_providers
                .iter()
                .any(|provider| provider.id.to_string() == id)
        );
        assert!(!store.has_unsaved());
        assert_eq!(
            store.toggle_with(&id, &mut config, |_| panic!("invalid route must not write")),
            Err(StoreError::Validation(ProviderFormError::BaseUrlNotHttp))
        );
    }

    #[test]
    fn builtin_copy_and_current_segments_preserve_metadata() {
        let mut config = test_config();
        config.agent_providers[0].builtin = Some("test-template".into());
        config.agent_providers[0].homepage = "  https://metadata.invalid  ".into();
        config.agent_providers[0].context = "262144".into();
        config.agent_providers[0].max_output = 8192;
        config.agent_providers[0].compression_threshold = CompressionThreshold::Absolute(100_000);
        let id = config.agent_providers[0].id.to_string();
        let mut store = Store::new(&config);
        store.open(&id);
        let draft = store.draft_mut().unwrap();
        draft.select_segment("context", 0);
        assert_eq!(draft.context, "262144");
        assert_eq!(draft.segment_index("context"), 2);
        assert_eq!(draft.segment_index("output"), 3);
        assert_eq!(draft.segment_index("compression"), 4);
        draft.key = "updated-test-key".into();
        store.save_with(&mut config, |_| Ok(())).unwrap();
        assert_eq!(
            config.agent_providers[0].homepage,
            "  https://metadata.invalid  "
        );
        let copy = store.copy_custom().unwrap();
        assert_ne!(copy, id);
        store.open(&copy);
        let draft = store.draft_mut().unwrap();
        assert_eq!(draft.source.builtin, None);
        assert!(!draft.enabled);
        draft.select_segment("context", 0);
        assert_eq!(draft.context, "200k");
    }

    #[test]
    fn catalogs_do_not_replace_selection_and_legacy_values_survive() {
        let mut config = test_config();
        config.agent_providers[0].context = "legacy-unknown".into();
        config.agent_providers[1].visible_models = Some(vec![]);
        let mut store = Store::new(&config);
        let id = config.agent_providers[0].id.to_string();
        store.open(&id);
        store.replace_catalog(&id, vec!["remote-model".into()]);
        assert_eq!(store.draft().unwrap().models, vec!["test-model"]);
        store.draft_mut().unwrap().name = "renamed".into();
        store.save_with(&mut config, |_| Ok(())).unwrap();
        assert_eq!(config.agent_providers[0].context, "legacy-unknown");
        assert_eq!(config.agent_providers[1].visible_models, Some(vec![]));
        assert!(store.add_model(" manual "));
        assert!(!store.add_model("manual"));
        assert_eq!(store.candidates("REMOTE").len(), 1);
    }
}
