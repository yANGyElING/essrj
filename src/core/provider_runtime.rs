//! Private control files shared by the GUI and tty7-managed Pi processes.
use crate::core::agent_provider::AgentProvider;
use crate::core::config::Config;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(not(test))]
pub fn control_dir() -> Result<PathBuf> {
    tty7_core::core::managed_pi::control_dir()
}

#[cfg(test)]
pub fn control_dir() -> Result<PathBuf> {
    // Config isolation does not cover Pi's home-based control files. All GUI
    // test callers must share a scratch directory instead of the user's Pi state.
    static DIRECTORY: std::sync::LazyLock<std::io::Result<tempfile::TempDir>> =
        std::sync::LazyLock::new(tempfile::tempdir);
    match &*DIRECTORY {
        Ok(directory) => Ok(directory.path().to_path_buf()),
        Err(error) => bail!("cannot create test Pi control directory: {error}"),
    }
}

/// Publish only after Config has committed successfully. A failed publication
/// is a synchronization error, not a reason to claim the disk save failed.
pub fn publish_providers(config: &Config) -> Result<()> {
    publish_providers_at(config, &control_dir()?)
}

pub fn publish_providers_at(config: &Config, directory: &Path) -> Result<()> {
    tty7_core::core::managed_pi::publish_providers_at(config, directory).map(|_| ())
}

pub fn select_model(provider: &AgentProvider, model: &str, pane_id: u64) -> Result<String> {
    select_model_at(provider, model, pane_id, &control_dir()?)
}

pub fn select_model_at(
    provider: &AgentProvider,
    model: &str,
    pane_id: u64,
    directory: &Path,
) -> Result<String> {
    let instance = read_instance_target_at(pane_id, directory)?;
    select_model_for_instance_at(
        provider,
        model,
        pane_id,
        instance.as_ref().map(|target| target.instance_id.as_str()),
        directory,
    )
}

pub fn select_model_for_instance_at(
    provider: &AgentProvider,
    model: &str,
    pane_id: u64,
    expected_instance: Option<&str>,
    directory: &Path,
) -> Result<String> {
    begin_selection_update_at(pane_id, expected_instance, directory)?.commit(provider, model)
}

/// Holds the same pane lifecycle guard as Control.start/close. A failed update
/// drops only the guard, never the execution barrier: the old complete model
/// file must not authorize another send after a failed selection.
pub struct SelectionUpdate {
    directory: PathBuf,
    pane_id: u64,
    expected_instance: Option<String>,
    revision: String,
}

impl Drop for SelectionUpdate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(
            self.directory
                .join(format!("instance-guard-{}", self.pane_id)),
        );
    }
}

impl SelectionUpdate {
    fn assert_current(&self) -> Result<()> {
        let current = read_instance_target_at(self.pane_id, &self.directory)?;
        if current.as_ref().map(|target| target.instance_id.as_str())
            != self.expected_instance.as_deref()
        {
            bail!("Pi instance changed; select again in the new session");
        }
        Ok(())
    }

    pub fn commit(self, provider: &AgentProvider, model: &str) -> Result<String> {
        self.assert_current()?;
        if !provider.routable() || model.trim().is_empty() {
            bail!("Provider or model is not available for routing");
        }
        let mut selection = serde_json::json!({
            "v": 3, "paneId": self.pane_id, "selectionRevision": self.revision,
            "providerUuid": provider.id, "id": model.trim(),
        });
        if let Some(instance) = &self.expected_instance {
            selection["instanceId"] = instance.clone().into();
        }
        write_json(
            &self.directory,
            &format!("model-{}", self.pane_id),
            &selection,
        )?;
        self.assert_current()?;
        let barrier = self
            .directory
            .join(format!("selection-block-{}", self.pane_id));
        if read_value(&barrier)?
            .as_ref()
            .and_then(|value| value["selectionRevision"].as_str())
            != Some(self.revision.as_str())
        {
            bail!("Pi selection barrier changed; select again");
        }
        std::fs::remove_file(barrier)?;
        Ok(self.revision.clone())
    }
}

