//! Public client observations and commands. No SDK, endpoint or authentication data.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientSelection {
    pub provider: String,
    pub id: String,
    pub thinking: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientState {
    pub v: u32,
    pub kind: String,
    pub source: String,
    pub pane_id: u64,
    pub instance_id: String,
    pub pid: u32,
    pub sequence: u64,
    pub updated_at: u64,
    pub capabilities: Vec<String>,
    pub actual: ClientSelection,
    pub busy: bool,
    pub status: String,
    pub command_id: Option<String>,
    pub error: Option<String>,
}

fn read(path: &Path) -> Result<Option<serde_json::Value>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => bail!("Client control file unavailable"),
    };
    if bytes.len() > 4 * 1024 * 1024 {
        bail!("Client control file too large");
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| anyhow::anyhow!("Invalid client control file"))
}

pub fn read_state_at(pane: u64, directory: &Path) -> Result<Option<ClientState>> {
    let Some(value) = read(&directory.join(format!("client-state-{pane}")))? else {
        return Ok(None);
    };
    let state: ClientState =
        serde_json::from_value(value).map_err(|_| anyhow::anyhow!("Invalid client state"))?;
    let owner = read(&directory.join(format!("client-owner-{pane}")))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    if state.v != 1
        || state.pane_id != pane
        || state.instance_id.is_empty()
        || state.sequence == 0
        || state.kind != "pi"
        || state.source != "native"
        || state.pid == 0
        || state.updated_at > now.saturating_add(1000)
        || now.saturating_sub(state.updated_at) > 5000
        || !owner.as_ref().is_some_and(|owner| {
            owner["v"] == 1
                && owner["paneId"] == pane
                && owner["instanceId"] == state.instance_id
                && owner["pid"] == state.pid
                && owner["active"] == true
        })
    {
        return Ok(None);
    }
    Ok(Some(state))
}

pub fn select_model_at(
    target: &ClientState,
    provider: &str,
    id: &str,
    directory: &Path,
) -> Result<String> {
    if !target
        .capabilities
        .iter()
        .any(|capability| capability == "select-model")
        || provider.is_empty()
        || id.trim().is_empty()
    {
        bail!("Client does not support this selection");
    }
    let guard = directory.join(format!("client-guard-{}", target.pane_id));
    std::fs::create_dir(&guard)?;
    let result = (|| {
        let Some(current) = read_state_at(target.pane_id, directory)? else {
            bail!("Client instance changed; select again");
        };
        if current.instance_id != target.instance_id {
            bail!("Client instance changed; select again");
        }
        let command_id = uuid::Uuid::new_v4().to_string();
        crate::core::config::write_atomic_private(
            &directory.join(format!("client-command-{}", target.pane_id)),
            &serde_json::to_vec(&serde_json::json!({
                "v": 1, "paneId": target.pane_id, "instanceId": target.instance_id,
                "commandId": command_id, "baseSequence": target.sequence, "provider": provider, "id": id,
            }))?,
        )?;
        Ok(command_id)
    })();
    let _ = std::fs::remove_dir(guard);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(directory: &Path) -> ClientState {
        let state = ClientState {
            v: 1,
            kind: "pi".into(),
            source: "native".into(),
            pane_id: 1,
            instance_id: "one".into(),
            pid: std::process::id(),
            sequence: 3,
            updated_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            capabilities: vec!["select-model".into()],
            actual: ClientSelection {
                provider: "native".into(),
                id: "a".into(),
                thinking: "off".into(),
            },
            busy: false,
            status: "observed".into(),
            command_id: None,
            error: None,
        };
        std::fs::write(
            directory.join("client-state-1"),
            serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();
        std::fs::write(
            directory.join("client-owner-1"),
            serde_json::to_vec(&serde_json::json!({
                "v":1,"paneId":1,"instanceId":"one","pid":state.pid,"active":true
            }))
            .unwrap(),
        )
        .unwrap();
        state
    }
    #[test]
    fn native_command_is_instance_bound_and_does_not_touch_managed_files() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let target = fixture(dir);
        let command = select_model_at(&target, "tty7-fixture", "b", dir).unwrap();
        let value = read(&dir.join("client-command-1")).unwrap().unwrap();
        assert_eq!(value["commandId"], command);
        assert_eq!(value["baseSequence"], 3);
        assert!(!dir.join("model-1").exists());
        assert!(!dir.join("ack-1").exists());
        let mut stale = target.clone();
        stale.instance_id = "old".into();
        assert!(select_model_at(&stale, "p", "c", dir).is_err());
        std::fs::remove_file(dir.join("client-owner-1")).unwrap();
        assert!(read_state_at(1, dir).unwrap().is_none());
    }
    #[test]
    fn stale_heartbeat_is_not_a_live_client() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut target = fixture(dir);
        target.updated_at = 1;
        std::fs::write(
            dir.join("client-state-1"),
            serde_json::to_vec(&target).unwrap(),
        )
        .unwrap();
        assert!(read_state_at(1, dir).unwrap().is_none());
    }
}
