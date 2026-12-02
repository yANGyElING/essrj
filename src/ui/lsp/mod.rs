//! A bounded definition-only session. No workspace writes, server commands or project launchers.
mod client;
pub(super) mod convert;
mod rpc;
mod servers;

use anyhow::{Context as _, Result};
use client::{LspClient, ServerEvent};
use convert::Encoding;
use gpui_component::Rope;
use lsp_types::{Position, Uri};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn supported(language: &str) -> bool {
    matches!(language, "typescript" | "tsx" | "javascript")
}

pub(super) fn local_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn path_to_uri(path: &Path) -> Option<Uri> {
    if !local_path(path) {
        return None;
    }
    let url = url::Url::from_file_path(path).ok()?;
    (url.host_str().is_none())
        .then(|| url.as_str().parse().ok())
        .flatten()
}
fn uri_to_path(uri: &Uri) -> Option<PathBuf> {
    let url = url::Url::parse(uri.as_str()).ok()?;
    if url.scheme() != "file" || url.host_str().is_some() {
        return None;
    }
    let path = url.to_file_path().ok()?;
    local_path(&path).then_some(path)
}

fn provides_definition(caps: &lsp_types::ServerCapabilities) -> bool {
    matches!(
        caps.definition_provider,
        Some(lsp_types::OneOf::Left(true) | lsp_types::OneOf::Right(_))
    )
}