/// `None` explicitly means a captured local shell with no running instance,
/// not permission to discover and retarget a process that appeared later.
/// Establish this barrier before saving Config or publishing a selection.
pub fn begin_selection_update_at(
    pane_id: u64,
    expected_instance: Option<&str>,
    directory: &Path,
) -> Result<SelectionUpdate> {
    std::fs::create_dir_all(directory)?;
    std::fs::create_dir(directory.join(format!("instance-guard-{pane_id}")))?;
    let update = SelectionUpdate {
        directory: directory.to_owned(),
        pane_id,
        expected_instance: expected_instance.map(str::to_owned),
        revision: Uuid::new_v4().to_string(),
    };
    update.assert_current()?;
    write_json(
        directory,
        &format!("selection-block-{pane_id}"),
        &serde_json::json!({
            "v": 3, "paneId": pane_id, "selectionRevision": update.revision,
            "instanceId": expected_instance,
        }),
    )?;
    Ok(update)
}

fn write_json(directory: &Path, name: &str, value: &serde_json::Value) -> Result<()> {
    std::fs::create_dir_all(directory)?;
    crate::core::config::write_atomic_private(&directory.join(name), &serde_json::to_vec(value)?)?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteAck {
    pub v: u32,
    pub pane_id: u64,
    pub instance_id: String,
    pub selection_revision: String,
    pub config_revision: String,
    pub provider_uuid: String,
    pub id: String,
    pub status: String,
    pub error: Option<String>,
    #[serde(default)]
    pub thinking: Option<ThinkingAck>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingAck {
    pub supported: Vec<String>,
    pub requested: String,
    pub effective: String,
    pub source: String,
    pub toggle_only: bool,
    #[serde(default)]
    pub command_revision: Option<String>,
}

/// Publish to the captured pane only. A failed save must not look like a live change.
pub fn select_effort_at(
    level: &str,
    pane_id: u64,
    expected_instance: Option<&str>,
    directory: &Path,
) -> Result<String> {
    if !matches!(
        level,
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    ) {
        bail!("Invalid thinking level");
    }
    std::fs::create_dir_all(directory)?;
    std::fs::create_dir(directory.join(format!("instance-guard-{pane_id}")))?;
    // The existing selection guard also serializes effort against process replacement.
    let guard = SelectionUpdate {
        directory: directory.to_owned(),
        pane_id,
        expected_instance: expected_instance.map(str::to_owned),
        revision: Uuid::new_v4().to_string(),
    };
    guard.assert_current()?;
    write_json(
        directory,
        &format!("effort-{pane_id}"),
        &serde_json::json!({
            "v": 3, "paneId": pane_id,
            "revision": guard.revision, "level": level,
            "instanceId": expected_instance,
        }),
    )?;
    guard.assert_current()?;
    Ok(guard.revision.clone())
}

pub fn read_ack(pane_id: u64) -> Result<Option<RouteAck>> {
    read_ack_at(pane_id, &control_dir()?)
}

pub fn read_ack_at(pane_id: u64, directory: &Path) -> Result<Option<RouteAck>> {
    let path = directory.join(format!("ack-{pane_id}"));
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let ack: RouteAck =
        serde_json::from_slice(&raw).map_err(|_| anyhow::anyhow!("Invalid Pi acknowledgment"))?;
    if ack.v != 3 || ack.pane_id != pane_id {
        return Ok(None);
    }
    Ok(Some(ack))
}

/// A click targets a process, independently of its current route or ACK.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceTarget {
    pub pane_id: u64,
    pub instance_id: String,
}

pub fn read_instance_target_at(pane_id: u64, directory: &Path) -> Result<Option<InstanceTarget>> {
    Ok(
        read_instance_value_at(pane_id, directory)?.map(|instance| InstanceTarget {
            pane_id,
            instance_id: instance["instanceId"].as_str().unwrap().to_owned(),
        }),
    )
}

fn read_instance_value_at(pane_id: u64, directory: &Path) -> Result<Option<serde_json::Value>> {
    let instance = read_value(&directory.join(format!("instance-{pane_id}")))?;
    if let Some(instance) = &instance
        && (instance["v"] != 3
            || instance["paneId"].as_u64() != Some(pane_id)
            || instance["instanceId"].as_str().is_none_or(str::is_empty))
    {
        bail!("Invalid Pi instance identity");
    }
    Ok(instance)
}

/// Public identities only: no endpoint or credentials enter GUI state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTarget {
    pub v: u32,
    pub pane_id: u64,
    pub instance_id: String,
    pub selection_revision: String,
    pub provider_uuid: String,
    pub id: String,
    pub config_revision: String,
    /// Provenance of the selection file: `"model-command"` marks a pick made
    /// with `/model` inside managed Pi rather than a GUI pick. The GUI no longer
    /// adopts it — the model is configured outside the app — but the field stays
    /// part of the on-disk format. Identity comparisons ignore it.
    #[serde(default)]
    pub source: Option<String>,
}

