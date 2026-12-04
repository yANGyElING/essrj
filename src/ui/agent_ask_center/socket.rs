use super::*;
use serde_json::{Value, json};
use tty7_core::core::ask_v1::{self, Answer, Ask};

type Reply = Arc<dyn Fn(Value) -> std::io::Result<()> + Send + Sync>;
struct Event(AnyWindowHandle, u64, String, Value, Reply);
static EVENTS: Mutex<Option<smol::channel::Sender<Event>>> = Mutex::new(None);

#[derive(Clone)]
pub(super) struct SocketAsk {
    request: Ask,
    reply: Reply,
    previews: Arc<Mutex<std::collections::HashMap<String, String>>>,
    pub(super) note: Entity<InputState>,
    pub(super) global_note: Entity<InputState>,
}

pub(crate) fn socket_event(
    owner: AnyWindowHandle,
    pane: u64,
    id: String,
    message: Value,
    reply: Reply,
) {
    if let Some(tx) = EVENTS.lock().unwrap().as_ref() {
        let _ = tx.try_send(Event(owner, pane, id, message, reply));
    }
}

pub(super) fn init(cx: &mut App) {
    let (tx, rx) = smol::channel::unbounded();
    *EVENTS.lock().unwrap() = Some(tx);
    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            receive(event, cx);
        }
    })
    .detach();
}

fn receive(Event(owner, pane, id, frame, reply): Event, cx: &mut AsyncApp) {
    match frame.get("type").and_then(Value::as_str) {
        Some("ask") => {
            if !reserve(owner, pane, id, frame, reply.clone(), cx) {
                let _ = reply(json!({"type":"decline"}));
            }
        }
        Some("claimed") => {
            let shown = write_async(cx, |state| {
                let at = state.reservations.iter().position(|card| card.id == id)?;
                let card = state.reservations.remove(at);
                let desk = state.desk(owner);
                if desk.sheet.is_none() && desk.front == Some(pane) && card.blocking() {
                    desk.show(&id);
                } else if desk.sheet.is_none() && !desk.panel {
                    desk.panel = true;
                    desk.peek = Some(Instant::now() + PEEK);
                    desk.generation += 1;
                }
                let peek = desk.peek.is_some();
                state.asks.push(card);
                Some(peek)
            })
            .flatten();
            if shown == Some(true) {
                schedule_peek(owner, cx);
            }
            if shown.is_some() {
                refresh(owner, cx);
                tick(id, owner, cx);
            }
        }
        Some("rejected") => {
            write_async(cx, |state| {
                if let Some(card) = state.ask(&id) {
                    card.phase = Phase::Pending;
                    card.failed = true;
                }
            });
            refresh(owner, cx);
        }
        Some("closed" | "disconnected") => {
            let automatic = frame.get("status").and_then(Value::as_str) == Some("autopilot");
            let peeking = write_async(cx, |state| {
                state.reservations.retain(|card| card.id != id);
                if automatic
                    && let Some(card) = state.ask(&id)
                    && let Some(socket) = &card.socket
                    && let Some(Ok(answers)) = frame
                        .get("answers")
                        .cloned()
                        .map(serde_json::from_value::<Vec<Answer>>)
                    && socket.request.valid_answer(&answers, None)
                {
                    for (slot, answer) in answers.into_iter().enumerate() {
                        card.draft.selected[slot] = answer.choices;
                        card.draft.texts[slot] = answer.text.unwrap_or_default();
                        card.draft.notes[slot] = answer.note.unwrap_or_default();
                    }
                    card.phase = Phase::Automatic;
                    let previous: Vec<_> = state
                        .asks
                        .iter()
                        .filter(|card| {
                            card.owner == owner && card.phase == Phase::Automatic && card.id != id
                        })
                        .map(|card| card.id.clone())
                        .collect();
                    for previous in previous {
                        state.remove(&previous);
                    }
                    let reserved = state.reserved(owner);
                    let desk = state.desk(owner);
                    if !reserved && desk.sheet.is_none() && (!desk.panel || desk.peek.is_some()) {
                        desk.panel = true;
                        desk.peek = Some(Instant::now() + PEEK);
                        desk.generation += 1;
                        return true;
                    }
                } else if !state
                    .ask(&id)
                    .is_some_and(|card| card.phase == Phase::Automatic)
                {
                    state.remove(&id);
                }
                false
            }) == Some(true);
            if peeking {
                schedule_peek(owner, cx);
            }
            refresh(owner, cx);
        }
        _ => {}
    }
}

