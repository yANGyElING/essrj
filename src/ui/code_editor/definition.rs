use super::*;
use crate::ui::lsp;

struct BufferSnapshot {
    input: gpui::EntityId,
    edit_seq: u64,
    dirty: bool,
    saving: Option<u64>,
}

pub(super) struct Request {
    ticket: u64,
    pub(super) source: gpui::EntityId,
    tab: crate::core::machine::TabId,
    offset: usize,
    buffers: Vec<BufferSnapshot>,
    // Dropping the sole sender wakes the worker even during initialize. The
    // LspClient is then dropped (and its child killed/reaped) on that worker.
    _cancel: smol::channel::Sender<()>,
    _activity: [Subscription; 3],
}

async fn until_cancelled<T>(
    cancel: smol::channel::Receiver<()>,
    work: impl Future<Output = T>,
) -> Option<T> {
    smol::future::or(
        async {
            let _ = cancel.recv().await;
            None
        },
        async { Some(work.await) },
    )
    .await
}

impl Tty7App {
    fn definition_source(&self, window: &Window, cx: &gpui::App) -> Option<&OpenFile> {
        let code = self.tab_code()?;
        let f = code.active_file()?;
        (code.visible
            && !f.preview
            && window.is_window_active()
            && self.can_spawn_locally(cx)
            && f.host.id().is_local()
            && lsp::local_path(&f.path)
            && f.input.focus_handle(cx).is_focused(window)
            && lsp::supported(language_for_path(&f.path)))
        .then_some(f)
    }

    fn definition_buffers(&self) -> impl Iterator<Item = &OpenFile> {
        self.tab_code()
            .into_iter()
            .flat_map(|c| &c.files)
            .filter(|f| f.host.id().is_local())
    }

    pub(crate) fn cancel_editor_definition(&mut self) {
        self.editor.definition.take();
    }

    fn cancel_definition_ticket(&mut self, ticket: u64) {
        if self
            .editor
            .definition
            .as_ref()
            .is_some_and(|r| r.ticket == ticket)
        {
            self.cancel_editor_definition();
        }
    }

    pub(crate) fn cancel_inactive_definition(&mut self, window: &Window, cx: &gpui::App) {
        if let Some(r) = self.editor.definition.as_ref()
            && !self.definition_is_current(r, window, cx)
        {
            self.cancel_editor_definition();
        }
    }