impl RouteTarget {
    pub fn matches(&self, ack: &RouteAck) -> bool {
        self.v == 3
            && ack.v == 3
            && self.pane_id == ack.pane_id
            && !self.instance_id.is_empty()
            && self.instance_id == ack.instance_id
            && self.selection_revision == ack.selection_revision
            && self.config_revision == ack.config_revision
            && self.provider_uuid == ack.provider_uuid
            && self.id == ack.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteState {
    Unmanaged,
    Native(tty7_core::core::client_control::ClientState),
    /// A pane-local launch preference, not adoption by a running process.
    Startup {
        provider_uuid: String,
        id: String,
    },
    Waiting(RouteTarget),
    Confirmed(RouteTarget, RouteAck),
    Unavailable,
}

pub fn read_state(pane_id: u64) -> Result<RouteState> {
    read_state_at(pane_id, &control_dir()?)
}

pub fn read_state_at(pane_id: u64, directory: &Path) -> Result<RouteState> {
    if let Some(client) = tty7_core::core::client_control::read_state_at(pane_id, directory)? {
        return Ok(RouteState::Native(client));
    }
    let instance = read_instance_value_at(pane_id, directory)?;
    let instance_id = instance
        .as_ref()
        .and_then(|value| value["instanceId"].as_str());
    if std::fs::symlink_metadata(directory.join(format!("selection-block-{pane_id}")))
        .map(|_| true)
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Ok(false)
            } else {
                Err(error)
            }
        })?
        || directory.join("providers.block").try_exists()?
    {
        return Ok(RouteState::Unavailable);
    }
    let Some(selection) = read_value(&directory.join(format!("model-{pane_id}")))? else {
        return Ok(if instance.is_none() {
            RouteState::Unmanaged
        } else {
            RouteState::Unavailable
        });
    };
    let Some(shared) = read_value(&directory.join("providers.json"))? else {
        return Ok(RouteState::Unavailable);
    };
    let text = |value: &serde_json::Value, key: &str| -> Result<String> {
        value[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("Invalid Pi control identity"))
    };
    if selection["v"] != 3 || selection["paneId"].as_u64() != Some(pane_id) || shared["v"] != 3 {
        bail!("Invalid Pi route target");
    }
    if selection["instanceId"].as_str().is_some_and(|id| {
        Some(id) != instance_id
            && instance
                .as_ref()
                .and_then(|value| value["selectionInstanceId"].as_str())
                != Some(id)
    }) {
        return Ok(RouteState::Unavailable);
    }
    let provider_uuid = text(&selection, "providerUuid")?;
    let provider = shared["providers"].as_array().and_then(|providers| {
        providers
            .iter()
            .find(|provider| provider["providerUuid"].as_str() == Some(provider_uuid.as_str()))
    });
    let Some(provider) = provider else {
        return Ok(RouteState::Unavailable);
    };
    if provider["enabled"] != true {
        return Ok(RouteState::Unavailable);
    }
    if instance.is_none() {
        return Ok(RouteState::Startup {
            provider_uuid,
            id: text(&selection, "id")?,
        });
    }
    let target = RouteTarget {
        v: 3,
        pane_id,
        instance_id: instance_id.unwrap().to_owned(),
        selection_revision: text(&selection, "selectionRevision")?,
        provider_uuid,
        id: text(&selection, "id")?,
        config_revision: text(provider, "revision")?,
        source: selection["source"].as_str().map(str::to_owned),
    };
    let ack = read_ack_at(pane_id, directory)?;
    // Adoption is configuration confirmation, never proof of a successful request.
    // Historical sent files are intentionally ignored, including malformed ones.
    let ack = ack.filter(|ack| target.matches(ack));
    Ok(match ack {
        Some(ack) => RouteState::Confirmed(target, ack),
        None => RouteState::Waiting(target),
    })
}