// Match the TextView parser: keep Markdown formatting without rendering images or HTML.
pub(super) fn preview_text(source: &str) -> String {
    use markdown::mdast::Node;
    fn collect(node: &Node, ranges: &mut Vec<std::ops::Range<usize>>) {
        if matches!(
            node,
            Node::Image(_) | Node::ImageReference(_) | Node::Html(_)
        ) {
            if let Some(pos) = node.position() {
                ranges.push(pos.start.offset..pos.end.offset);
            }
        } else if let Some(children) = node.children() {
            for child in children {
                collect(child, ranges);
            }
        }
    }
    let options = markdown::ParseOptions::gfm();
    let Ok(tree) = markdown::to_mdast(source, &options) else {
        return String::new();
    };
    let mut ranges = Vec::new();
    collect(&tree, &mut ranges);
    if ranges.is_empty() {
        return source.to_owned();
    }
    let mut text = source.to_owned();
    for range in ranges.drain(..).rev() {
        text.replace_range(range, " ");
    }
    // Removing markup may expose a construct that was not active in the input.
    let Ok(tree) = markdown::to_mdast(&text, &options) else {
        return String::new();
    };
    collect(&tree, &mut ranges);
    if ranges.is_empty() {
        text
    } else {
        String::new()
    }
}

fn reserve(
    owner: AnyWindowHandle,
    pane: u64,
    id: String,
    frame: Value,
    reply: Reply,
    cx: &mut AsyncApp,
) -> bool {
    let Ok(ask) = serde_json::from_value::<Ask>(frame) else {
        return false;
    };
    if !ask.valid()
        || ask.expired()
        || read_async(cx, |state| {
            state.reserved(owner)
                || state
                    .desks
                    .iter()
                    .any(|desk| desk.owner == owner && desk.sheet.is_some())
        }) != Some(false)
    {
        return false;
    }
    let Ok((input, note, global_note)) = owner.update(cx, |_, window, cx| {
        (
            cx.new(|cx| {
                InputState::new(window, cx)
                    .multi_line(true)
                    .placeholder(t(L10nKey::AskOther))
            }),
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::AskQuestionNote))),
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::AskGlobalNote))),
        )
    }) else {
        return false;
    };
    let questions = ask
        .questions
        .iter()
        .enumerate()
        .map(|(index, q)| EmmaAskQuestion {
            index,
            header: q.header.clone(),
            title: q.title.clone(),
            question: q.question.clone(),
            preview: q.preview.clone(),
            multi_select: q.multi_select,
            options: q
                .options
                .iter()
                .enumerate()
                .map(|(index, o)| tty7_core::core::managed_pi::EmmaAskOption {
                    index,
                    label: o.label.clone(),
                    description: o.description.clone(),
                    preview: o.preview.clone(),
                })
                .collect(),
        })
        .collect();
    let first = &ask.questions[0];
    let request = EmmaGateRequest {
        pane_id: pane.to_string(),
        request_id: id.clone(),
        tool_call_id: String::new(),
        kind: "ask".into(),
        stage: String::new(),
        title: [&first.title, &first.header, &first.question]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_default(),
        question: String::new(),
        preview: String::new(),
        options: Vec::new(),
        questions,
    };
    let mut draft = Draft::new(&request);
    for (slot, q) in ask.questions.iter().enumerate() {
        draft.selected[slot] = q.recommended.clone();
    }
    let reserved = write_async(cx, |state| {
        state.reservations.push(AskCard {
            socket: Some(SocketAsk {
                request: ask,
                reply: reply.clone(),
                previews: Default::default(),
                note,
                global_note,
            }),
            id: id.clone(),
            request: Arc::new(request),
            ask: None,
            protocol: AskProtocol::Legacy,
            owner,
            pane: Some(pane),
            input,
            draft,
            phase: Phase::Pending,
            snoozed: false,
            failed: false,
            note_needs_answer: false,
        })
    });
    if reserved.is_none() {
        return false;
    }
    if reply(json!({"type":"claim"})).is_ok() {
        return true;
    }
    write_async(cx, |state| state.reservations.retain(|card| card.id != id));
    false
}

fn tick(id: String, owner: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        loop {
            let Some(deadline) = read_async(cx, |state| {
                state.asks.iter().find(|card| card.id == id)?.deadline()
            })
            .flatten() else {
                break;
            };
            if !refresh(owner, cx) || deadline <= ask_v1::now_ms() {
                break;
            }
            let wait = deadline.saturating_sub(ask_v1::now_ms()).min(1000);
            cx.background_executor()
                .timer(Duration::from_millis(wait))
                .await;
        }
    })
    .detach();
}