fn workspace_configuration(params: &Value, settings: &Value) -> Value {
    Value::Array(
        params["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| servers::configuration_item(settings, item["section"].as_str()))
            .collect(),
    )
}

pub(super) struct Doc {
    pub path: PathBuf,
    pub language: &'static str,
    pub text: Rope,
}

pub(super) fn document_in_root(path: &Path, root: &Path) -> bool {
    local_path(path) && servers::root(path) == root
}

#[cfg(test)]
pub(super) fn analysis_root(path: &Path) -> PathBuf {
    servers::root(path)
}

pub(super) struct Definition {
    pub path: PathBuf,
    pub position: Position,
    pub encoding: Encoding,
    pub sent: Vec<PathBuf>,
}

pub(super) async fn definition(
    docs: &[Doc],
    source: &Path,
    offset: usize,
    workspaces: &[PathBuf],
) -> Result<Option<Definition>> {
    let root = servers::root(source);
    let uri = path_to_uri(&root).context("local root URI")?;
    let source_uri = path_to_uri(source).context("local source URI")?;
    let (node, script, cwd) =
        servers::command(source.parent().context("source directory")?, workspaces)?;
    // Do not make the repository the working directory of node or its children.
    let (client, events) = LspClient::spawn(
        "vtsls",
        &node,
        &[script.to_str().context("vtsls path")?, "--stdio"],
        &cwd,
    )?;
    let folders =
        json!([{"uri":uri,"name":root.file_name().unwrap_or_default().to_string_lossy()}]);
    let settings = json!({"typescript":{"disableAutomaticTypeAcquisition":true},"vtsls":{"autoUseWorkspaceTsdk":false,"tsserver":{"globalPlugins":[]}}});
    let serve = async {
        while let Ok(event) = events.recv().await {
            if let ServerEvent::Request { id, method, params } = event {
                let result = match method.as_str() {
                    "workspace/configuration" => Ok(workspace_configuration(&params, &settings)),
                    "workspace/workspaceFolders" => Ok(folders.clone()),
                    "workspace/applyEdit" => Ok(json!({"applied":false})),
                    _ => Err(rpc::ResponseError::method_not_found(&method)),
                };
                client.respond(id, result);
            }
        }
        smol::future::pending().await
    };
    let run = async {
        let init = client
            .initialize(json!({
                "processId": std::process::id(), "rootUri": uri, "workspaceFolders": folders,
                "capabilities": {
                    "general": {"positionEncodings": ["utf-16", "utf-8", "utf-32"]},
                    "workspace": {"configuration": true, "workspaceFolders": true},
                    "textDocument": {"definition": {"linkSupport": true}},
                }
            }))
            .await?;
        let caps: lsp_types::ServerCapabilities =
            serde_json::from_value(init["capabilities"].clone())?;
        client.open_gate();
        client.notify_raw("initialized", json!({}));
        if !provides_definition(&caps) {
            return Ok(None);
        }
        let enc = Encoding::from_kind(caps.position_encoding.as_ref());
        let mut sent = Vec::new();
        for doc in docs.iter().filter(|d| document_in_root(&d.path, &root)) {
            client.notify::<lsp_types::notification::DidOpenTextDocument>(
                lsp_types::DidOpenTextDocumentParams {
                    text_document: lsp_types::TextDocumentItem::new(
                        path_to_uri(&doc.path).context("document URI")?,
                        servers::language_id(&doc.path, doc.language).to_owned(),
                        1,
                        doc.text.to_string(),
                    ),
                },
            );
            sent.push(doc.path.clone());
        }
        let text = &docs
            .iter()
            .find(|d| d.path == source)
            .context("source buffer")?
            .text;
        let params = lsp_types::GotoDefinitionParams {
            text_document_position_params: lsp_types::TextDocumentPositionParams::new(
                lsp_types::TextDocumentIdentifier::new(source_uri),
                convert::offset_to_lsp(text, offset, enc),
            ),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        use lsp_types::GotoDefinitionResponse as R;
        let target = match client
            .request::<lsp_types::request::GotoDefinition>(params)
            .await?
        {
            Some(R::Scalar(l)) => Some((l.uri, l.range.start)),
            Some(R::Array(ls)) => ls.into_iter().next().map(|l| (l.uri, l.range.start)),
            Some(R::Link(ls)) => ls
                .into_iter()
                .next()
                .map(|l| (l.target_uri, l.target_selection_range.start)),
            None => None,
        };
        Ok(target.and_then(|(uri, position)| {
            Some(Definition {
                path: uri_to_path(&uri)?,
                position,
                encoding: enc,
                sent,
            })
        }))
    };
    let session = async {
        let result = run.await;
        if client
            .request_raw_within("shutdown", Value::Null, Duration::from_secs(1))
            .await
            .is_ok()
        {
            client.notify_raw("exit", Value::Null);
            for _ in 0..20 {
                if client.reap_if_exited() {
                    break;
                }
                smol::Timer::after(Duration::from_millis(25)).await;
            }
        }
        result
    };
    let result = smol::future::or(session, serve).await;
    client.kill();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_file_uris_do_not_round_trip() {
        let remote: Uri = "file://server/share/main.ts".parse().unwrap();
        assert!(uri_to_path(&remote).is_none());
        #[cfg(windows)]
        assert!(path_to_uri(Path::new(r"\\server\share\main.ts")).is_none());
    }

    #[test]
    fn definition_must_be_advertised_and_not_false() {
        for (json, expected) in [
            (json!({}), false),
            (json!({"definitionProvider": false}), false),
            (json!({"definitionProvider":true}), true),
            (json!({"definitionProvider":{}}), true),
        ] {
            assert_eq!(
                provides_definition(&serde_json::from_value(json).unwrap()),
                expected
            );
        }
    }

    #[test]
    fn workspace_configuration_preserves_item_order_and_answers_unknown_sections() {
        let settings = json!({"vtsls": {"tsserver": {"globalPlugins": []}}});
        let params = json!({"items": [
            {"section": "vtsls.tsserver.unknown"},
            {"section": "vtsls.tsserver"},
            {},
            {"section": ""},
        ]});
        assert_eq!(
            workspace_configuration(&params, &settings),
            json!([{}, {"globalPlugins": []}, settings, settings]),
        );
    }

    // OS process probe, separate from F12 behavior: force the fallback kill
    // with a child that would otherwise stay alive indefinitely.
    #[test]
    #[ignore = "needs TTY7_LSP_NODE"]
    fn f09_process_reap_probe() {
        let dir = tempfile::tempdir().unwrap();
        let (node, _, cwd) = servers::command(dir.path(), &[dir.path().to_owned()]).unwrap();
        let (client, events) =
            LspClient::spawn("probe", &node, &["-e", "setInterval(()=>{},1000)"], &cwd).unwrap();
        assert!(!client.has_exited());
        client.kill();
        assert!(client.reap_if_exited());
        smol::block_on(smol::future::or(
            async {
                assert!(matches!(events.recv().await, Ok(ServerEvent::Exited)));
            },
            async {
                smol::Timer::after(Duration::from_secs(3)).await;
                panic!("child pipe stayed open");
            },
        ));
    }
}
