//! Small, private title sidecars. Never store source prompts or edit transcripts.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::cli_agent::CLIAgent;

#[derive(Serialize, Deserialize)]
struct Record {
    agent: String,
    session_id: String,
    title: String,
    /// What kind of change the session asked for, as the title helper read it.
    /// Absent on every sidecar written before the helper was asked for it:
    /// a title without a kind is still a title, so the field is optional and
    /// never invalidates a record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
}

/// One stored title and, when the helper named one, the kind of work it read
/// out of the session's prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredTitle {
    pub title: String,
    pub kind: Option<String>,
}

pub fn valid_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title == title.trim()
        && title.chars().count() <= 15
        && !title
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
}

pub fn key(agent: CLIAgent, session: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(agent.slug().as_bytes());
    hash.update(b"\0");
    hash.update(session.as_bytes());
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn directory() -> Option<PathBuf> {
    Some(
        crate::core::managed_pi::control_dir()
            .ok()?
            .join("session-titles"),
    )
}

pub fn load_at(dir: &Path, agent: CLIAgent, session: &str) -> Option<String> {
    load_record_at(dir, agent, session).map(|stored| stored.title)
}

/// The whole sidecar: the title, and the kind when the helper named one.
pub fn load_record_at(dir: &Path, agent: CLIAgent, session: &str) -> Option<StoredTitle> {
    use std::io::Read as _;
    let file = std::fs::File::open(dir.join(format!("{}.json", key(agent, session)))).ok()?;
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    (record.agent == agent.slug() && record.session_id == session && valid_title(&record.title))
        .then(|| StoredTitle {
            title: record.title,
            // A kind outside the vocabulary is dropped rather than shown: the
            // chip names one of five things, and an unknown key would be a
            // sixth nobody asked for.
            kind: record
                .kind
                .filter(|kind| crate::core::pi_one_shot::valid_kind(kind)),
        })
}

pub fn save_at(dir: &Path, agent: CLIAgent, session: &str, title: &str) -> std::io::Result<()> {
    save_titled_at(dir, agent, session, title, None)
}

/// Stores a title and, when the helper named one, its kind. A kind the
/// vocabulary does not know is an error rather than something to persist:
/// the chip reads it back, so a wrong key would surface as a wrong label.
pub fn save_titled_at(
    dir: &Path,
    agent: CLIAgent,
    session: &str,
    title: &str,
    kind: Option<&str>,
) -> std::io::Result<()> {
    if !valid_title(title)
        || session.is_empty()
        || session.len() > 1024
        || kind.is_some_and(|kind| !crate::core::pi_one_shot::valid_kind(kind))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid title identity",
        ));
    }
    std::fs::create_dir_all(dir)?;
    let record = Record {
        agent: agent.slug().into(),
        session_id: session.into(),
        title: title.into(),
        kind: kind.map(str::to_owned),
    };
    let bytes = serde_json::to_vec(&record)?;
    crate::core::config::write_atomic_private(
        &dir.join(format!("{}.json", key(agent, session))),
        &bytes,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecars_are_scoped_and_validated() {
        let dir = std::env::temp_dir().join(format!("tty7-title-test-{}", uuid::Uuid::new_v4()));
        save_at(&dir, CLIAgent::Pi, "../../session", "修复标题同步").unwrap();
        assert_eq!(
            load_at(&dir, CLIAgent::Pi, "../../session").as_deref(),
            Some("修复标题同步")
        );
        assert_eq!(load_at(&dir, CLIAgent::Claude, "../../session"), None);
        assert!(save_at(&dir, CLIAgent::Pi, "s", "bad\ntitle").is_err());
        assert!(save_at(&dir, CLIAgent::Pi, "s", "bad\u{2028}title").is_err());
        assert!(save_at(&dir, CLIAgent::Pi, "s", "bad\u{2029}title").is_err());
        assert!(save_at(&dir, CLIAgent::Pi, "s", "1234567890123456").is_err());
        // The kind travels with the title, and only a known one is stored.
        save_titled_at(&dir, CLIAgent::Pi, "k", "修复侧栏间距", Some("bug")).unwrap();
        assert_eq!(
            load_record_at(&dir, CLIAgent::Pi, "k"),
            Some(StoredTitle {
                title: "修复侧栏间距".into(),
                kind: Some("bug".into()),
            })
        );
        assert!(save_titled_at(&dir, CLIAgent::Pi, "k", "标题", Some("chore")).is_err());
        // A sidecar written before kinds existed still loads as a title.
        std::fs::write(
            dir.join(format!("{}.json", key(CLIAgent::Pi, "old"))),
            r#"{"agent":"pi","session_id":"old","title":"旧标题"}"#.as_bytes(),
        )
        .unwrap();
        assert_eq!(
            load_record_at(&dir, CLIAgent::Pi, "old"),
            Some(StoredTitle {
                title: "旧标题".into(),
                kind: None,
            })
        );
        assert!(!key(CLIAgent::Pi, "../../session").contains('/'));
        std::fs::write(
            dir.join(format!("{}.json", key(CLIAgent::Pi, "s"))),
            b"not json",
        )
        .unwrap();
        assert_eq!(load_at(&dir, CLIAgent::Pi, "s"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