impl AskCard {
    pub(super) fn preview(&self, source: &str) -> String {
        let Some(socket) = &self.socket else {
            return source.to_owned();
        };
        let mut previews = socket.previews.lock().unwrap();
        if let Some(preview) = previews.get(source) {
            return preview.clone();
        }
        let preview = preview_text(source);
        previews.insert(source.to_owned(), preview.clone());
        preview
    }

    pub(super) fn editable(&self) -> bool {
        self.phase == Phase::Pending && !self.socket.as_ref().is_some_and(|s| s.request.expired())
    }
    pub(super) fn blocking(&self) -> bool {
        self.socket.as_ref().is_none_or(|s| s.request.blocking)
    }
    pub(super) fn partial(&self) -> bool {
        self.socket.as_ref().is_some_and(|s| s.request.partial())
    }
    pub(super) fn document(&self) -> bool {
        self.socket
            .as_ref()
            .is_some_and(|s| s.request.mode == ask_v1::Mode::Document)
    }
    pub(super) fn deadline(&self) -> Option<u64> {
        self.socket.as_ref()?.request.deadline_at
    }
    pub(super) fn free_text(&self, slot: usize) -> bool {
        self.socket
            .as_ref()
            .is_none_or(|s| s.request.questions[slot].allow_free_text)
    }
    pub(super) fn notes(&self) -> bool {
        self.socket.as_ref().is_some_and(|s| s.request.is_pi())
    }
    pub(super) fn wire_agent(&self) -> Option<CLIAgent> {
        Some(match self.socket.as_ref()?.request.agent {
            ask_v1::Agent::Pi => CLIAgent::Pi,
            ask_v1::Agent::ClaudeCode => CLIAgent::Claude,
            ask_v1::Agent::Codex => CLIAgent::Codex,
        })
    }
    pub(super) fn exclusive_text(&self, slot: usize) -> bool {
        single(&self.request, slot) || self.socket.as_ref().is_some_and(|s| !s.request.is_pi())
    }
    pub(super) fn picked(&self, draft: &Draft, slot: usize) -> Vec<usize> {
        if self.exclusive_text(slot) && !text_of(draft, slot).is_empty() {
            Vec::new()
        } else {
            draft.selected.get(slot).cloned().unwrap_or_default()
        }
    }

    pub(super) fn submit_socket(&self, window: &mut Window, cx: &mut App) {
        let Some(socket) = &self.socket else {
            return;
        };
        let draft = live(self, cx);
        if !self.partial()
            && let Some(open) = first_open(&self.request, &draft)
        {
            set_step(&self.id, open, window, cx);
            return;
        }
        let populated = |text: &str| (!text.trim().is_empty()).then(|| text.trim().to_owned());
        let active_note = socket.note.read(cx).value();
        let answers: Vec<Answer> = (0..socket.request.questions.len())
            .map(|slot| Answer {
                choices: self.picked(&draft, slot),
                text: populated(text_of(&draft, slot)),
                note: if slot == draft.step {
                    populated(&active_note)
                } else {
                    populated(&draft.notes[slot])
                },
            })
            .collect();
        if let Some(slot) = answers
            .iter()
            .position(|a| a.note.is_some() && a.choices.is_empty() && a.text.is_none())
        {
            set_step(&self.id, slot, window, cx);
            write(cx, |state| {
                if let Some(card) = state.ask(&self.id) {
                    card.note_needs_answer = true;
                    card.failed = false;
                }
            });
            window.refresh();
            return;
        }
        let note = populated(&socket.global_note.read(cx).value());
        let mut frame = json!({"type":"answer", "answers":answers});
        if let Some(note) = &note {
            frame["note"] = json!(note);
        }
        if !socket.request.valid_answer(&answers, note.as_deref())
            || serde_json::to_vec(&frame).is_ok_and(|bytes| bytes.len() >= 256 * 1024)
        {
            write(cx, |state| {
                if let Some(card) = state.ask(&self.id) {
                    card.failed = true;
                    card.note_needs_answer = false;
                }
            });
            window.refresh();
            return;
        }
        self.send_socket(frame, window, cx);
    }

