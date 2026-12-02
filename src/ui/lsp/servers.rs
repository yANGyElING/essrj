use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// One item of a `workspace/configuration` answer: the part of `settings`
/// under the dotted `section`, or all of it when none is named. A section
/// tty7 sets nothing for gets an empty object rather than `null` — several
/// servers read fields off the answer and fail on a null.
pub(crate) fn configuration_item(
    settings: &serde_json::Value,
    section: Option<&str>,
) -> serde_json::Value {
    let Some(section) = section.filter(|s| !s.is_empty()) else {
        return settings.clone();
    };
    section
        .split('.')
        .try_fold(settings, |value, key| value.get(key))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
}

const FALLBACK_MARKERS: &[&str] = &[".git", ".hg", ".jj"];
/// The `languageId` a server expects in `didOpen`, which is finer-grained
/// than the editor's highlighting language: JSX and TSX are their own ids.
pub(crate) fn language_id(path: &Path, language: &str) -> &'static str {
    let ext = path
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match (language, ext.as_str()) {
        ("javascript", "jsx") => "javascriptreact",
        ("tsx", _) => "typescriptreact",
        ("typescript", _) => "typescript",
        ("javascript", _) => "javascript",
        ("rust", _) => "rust",
        ("python", _) => "python",
        ("go", _) => "go",
        ("c", _) => "c",
        ("cpp", _) => "cpp",
        _ => "plaintext",
    }
}

// Limit automatic startup to a known stdio server using its bundled SDK.
// In particular do not resolve scripts from node_modules/.bin or PATH.
pub(super) fn root(file: &Path) -> PathBuf {
    let dir = file.parent().unwrap_or(file);
    let home = std::env::home_dir();
    let ancestors = || {
        dir.ancestors()
            .take_while(|p| p.parent().is_some() && Some(*p) != home.as_deref())
    };
    let marked = |p: &&Path, names: &[&str]| names.iter().any(|m| p.join(m).exists());
    ancestors()
        .find(|p| marked(p, &["tsconfig.json", "jsconfig.json", "package.json"]))
        .or_else(|| ancestors().find(|p| marked(p, FALLBACK_MARKERS)))
        .unwrap_or(dir)
        .to_owned()
}

// Analysis picks the nearest language marker. Launch policy instead excludes
// EVERY declared workspace and enclosing project/checkout (including linked
// worktrees whose .git marker is a file). Never narrow it to a package.
fn launch_scopes(source_dir: &Path, workspaces: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    let mut scopes = Vec::new();
    for dir in std::iter::once(source_dir).chain(workspaces.iter().map(PathBuf::as_path)) {
        anyhow::ensure!(dir.is_absolute());
        let dir = dir.canonicalize()?;
        anyhow::ensure!(dir.is_dir());
        for ancestor in dir.ancestors() {
            for marker in FALLBACK_MARKERS
                .iter()
                .chain(["package.json", "tsconfig.json", "jsconfig.json"].iter())
            {
                match std::fs::symlink_metadata(ancestor.join(marker)) {
                    Ok(_) => {
                        scopes.push(ancestor.to_owned());
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if !workspaces.is_empty() {
            scopes.push(dir);
        }
    }
    anyhow::ensure!(!scopes.is_empty(), "no workspace or checkout boundary");
    scopes.sort();
    scopes.dedup();
    Ok(scopes)
}

struct Launch {
    node: PathBuf,
    script: PathBuf,
    cwd: PathBuf,
}

fn checked_launch(scopes: &[PathBuf], node: &Path, script: &Path) -> anyhow::Result<Launch> {
    let external = |p: &Path| -> anyhow::Result<PathBuf> {
        anyhow::ensure!(p.is_absolute());
        let resolved = p.canonicalize()?;
        for ancestor in resolved.ancestors() {
            for scope in scopes {
                anyhow::ensure!(
                    !same_file::is_same_file(ancestor, scope)?,
                    "LSP tool or cwd is inside workspace"
                );
            }
        }
        Ok(crate::core::path_spelling::local_spelling_buf(resolved))
    };
    let node = external(node)?;
    let script = external(script)?;
    anyhow::ensure!(node.is_file() && script.is_file());
    let cwd = external(
        script
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing tool cwd"))?,
    )?;
    Ok(Launch { node, script, cwd })
}

pub(super) fn command(
    dir: &Path,
    workspaces: &[PathBuf],
) -> anyhow::Result<(PathBuf, PathBuf, PathBuf)> {
    let explicit = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("set {key} to a trusted absolute path"))
    };
    let scopes = launch_scopes(dir, workspaces)?;
    let launch = checked_launch(
        &scopes,
        &explicit("TTY7_LSP_NODE")?,
        &explicit("TTY7_LSP_VTSLS")?,
    )?;
    Ok((launch.node, launch.script, launch.cwd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn analysis_package_is_not_the_tool_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let pkg = repo.join("packages/app");
        let tools = tmp.path().join("tools");
        fs::create_dir_all(&pkg).unwrap();
        fs::create_dir(&tools).unwrap();
        fs::write(repo.join(".git"), "worktree marker").unwrap();
        fs::write(pkg.join("package.json"), "{}").unwrap();
        assert_eq!(root(&pkg.join("main.ts")), pkg);
        let scopes = launch_scopes(&pkg, &[]).unwrap();
        let node = tools.join("node");
        let js = tools.join("entry.js");
        let inside = repo.join("tool");
        for p in [&node, &js, &inside] {
            fs::write(p, b"").unwrap();
        }
        assert!(checked_launch(&scopes, &inside, &js).is_err());
        assert!(checked_launch(&scopes, &node, &inside).is_err());
        assert!(checked_launch(&scopes, &node, &js).is_ok());
        assert!(
            checked_launch(
                &launch_scopes(&pkg, &[tmp.path().to_owned()]).unwrap(),
                &node,
                &js
            )
            .is_err()
        );
        assert!(launch_scopes(&tools, &[repo.join("missing")]).is_err());
    }
}