fn read_value(path: &Path) -> Result<Option<serde_json::Value>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Do not forward serde diagnostics: malformed JSON can contain credentials.
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("Invalid Pi control file"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_tests_share_a_scratch_control_directory_not_the_user_home() {
        let directory = control_dir().unwrap();
        assert!(directory.is_dir());
        assert_ne!(
            directory,
            tty7_core::core::managed_pi::control_dir().unwrap()
        );
        assert_eq!(directory, control_dir().unwrap());
        assert_eq!(
            directory,
            std::thread::spawn(|| control_dir().unwrap())
                .join()
                .unwrap()
        );
    }

    #[test]
    fn startup_routes_require_valid_pane_selection_and_do_not_claim_adoption() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let provider = AgentProvider {
            base_url: "https://fixture.test/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["chosen".into()],
            ..Default::default()
        };
        let mut config = Config::default();
        config.agent_providers = vec![provider.clone()];
        publish_providers_at(&config, dir).unwrap();
        assert_eq!(read_state_at(1, dir).unwrap(), RouteState::Unmanaged);
        select_model_at(&provider, "chosen", 1, dir).unwrap();
        assert_eq!(
            read_state_at(1, dir).unwrap(),
            RouteState::Startup {
                provider_uuid: provider.id.to_string(),
                id: "chosen".into(),
            }
        );
        assert_eq!(read_state_at(2, dir).unwrap(), RouteState::Unmanaged);
        write_json(
            dir,
            "instance-1",
            &serde_json::json!({
                "v": 3, "paneId": 1, "instanceId": "process",
            }),
        )
        .unwrap();
        assert!(matches!(
            read_state_at(1, dir).unwrap(),
            RouteState::Waiting(_)
        ));
        select_model_at(&provider, "chosen", 1, dir).unwrap();
        std::fs::remove_file(dir.join("instance-1")).unwrap();
        assert_eq!(
            read_state_at(1, dir).unwrap(),
            RouteState::Unavailable,
            "an exited process selection is not a shell startup preference"
        );
        select_model_at(&provider, "chosen", 1, dir).unwrap();
        config.agent_providers[0].enabled = false;
        publish_providers_at(&config, dir).unwrap();
        assert_eq!(read_state_at(1, dir).unwrap(), RouteState::Unavailable);
    }

    #[test]
    fn model_command_selections_report_their_source() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let provider = AgentProvider {
            base_url: "https://fixture.test/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["one".into(), "two".into()],
            ..Default::default()
        };
        let mut config = Config::default();
        config.agent_providers = vec![provider.clone()];
        publish_providers_at(&config, dir).unwrap();
        write_json(
            dir,
            "instance-1",
            &serde_json::json!({"v": 3, "paneId": 1, "instanceId": "process"}),
        )
        .unwrap();
        select_model_at(&provider, "one", 1, dir).unwrap();
        let RouteState::Waiting(target) = read_state_at(1, dir).unwrap() else {
            panic!("a GUI selection awaits adoption");
        };
        assert_eq!(target.source, None);
        write_json(
            dir,
            "model-1",
            &serde_json::json!({
                "v": 3, "paneId": 1, "selectionRevision": "from-pi",
                "providerUuid": provider.id, "id": "two",
                "instanceId": "process", "source": "model-command",
            }),
        )
        .unwrap();
        let RouteState::Waiting(target) = read_state_at(1, dir).unwrap() else {
            panic!("a command selection awaits adoption");
        };
        assert_eq!(target.id, "two");
        assert_eq!(target.source.as_deref(), Some("model-command"));
    }

    #[test]
    fn selections_are_pane_local_and_publish_does_not_change_them() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        let provider = AgentProvider {
            name: "Fixture".into(),
            base_url: "http://127.0.0.1:1234/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["one".into(), "two".into()],
            ..Default::default()
        };
        config.agent_providers = vec![provider.clone()];
        select_model_at(&provider, "one", 1, directory.path()).unwrap();
        select_model_at(&provider, "two", 2, directory.path()).unwrap();
        let untouched = std::fs::read(directory.path().join("model-2")).unwrap();
        select_model_at(&provider, "two", 1, directory.path()).unwrap();
        publish_providers_at(&config, directory.path()).unwrap();
        assert_eq!(
            std::fs::read(directory.path().join("model-2")).unwrap(),
            untouched
        );
        let shared: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("providers.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            shared["providers"][0]["providerUuid"],
            provider.id.to_string()
        );
        config.agent_providers.clear();
        publish_providers_at(&config, directory.path()).unwrap();
        let deleted: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("providers.json")).unwrap(),
        )
        .unwrap();
        assert!(deleted["providers"].as_array().unwrap().is_empty());
        assert_eq!(
            std::fs::read(directory.path().join("model-2")).unwrap(),
            untouched
        );
    }
}