    pub(super) fn send_socket(&self, frame: Value, window: &mut Window, cx: &mut App) {
        if !self.editable() {
            return;
        }
        if let Some(socket) = &self.socket {
            let sent = (socket.reply)(frame).is_ok();
            write(cx, |state| {
                if let Some(card) = state.ask(&self.id) {
                    if sent {
                        card.phase = Phase::Submitting;
                    }
                    card.failed = !sent;
                    card.note_needs_answer = false;
                }
            });
            window.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn reservation_rejection_retry_and_disconnect_close_the_loop(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let (owner, pane) = app.update_in(&mut vcx, |app, window, cx| {
            (
                window.window_handle(),
                app.tabs[app.active]
                    .pane
                    .focused_or_first(window, cx)
                    .unwrap()
                    .entity_id()
                    .as_u64(),
            )
        });
        let frames = Arc::new(Mutex::new(Vec::new()));
        let reply: Reply = {
            let frames = frames.clone();
            Arc::new(move |frame| {
                frames.lock().unwrap().push(frame);
                Ok(())
            })
        };
        let offer = json!({"type":"ask","agent":"pi","questions":[{"question":"A long question that must remain readable in full", "options":[{"label":"Yes"},{"label":"No"}]}]});
        let mut acx = cx.to_async();
        receive(
            Event(
                owner,
                pane,
                "socket-test".into(),
                offer.clone(),
                reply.clone(),
            ),
            &mut acx,
        );
        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(read(cx, |state| state.reservations.len()), Some(1));
            assert!(
                read(cx, |state| state
                    .asks
                    .iter()
                    .all(|card| card.id != "socket-test"))
                .unwrap()
            );
        });
        app.update_in(&mut vcx, |_, _, cx| {
            write(cx, |state| {
                let mut gate = state.reservations[0].clone();
                gate.id = "competing-gate".into();
                gate.socket = None;
                assert_eq!(admit(state, gate), (false, false));
                assert!(state.desk(owner).sheet.is_none());
                state.remove("competing-gate");
            });
        });
        assert_eq!(frames.lock().unwrap()[0]["type"], "claim");
        receive(
            Event(
                owner,
                pane,
                "socket-test".into(),
                json!({"type":"claimed"}),
                reply.clone(),
            ),
            &mut acx,
        );
        app.update_in(&mut vcx, |_, window, cx| {
            let current = card("socket-test", cx).unwrap();
            assert!(ask_lines(&current, &current.request.questions[0])[1].is_some());
            write(cx, |state| {
                state.ask("socket-test").unwrap().draft.selected[0] = vec![0]
            });
            submit("socket-test", window, cx);
            assert_eq!(card("socket-test", cx).unwrap().phase, Phase::Submitting);
            put_aside("socket-test", window, cx);
            assert_eq!(pending_count(owner, cx), 1);
        });
        receive(
            Event(
                owner,
                pane,
                "socket-test".into(),
                json!({"type":"rejected"}),
                reply.clone(),
            ),
            &mut acx,
        );
        app.update_in(&mut vcx, |_, window, cx| {
            assert_eq!(card("socket-test", cx).unwrap().draft.selected[0], vec![0]);
            assert!(card("socket-test", cx).unwrap().editable());
            submit("socket-test", window, cx);
        });
        receive(
            Event(
                owner,
                pane,
                "socket-test".into(),
                json!({"type":"closed","status":"answered"}),
                reply.clone(),
            ),
            &mut acx,
        );
        app.update_in(&mut vcx, |_, _, cx| {
            assert!(card("socket-test", cx).is_none())
        });
        receive(
            Event(owner, pane, "next".into(), offer.clone(), reply.clone()),
            &mut acx,
        );
        receive(
            Event(
                owner,
                pane,
                "next".into(),
                json!({"type":"disconnected"}),
                reply.clone(),
            ),
            &mut acx,
        );
        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(read(cx, |state| state.reservations.len()), Some(0))
        });
        receive(
            Event(owner, pane, "last".into(), offer.clone(), reply.clone()),
            &mut acx,
        );
        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(read(cx, |state| state.reservations.len()), Some(1))
        });
        receive(
            Event(
                owner,
                pane,
                "last".into(),
                json!({"type":"disconnected"}),
                reply,
            ),
            &mut acx,
        );
    }

    #[test]
    fn previews_keep_markdown_but_remove_images_and_html() {
        let text = preview_text(
            "# 标题\n\n**正文** ![remote](https://example.com/pixel)\n\n![ref][img]\n\n[img]: https://example.com/image\n\n<img src=\"https://example.com/raw\">\n",
        );
        assert!(text.contains("# 标题"));
        assert!(text.contains("**正文**"));
        assert!(!text.contains("!["));
        assert!(!text.contains("<img"));
        assert_eq!(preview_text("`![literal](image)`"), "`![literal](image)`");
    }
}
