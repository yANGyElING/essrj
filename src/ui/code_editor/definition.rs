use super::*;
use crate::ui::lsp;

impl Tty7App {
    fn definition_source(&self, window: &Window, cx: &gpui::App) -> Option<&OpenFile> {
        let code = self.tab_code()?;
        let f = code.active_file()?;
        (code.visible
            && !f.preview
            && self.can_spawn_locally(cx)
            && f.host.id().is_local()
            && f.input.focus_handle(cx).is_focused(window)
            && lsp::supported(language_for_path(&f.path)))
        .then_some(f)
    }
    // File membership as well as versions: closing and reopening the same path
    // creates a different input. Never resolve a result into another tab's copy.
    fn definition_versions(&self) -> Vec<(gpui::EntityId, u64)> {
        self.tab_code()
            .into_iter()
            .flat_map(|c| &c.files)
            .filter(|f| f.host.id().is_local())
            .map(|f| (f.input.entity_id(), f.edit_seq))
            .collect()
    }
    pub(super) fn editor_definition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(f) = self.definition_source(window, cx) else {
            return false;
        };
        if self.editor.definition_busy {
            return true;
        }
        let source = f.path.clone();
        let host = f.host.clone();
        let id = f.input.entity_id();
        let offset = f.input.read(cx).cursor();
        let workspaces = self.tab_code().unwrap().roots.clone();
        let versions = self.definition_versions();
        let docs = self
            .tab_code()
            .unwrap()
            .files
            .iter()
            .filter(|f| f.host.id().is_local())
            .filter_map(|f| {
                let language = language_for_path(&f.path);
                lsp::supported(language).then(|| lsp::Doc {
                    path: f.path.clone(),
                    language,
                    text: f.input.read(cx).text().clone(),
                })
            })
            .collect::<Vec<_>>();
        self.editor.definition_busy = true;
        HostOps::run_in(
            host.clone(),
            window,
            cx,
            move |h| -> anyhow::Result<_> {
                let Some((path, pos, encoding)) =
                    smol::block_on(lsp::definition(&docs, &source, offset, &workspaces))?
                else {
                    return Ok(None);
                };
                let path = h.canonicalize(&path)?;
                // Load only when the snapshot had no buffer. Installation and cursor
                // movement share one guarded UI callback; no path-only pending cursor.
                let loaded = if docs.iter().any(|d| d.path == path) {
                    None
                } else {
                    let meta = h.stat(&path)?;
                    anyhow::ensure!(meta.len <= MAX_FILE_BYTES);
                    let bytes = h.read_file(&path, MAX_FILE_BYTES)?;
                    anyhow::ensure!(!looks_binary(&bytes));
                    Some((String::from_utf8(bytes)?, meta.mtime))
                };
                Ok(Some((path, pos, encoding, loaded)))
            },
            move |app, result, window, cx| {
                app.editor.definition_busy = false;
                if app.definition_versions() != versions
                    || !app.definition_source(window, cx).is_some_and(|f| {
                        f.input.entity_id() == id && f.input.read(cx).cursor() == offset
                    })
                {
                    return;
                }
                let (path, pos, enc, loaded) = match result {
                    Ok(Some(t)) => t,
                    Ok(None) => return,
                    Err(e) => {
                        log::warn!("F12 definition: {e:#}");
                        return;
                    }
                };
                if let Some((text, mtime)) = loaded {
                    app.editor_install_file(host, path, text, mtime, window, cx)
                } else if !app.editor_activate_open(host.id(), &path, window, cx) {
                    return;
                }
                if let Some(target) = app.tab_code_mut().and_then(|c| c.active_file_mut()) {
                    target.preview = false;
                    let position =
                        lsp::convert::lsp_to_editor(target.input.read(cx).text(), pos, enc);
                    target
                        .input
                        .update(cx, |s, cx| s.set_cursor_position(position, window, cx));
                }
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    const SOURCE: &str = "import { memory } from './target';\n/*🎉*/ memory();\n";
    const TARGET: &str = "\n\n/*🎉*/ export function memory() {}\n";
    #[gpui::test]
    #[ignore = "needs trusted external TTY7_LSP_NODE and TTY7_LSP_VTSLS"]
    fn f09_real_editor_jump_stale_and_save(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let dir =
            crate::core::path_spelling::local_spelling_buf(tmp.path().canonicalize().unwrap());
        let src = dir.join("source.ts");
        let dst = dir.join("target.ts");
        fs::write(dir.join("tsconfig.json"), "{}").unwrap();
        for p in [&src, &dst] {
            fs::write(p, "// disk\n").unwrap();
        }
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |a, w, c| {
            let h = a.active_host(c).unwrap();
            // Another tab's same path must not receive the change event.
            a.editor_install_file(h.clone(), dst.clone(), "// disk\n".into(), None, w, c);
            a.active = 1;
            a.raise_code_overlay();
            for (path, head) in [(&dst, TARGET), (&src, SOURCE)] {
                a.editor_install_file(h.clone(), path.clone(), "// disk\n".into(), None, w, c);
                let f = a.tab_code().unwrap().active_file().unwrap();
                f.input.update(c, |s, c| {
                    s.set_cursor_position(Position::new(0, 0), w, c);
                    s.insert(head, w, c)
                });
            }
            let f = a.tab_code().unwrap().active_file().unwrap();
            f.input
                .update(c, |s, c| s.set_cursor_position(Position::new(1, 8), w, c));
        });
        vcx.run_until_parked();
        let wait = |vcx: &mut gpui::VisualTestContext, saving: bool| {
            let until = Instant::now() + Duration::from_secs(80);
            loop {
                vcx.run_until_parked();
                if app.update_in(vcx, |a, _, _| {
                    if saving {
                        a.tab_code()
                            .unwrap()
                            .active_file()
                            .unwrap()
                            .saving
                            .is_none()
                    } else {
                        !a.editor.definition_busy
                    }
                }) {
                    break;
                }
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(15));
            }
        };
        vcx.simulate_keystrokes("f12");
        app.update_in(&mut vcx, |a, _, _| {
            assert!(
                a.editor.definition_busy,
                "F12 did not reach the focused editor"
            )
        });
        wait(&mut vcx, false);
        app.update_in(&mut vcx, |a, w, c| {
            let f = a.tab_code().unwrap().active_file().unwrap();
            assert_eq!(f.path, dst);
            assert_eq!(f.input.read(c).cursor_position(), Position::new(2, 22));
            assert!(a.tab_code().unwrap().files.iter().all(|f| f.dirty));
            assert!(!a.tabs[0].code.as_ref().unwrap().files[0].dirty);
            assert!(a.editor_activate_open(HostId::LOCAL, &src, w, c));
        });
        vcx.simulate_keystrokes("f12");
        app.update_in(&mut vcx, |a, w, c| {
            assert!(a.editor.definition_busy);
            let f = a
                .tab_code()
                .unwrap()
                .files
                .iter()
                .find(|f| f.path == dst)
                .unwrap();
            f.input.update(c, |s, c| s.insert("X", w, c));
        });
        wait(&mut vcx, false);
        assert_eq!(fs::read_to_string(&dst).unwrap(), "// disk\n");
        assert_eq!(fs::read_to_string(&src).unwrap(), "// disk\n");
        app.update_in(&mut vcx, |a, _, _| {
            assert_eq!(a.tab_code().unwrap().active_file().unwrap().path, src)
        });
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        });
        wait(&mut vcx, true);
        assert_eq!(
            fs::read_to_string(src).unwrap(),
            format!("{SOURCE}// disk\n")
        );
        assert_eq!(fs::read_to_string(dst).unwrap(), "// disk\n");
        app.update_in(&mut vcx, |a, _, _| {
            let f = a.tab_code().unwrap().active_file().unwrap();
            assert!(!f.dirty);
            assert_eq!(a.editor.saved.map(|s| s.0), Some(f.input.entity_id()));
        });
    }
}
