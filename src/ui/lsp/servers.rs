use std::ffi::OsStr;
use std::path::{Path, PathBuf};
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

pub(super) fn command(root: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
    let external = |key| -> anyhow::Result<PathBuf> {
        let path = PathBuf::from(
            std::env::var_os(key)
                .ok_or_else(|| anyhow::anyhow!("set {key} to a trusted absolute path"))?,
        );
        anyhow::ensure!(path.is_absolute());
        let path = path.canonicalize()?;
        anyhow::ensure!(path.is_file() && !path.starts_with(root.canonicalize()?));
        Ok(crate::core::path_spelling::local_spelling_buf(path))
    };
    Ok((external("TTY7_LSP_NODE")?, external("TTY7_LSP_VTSLS")?))
}