    fn definition_is_current(&self, r: &Request, window: &Window, cx: &gpui::App) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|t| t.tree_id.get() == r.tab)
            && self.definition_source(window, cx).is_some_and(|f| {
                f.input.entity_id() == r.source && f.input.read(cx).cursor() == r.offset
            })
            && self
                .definition_buffers()
                .map(|f| (f.input.entity_id(), f.edit_seq))
                .eq(r.buffers.iter().map(|b| (b.input, b.edit_seq)))
    }

    fn check_definition(&mut self, ticket: u64, window: &Window, cx: &gpui::App) -> bool {
        if !self
            .editor
            .definition
            .as_ref()
            .is_some_and(|r| r.ticket == ticket)
        {
            return false;
        }
        self.cancel_inactive_definition(window, cx);
        self.editor.definition.is_some()
    }

    fn begin_definition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(u64, smol::channel::Receiver<()>)> {
        let f = self.definition_source(window, cx)?;
        let source = f.input.entity_id();
        let focus = f.input.focus_handle(cx);
        let offset = f.input.read(cx).cursor();
        self.cancel_editor_definition();
        self.editor.definition_serial += 1;
        let ticket = self.editor.definition_serial;
        let (cancel, rx) = smol::channel::bounded(1);
        let activity = [
            cx.on_blur(&focus, window, move |a, _, _| {
                a.cancel_definition_ticket(ticket)
            }),
            cx.observe_window_activation(window, move |a, w, _| {
                if !w.is_window_active() {
                    a.cancel_definition_ticket(ticket);
                }
            }),
            cx.observe_pending_input(window, move |a, w, c| {
                if a.editor
                    .definition
                    .as_ref()
                    .is_some_and(|r| r.ticket == ticket)
                {
                    a.cancel_inactive_definition(w, c);
                }
            }),
        ];
        self.editor.definition = Some(Request {
            ticket,
            source,
            tab: self.tabs[self.active].tree_id.get(),
            offset,
            buffers: self
                .definition_buffers()
                .map(|f| BufferSnapshot {
                    input: f.input.entity_id(),
                    edit_seq: f.edit_seq,
                    dirty: f.dirty,
                    saving: f.saving,
                })
                .collect(),
            _cancel: cancel,
            _activity: activity,
        });
        Some((ticket, rx))
    }

    pub(super) fn editor_definition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((ticket, cancel)) = self.begin_definition(window, cx) else {
            return false;
        };
        let f = self.definition_source(window, cx).unwrap();
        let source = f.path.clone();
        let host = f.host.clone();
        let offset = f.input.read(cx).cursor();
        let code = self.tab_code().unwrap();
        let workspaces = code.roots.clone();
        let docs = code
            .files
            .iter()
            .filter(|f| f.host.id().is_local() && lsp::local_path(&f.path))
            .filter_map(|f| {
                let language = language_for_path(&f.path);
                lsp::supported(language).then(|| lsp::Doc {
                    path: f.path.clone(),
                    language,
                    text: f.input.read(cx).text().clone(),
                })
            })
            .collect::<Vec<_>>();
        HostOps::run_in(
            host.clone(),
            window,
            cx,
            move |h| -> anyhow::Result<_> {
                let Some(mut found) = smol::block_on(until_cancelled(
                    cancel,
                    lsp::definition(&docs, &source, offset, &workspaces),
                ))
                .transpose()?
                .flatten() else {
                    return Ok(None);
                };
                found.path = h.canonicalize(&found.path)?;
                anyhow::ensure!(
                    lsp::local_path(&found.path),
                    "definition is not a local path"
                );
                Ok(Some(found))
            },
            move |app, result, window, cx| {
                app.definition_answer(ticket, host, result, window, cx);
            },
        );
        true
    }

    fn definition_answer(
        &mut self,
        ticket: u64,
        host: SharedHost,
        result: anyhow::Result<Option<lsp::Definition>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.check_definition(ticket, window, cx) {
            return;
        }
        let found = match result {
            Ok(Some(found)) => found,
            Ok(None) => {
                self.cancel_definition_ticket(ticket);
                return;
            }
            Err(e) => {
                self.cancel_definition_ticket(ticket);
                log::warn!("F12 definition: {e:#}");
                window.push_notification(
                    "F12: language server unavailable or definition lookup failed.",
                    cx,
                );
                return;
            }
        };
        if self
            .definition_buffers()
            .any(|f| f.host.id() == host.id() && f.path == found.path)
        {
            self.finish_definition(ticket, host, found, Ok(None), window, cx);
            return;
        }
        let path = found.path.clone();
        HostOps::run_in(
            host.clone(),
            window,
            cx,
            move |h| {
                let meta = h.stat(&path)?;
                anyhow::ensure!(meta.len <= MAX_FILE_BYTES);
                let bytes = h.read_file(&path, MAX_FILE_BYTES)?;
                anyhow::ensure!(!looks_binary(&bytes));
                Ok(Some((String::from_utf8(bytes)?, meta.mtime)))
            },
            move |app, text, window, cx| {
                app.finish_definition(ticket, host, found, text, window, cx);
            },
        );
    }

    fn finish_definition(
        &mut self,
        ticket: u64,
        host: SharedHost,
        found: lsp::Definition,
        text: anyhow::Result<Option<(String, Option<MTime>)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.check_definition(ticket, window, cx) {
            return;
        }
        // A save can clear dirty without changing edit_seq. If the server
        // used disk, both ends of the request must see a clean, idle buffer
        // with the same edit version (already checked above). This check
        // also runs after any asynchronous target read, before installation.
        let unsafe_disk_position = !found.sent.contains(&found.path)
            && self.definition_buffers().any(|f| {
                f.host.id() == host.id()
                    && f.path == found.path
                    && (f.dirty
                        || f.saving.is_some()
                        || !self
                            .editor
                            .definition
                            .as_ref()
                            .unwrap()
                            .buffers
                            .iter()
                            .any(|b| {
                                b.input == f.input.entity_id() && !b.dirty && b.saving.is_none()
                            }))
            });
        if unsafe_disk_position {
            self.cancel_definition_ticket(ticket);
            window.push_notification(
                "F12: target text may differ from the server's disk copy.",
                cx,
            );
            return;
        }
        self.cancel_definition_ticket(ticket);
        match text {
            Ok(Some((text, mtime))) => {
                self.editor_install_file(host, found.path, text, mtime, window, cx)
            }
            Ok(None) => {
                if !self.editor_activate_open(host.id(), &found.path, window, cx) {
                    return;
                }
            }
            Err(e) => {
                log::warn!("F12 target load: {e:#}");
                window.push_notification("F12: could not read the definition file.", cx);
                return;
            }
        }
        if let Some(target) = self.tab_code_mut().and_then(|c| c.active_file_mut()) {
            target.preview = false;
            let pos = lsp::convert::lsp_to_editor(
                target.input.read(cx).text(),
                found.position,
                found.encoding,
            );
            target
                .input
                .update(cx, |s, cx| s.set_cursor_position(pos, window, cx));
        }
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
    fn answer(path: PathBuf) -> lsp::Definition {
        lsp::Definition {
            path,
            position: Position::new(0, 0),
            encoding: lsp::convert::Encoding::Utf16,
            sent: Vec::new(),
        }
    }

    #[gpui::test]
    fn delayed_answer_cannot_resurrect_after_tab_or_focus_round_trip(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.ts");
        let dst = tmp.path().join("b.ts");
        let (ticket, cancelled) = app.update_in(&mut vcx, |a, w, c| {
            let h = a.active_host(c).unwrap();
            a.raise_code_overlay();
            a.editor_install_file(h.clone(), dst.clone(), "// target".into(), None, w, c);
            a.editor_install_file(h, src.clone(), "// source".into(), None, w, c);
            a.begin_definition(w, c).unwrap()
        });
        app.update_in(&mut vcx, |a, w, c| {
            a.activate(1, w, c);
            a.activate(0, w, c);
            a.focus_editor(w, c);
            assert!(cancelled.is_closed());
            let h = a.active_host(c).unwrap();
            a.definition_answer(ticket, h, Ok(Some(answer(dst.clone()))), w, c);
            assert_eq!(a.tab_code().unwrap().active_file().unwrap().path, src);
        });
        vcx.run_until_parked();
        let (ticket, cancelled) =
            app.update_in(&mut vcx, |a, w, c| a.begin_definition(w, c).unwrap());
        app.update_in(&mut vcx, |a, w, c| a.focus_active(w, c));
        vcx.run_until_parked();
        app.update_in(&mut vcx, |a, w, c| {
            a.focus_editor(w, c);
            assert!(cancelled.is_closed());
            a.definition_answer(
                ticket,
                a.active_host(c).unwrap(),
                Ok(Some(answer(dst))),
                w,
                c,
            );
            assert_eq!(a.tab_code().unwrap().active_file().unwrap().path, src);
        });
    }

    #[gpui::test]
    fn delayed_load_and_cancelled_initialize_do_not_displace_replacement(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.ts");
        let dst = tmp.path().join("b.ts");
        let unopened = tmp.path().join("not-open.ts");
        let (old, cancel) = app.update_in(&mut vcx, |a, w, c| {
            let h = a.active_host(c).unwrap();
            a.raise_code_overlay();
            a.editor_install_file(h.clone(), dst.clone(), "".into(), None, w, c);
            a.editor_install_file(h, src, "".into(), None, w, c);
            a.begin_definition(w, c).unwrap()
        });
        // The old worker is in an initialize future that never returns on its own.
        let (started, in_initialize) = smol::channel::bounded(1);
        let worker = std::thread::spawn(move || {
            smol::block_on(until_cancelled(cancel, async {
                started.send(()).await.unwrap();
                smol::future::pending::<()>().await
            }))
        });
        in_initialize.recv_blocking().unwrap();
        app.update_in(&mut vcx, |a, w, c| {
            a.editor_close_file(0, w, c);
            a.focus_editor(w, c);
            let (new, rx) = a.begin_definition(w, c).unwrap();
            assert_ne!(old, new);
            let h = a.active_host(c).unwrap();
            a.definition_answer(
                old,
                h.clone(),
                Err(anyhow::anyhow!("late initialize")),
                w,
                c,
            );
            assert!(!rx.is_closed());
            // Hold a successful load completion until after leaving and returning.
            a.activate(1, w, c);
            a.activate(0, w, c);
            a.focus_editor(w, c);
            a.finish_definition(
                new,
                h,
                answer(unopened.clone()),
                Ok(Some(("// read".into(), None))),
                w,
                c,
            );
            assert!(rx.is_closed());
            let code = a.tab_code().unwrap();
            assert_eq!(code.files.len(), 1);
            assert_eq!(code.active_file().unwrap().path, dst);
        });
        assert_eq!(worker.join().unwrap(), None);
    }

    #[gpui::test]
    fn disk_coordinate_for_unsent_dirty_target_in_other_root_is_rejected(
        cx: &mut gpui::TestAppContext,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a").join("source.ts");
        let dst = tmp.path().join("b").join("target.ts");
        for file in [&src, &dst] {
            fs::create_dir(file.parent().unwrap()).unwrap();
            fs::write(file.parent().unwrap().join("tsconfig.json"), "{}").unwrap();
            fs::write(file, "// on disk").unwrap();
        }
        let root = lsp::analysis_root(&src);
        assert!(lsp::document_in_root(&src, &root));
        assert!(!lsp::document_in_root(&dst, &root));
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |a, w, c| {
            a.raise_code_overlay();
            let h = a.active_host(c).unwrap();
            a.editor_install_file(h.clone(), dst.clone(), "// on disk".into(), None, w, c);
            a.tab_code_mut()
                .unwrap()
                .files
                .iter_mut()
                .find(|f| f.path == dst)
                .unwrap()
                .input
                .update(c, |s, c| s.insert("\n\n", w, c));
            a.editor_install_file(h, src.clone(), "// on disk".into(), None, w, c);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |a, w, c| {
            let (ticket, _) = a.begin_definition(w, c).unwrap();
            let mut found = answer(dst.clone());
            found.sent.push(src.clone());
            assert!(
                a.tab_code()
                    .unwrap()
                    .files
                    .iter()
                    .any(|f| f.path == dst && f.dirty)
            );
            assert!(a.check_definition(ticket, w, c));
            a.definition_answer(ticket, a.active_host(c).unwrap(), Ok(Some(found)), w, c);
            assert_eq!(a.tab_code().unwrap().active_file().unwrap().path, src);
            assert!(a.editor.definition.is_none());
        });
        assert_eq!(fs::read_to_string(dst).unwrap(), "// on disk");
    }

    /// A target outside the language project's root was never sent with
    /// `didOpen`, so the server answered from the copy on disk. A save that
    /// lands while that answer is in flight clears `dirty` without touching
    /// `edit_seq`, so nothing in the state at landing time says the answer
    /// described older contents. What the buffer held when the request went
    /// out has to decide.
    #[gpui::test]
    fn save_landing_while_answering_does_not_make_an_unsent_target_jumpable(
        cx: &mut gpui::TestAppContext,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let dir =
            crate::core::path_spelling::local_spelling_buf(tmp.path().canonicalize().unwrap());
        let src = dir.join("a").join("source.ts");
        let dst = dir.join("b").join("target.ts");
        for file in [&src, &dst] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file.parent().unwrap().join("tsconfig.json"), "{}").unwrap();
            fs::write(file, "// on disk").unwrap();
        }
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |a, w, c| {
            a.raise_code_overlay();
            let h = a.active_host(c).unwrap();
            a.editor_install_file(h.clone(), dst.clone(), "// on disk".into(), None, w, c);
            a.editor_install_file(h, src.clone(), "// on disk".into(), None, w, c);
            a.tab_code_mut().unwrap().roots = vec![dir.clone()];
            // Edited, with the save of that edit already in flight.
            let target = a
                .tab_code_mut()
                .unwrap()
                .files
                .iter_mut()
                .find(|f| f.path == dst)
                .unwrap();
            target.input.update(c, |s, c| s.insert("\n\n", w, c));
            target.dirty = true;
            target.saving = Some(target.edit_seq);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |a, w, c| {
            let (ticket, _) = a.begin_definition(w, c).unwrap();
            // The write lands before the answer does: saved and clean, with
            // `edit_seq` where the request found it.
            let target = a
                .tab_code_mut()
                .unwrap()
                .files
                .iter_mut()
                .find(|f| f.path == dst)
                .unwrap();
            target.saving = None;
            target.dirty = false;
            let mut found = answer(dst.clone());
            found.sent.push(src.clone());
            a.definition_answer(ticket, a.active_host(c).unwrap(), Ok(Some(found)), w, c);
            assert_eq!(a.tab_code().unwrap().active_file().unwrap().path, src);
            assert!(a.editor.definition.is_none());
        });
        assert_eq!(fs::read_to_string(dst).unwrap(), "// on disk");
    }

    /// The two cases that must keep jumping: a target the server was sent,
    /// and an untouched buffer in another root whose text still equals disk.
    #[gpui::test]
    fn sent_target_and_untouched_unsent_target_still_jump(cx: &mut gpui::TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let dir =
            crate::core::path_spelling::local_spelling_buf(tmp.path().canonicalize().unwrap());
        let src = dir.join("a").join("source.ts");
        let sent = dir.join("a").join("same_root.ts");
        let clean = dir.join("b").join("other_root.ts");
        for file in [&src, &sent, &clean] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file.parent().unwrap().join("tsconfig.json"), "{}").unwrap();
            fs::write(file, "// on disk").unwrap();
        }
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |a, w, c| {
            a.raise_code_overlay();
            let h = a.active_host(c).unwrap();
            a.editor_install_file(h.clone(), clean.clone(), "// on disk".into(), None, w, c);
            a.editor_install_file(h.clone(), sent.clone(), "// on disk".into(), None, w, c);
            a.editor_install_file(h, src.clone(), "// on disk".into(), None, w, c);
            a.tab_code_mut().unwrap().roots = vec![dir.clone()];
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |a, w, c| {
            let (ticket, _) = a.begin_definition(w, c).unwrap();
            let mut found = answer(sent.clone());
            found.position = Position::new(0, 4);
            found.sent.extend([src.clone(), sent.clone()]);
            a.definition_answer(ticket, a.active_host(c).unwrap(), Ok(Some(found)), w, c);
            let f = a.tab_code().unwrap().active_file().unwrap();
            assert_eq!(f.path, sent, "a target the server holds must still land");
            assert_eq!(f.input.read(c).cursor_position(), Position::new(0, 4));
            assert!(a.editor_activate_open(HostId::LOCAL, &src, w, c));
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |a, w, c| {
            let (ticket, _) = a.begin_definition(w, c).unwrap();
            let mut found = answer(clean.clone());
            found.sent.push(src.clone());
            a.definition_answer(ticket, a.active_host(c).unwrap(), Ok(Some(found)), w, c);
            assert_eq!(
                a.tab_code().unwrap().active_file().unwrap().path,
                clean,
                "an untouched buffer that still matches disk must land"
            );
            assert!(a.editor.definition.is_none());
        });
    }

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
                        a.editor.definition.is_none()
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
                a.editor.definition.is_some(),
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
            assert!(a.editor.definition.is_some());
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
