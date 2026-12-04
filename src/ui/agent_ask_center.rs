//! tty7's notification centre for the asks its bridge claims from Emma.
//!
//! Only a claimed ask reaches this module: the Pi bridge writes a private
//! request file and folds a one-line notice into the pane status. Anything
//! unclaimed stays with Emma's own terminal questionnaire.
//!
//! An ask is a question an agent is blocked on, so it is shown where the
//! person already is and nowhere else:
//!
//! * the pane in front owns its ask — its sheet opens over the window, its
//!   bottom edge just above the line the person types into, and stays until
//!   it is answered or put aside;
//! * an ask from any other pane never takes the screen. It lands in the
//!   centre behind the bell, which opens by itself for a few seconds to say
//!   so and then folds back;
//! * putting a sheet aside (`Esc`, a click outside, "Later") answers nothing.
//!   The ask waits in the centre and greets the person again the next time
//!   its pane comes to the front.
//!
//! A card ends on an answer, a cancel, the producer withdrawing the request,
//! the window closing, or its `expires` deadline passing.

mod socket;
pub(crate) use socket::socket_event;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Context,
    ElementId, Entity, FocusHandle, Focusable, Global, MouseButton, Pixels, SharedString, Window,
    div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use tty7_core::core::ask_protocol::{AskAnswer, AskRequest};
use tty7_core::core::managed_pi::{
    AskAnswerEntry, EmmaAskQuestion, EmmaGateRequest, write_ask_answer, write_gate_answer,
};

use crate::core::cli_agent::CLIAgent;
use crate::terminal::notification::{AskProtocol, Notification};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::sidebar_motion::{MOVE, STATE, sticky_animation};

/// How long the centre stays open after it opened by itself.
const PEEK: Duration = Duration::from_secs(6);
/// How long "Submitted" stays on the sheet before the sheet leaves.
const SETTLE: Duration = Duration::from_millis(420);
/// How often a pending ask renews its lease on the request file.
const LEASE: Duration = Duration::from_secs(4);

const SHEET_WIDTH: f32 = 560.;
const GATE_WIDTH: f32 = 720.;
const PANEL_WIDTH: f32 = 320.;
const SHEET_VERTICAL_MARGIN: f32 = 16.;

static SENDER: Mutex<Option<smol::channel::Sender<Notification>>> = Mutex::new(None);

#[derive(Default)]
struct CenterGlobal(Mutex<CenterState>);
impl Global for CenterGlobal {}

#[derive(Default)]
struct CenterState {
    /// Every pending ask, oldest first.
    asks: Vec<AskCard>,
    reservations: Vec<AskCard>,
    /// What each window is showing of them.
    desks: Vec<Desk>,
}

/// One window's view of the centre.
struct Desk {
    owner: AnyWindowHandle,
    /// The ask whose sheet is open.
    sheet: Option<String>,
    /// Whether the list behind the bell is open.
    panel: bool,
    /// Set while the list opened by itself: when it folds back.
    peek: Option<Instant>,
    /// Bumped whenever a surface appears, so its entrance replays.
    generation: usize,
    /// Where the bell was last painted; the list hangs from it.
    anchor: Option<Bounds<Pixels>>,
    focus: Option<FocusHandle>,
    /// The sheet opened and has not taken the keyboard yet.
    grab_focus: bool,
    /// A surface of ours had the keyboard on the last frame.
    held: bool,
    /// The pane that was in front the last time this window rendered.
    front: Option<u64>,
}

impl Desk {
    fn new(owner: AnyWindowHandle) -> Self {
        Self {
            owner,
            sheet: None,
            panel: false,
            peek: None,
            generation: 0,
            anchor: None,
            focus: None,
            grab_focus: false,
            held: false,
            front: None,
        }
    }

    fn show(&mut self, id: &str) {
        self.sheet = Some(id.to_owned());
        self.panel = false;
        self.peek = None;
        self.grab_focus = true;
        self.generation += 1;
    }
}

impl CenterState {
    fn reserved(&self, owner: AnyWindowHandle) -> bool {
        self.reservations.iter().any(|card| card.owner == owner)
    }

    fn desk(&mut self, owner: AnyWindowHandle) -> &mut Desk {
        if let Some(at) = self.desks.iter().position(|desk| desk.owner == owner) {
            return &mut self.desks[at];
        }
        self.desks.push(Desk::new(owner));
        self.desks.last_mut().expect("just pushed")
    }

    fn ask(&mut self, id: &str) -> Option<&mut AskCard> {
        self.asks.iter_mut().find(|ask| ask.id == id)
    }

    fn remove(&mut self, id: &str) {
        if let Some(card) = self.asks.iter().find(|ask| ask.id == id)
            && card.protocol == AskProtocol::V1
            && let Some(ask) = &card.ask
        {
            ask.unclaim();
        }
        self.asks.retain(|ask| ask.id != id);
        for desk in &mut self.desks {
            if desk.sheet.as_deref() == Some(id) {
                desk.sheet = None;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Pending,
    Submitting,
    Automatic,
    /// Written. The sheet says so for [`SETTLE`] and then leaves.
    Done,
}

#[derive(Clone)]
struct AskCard {
    socket: Option<socket::SocketAsk>,
    id: String,
    request: Arc<EmmaGateRequest>,
    /// The v1 wire request, when this card speaks `tty7-ask/v1` rather than
    /// Emma's legacy gate file. Answers go back through this shape.
    ask: Option<Arc<AskRequest>>,
    protocol: AskProtocol,
    owner: AnyWindowHandle,
    pane: Option<u64>,
    input: Entity<InputState>,
    draft: Draft,
    phase: Phase,
    /// Put aside by hand; stays in the centre until its pane comes back.
    snoozed: bool,
    /// The last write failed; the sheet says so until the next attempt.
    failed: bool,
    note_needs_answer: bool,
}

/// What the person has chosen so far. Kept apart from the card so the rules
/// that turn it into an answer can be tested without a window.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Draft {
    step: usize,
    /// Per question: the chosen options, by their own `index`.
    selected: Vec<Vec<usize>>,
    /// Per question: the free-text answer.
    texts: Vec<String>,
    notes: Vec<String>,
}

impl Draft {
    fn new(request: &EmmaGateRequest) -> Self {
        let slots = slots(request);
        Self {
            step: 0,
            selected: vec![Vec::new(); slots],
            texts: vec![String::new(); slots],
            notes: vec![String::new(); slots],
        }
    }
}

/// A flat request is one question; a questionnaire has one slot per question.
fn slots(request: &EmmaGateRequest) -> usize {
    request.questions.len().max(1)
}

/// Whether a slot takes one answer. A flat request has no flag and is read
/// as single choice, which is what its radio-shaped options say.
fn single(request: &EmmaGateRequest, slot: usize) -> bool {
    request
        .questions
        .get(slot)
        .is_none_or(|question| !question.multi_select)
}

fn text_of(draft: &Draft, slot: usize) -> &str {
    draft.texts.get(slot).map_or("", |text| text.trim())
}

/// The options that count for a slot. Emma rejects a single-choice answer
/// carrying both an option and text, so there the typed answer — the later,
/// more specific act — replaces the option.
fn picked(request: &EmmaGateRequest, draft: &Draft, slot: usize) -> Vec<usize> {
    if single(request, slot) && !text_of(draft, slot).is_empty() {
        return Vec::new();
    }
    draft.selected.get(slot).cloned().unwrap_or_default()
}

fn answered(request: &EmmaGateRequest, draft: &Draft, slot: usize) -> bool {
    !picked(request, draft, slot).is_empty() || !text_of(draft, slot).is_empty()
}

fn first_open(request: &EmmaGateRequest, draft: &Draft) -> Option<usize> {
    (0..slots(request)).find(|slot| !answered(request, draft, *slot))
}

fn answers(request: &EmmaGateRequest, draft: &Draft) -> Vec<AskAnswerEntry> {
    (0..slots(request))
        .filter(|slot| answered(request, draft, *slot))
        .map(|slot| {
            let text = text_of(draft, slot);
            AskAnswerEntry {
                // Emma matches on the question's own index, not its position.
                question_index: request.questions.get(slot).map_or(0, |q| q.index),
                option_indexes: picked(request, draft, slot),
                text: (!text.is_empty()).then(|| text.to_owned()),
                notes: None,
            }
        })
        .collect()
}

/// Build an answer only when every question has a non-empty response.
///
/// The wire protocol requires one answer entry per question. Keep this check
/// next to the UI serializer as a second line of defence: `submit` normally
/// stops at `first_open`, but a stale input snapshot must never produce an
/// empty or partial answer file.
fn complete_answers(request: &EmmaGateRequest, draft: &Draft) -> Option<Vec<AskAnswerEntry>> {
    let result = answers(request, draft);
    (result.len() == slots(request)).then_some(result)
}

/// Choose an option. Returns whether the slot's typed answer was dropped,
/// which a single choice does: picking an option after typing means the
/// option, and the two cannot travel together.
fn choose(request: &EmmaGateRequest, draft: &mut Draft, slot: usize, option: usize) -> bool {
    let Some(values) = draft.selected.get_mut(slot) else {
        return false;
    };
    if !single(request, slot) {
        match values.iter().position(|index| *index == option) {
            Some(at) => {
                values.remove(at);
            }
            None => values.push(option),
        }
        return false;
    }
    *values = vec![option];
    draft
        .texts
        .get_mut(slot)
        .is_some_and(|text| !std::mem::take(text).is_empty())
}

fn is_gate(request: &EmmaGateRequest) -> bool {
    match request.kind.as_str() {
        "gate" => true,
        "ask" => false,
        // Older requests predate `kind`; only the flat stage-gate shape qualifies.
        _ => {
            !request.options.is_empty()
                && request
                    .options
                    .iter()
                    .all(|option| !option.action.is_empty())
        }
    }
}

/// The gate's option for one of its two buttons: `stash` on the quiet one,
/// every other action on the primary.
fn gate_choice(request: &EmmaGateRequest, stash: bool) -> Option<usize> {
    request
        .options
        .iter()
        .find(|option| (option.action == "stash") == stash)
        .map(|option| option.index)
}

fn gate_label(request: &EmmaGateRequest, index: usize) -> String {
    request
        .options
        .iter()
        .find(|option| option.index == index)
        .map(|option| option.label.clone())
        .unwrap_or_default()
}

fn title_of(request: &EmmaGateRequest) -> String {
    let title = request.title.trim();
    if title.is_empty() {
        "Emma".to_owned()
    } else {
        title.to_owned()
    }
}

pub(crate) fn init(cx: &mut App) {
    let mut sender = SENDER.lock().unwrap();
    if sender.is_some() {
        #[cfg(test)]
        if !cx.has_global::<CenterGlobal>() {
            cx.set_global(CenterGlobal::default());
        }
        return;
    }
    let (tx, rx) = smol::channel::bounded::<Notification>(32);
    *sender = Some(tx);
    drop(sender);
    cx.set_global(CenterGlobal::default());
    socket::init(cx);
    cx.spawn(async move |cx| {
        while let Ok(notification) = rx.recv().await {
            open(notification, cx);
        }
    })
    .detach();
}

#[cfg_attr(test, allow(dead_code))]
pub(crate) fn show(notification: Notification) {
    let sent = SENDER
        .lock()
        .ok()
        .and_then(|sender| sender.as_ref().map(|tx| tx.try_send(notification).is_ok()))
        .unwrap_or(false);
    if !sent {
        log::warn!("agent ask presentation unavailable or full");
    }
}

fn read<T>(cx: &App, f: impl FnOnce(&CenterState) -> T) -> Option<T> {
    let guard = cx.try_global::<CenterGlobal>()?.0.lock().ok()?;
    Some(f(&guard))
}

fn write<T>(cx: &App, f: impl FnOnce(&mut CenterState) -> T) -> Option<T> {
    let mut guard = cx.try_global::<CenterGlobal>()?.0.lock().ok()?;
    Some(f(&mut guard))
}

fn read_async<T>(cx: &AsyncApp, f: impl FnOnce(&CenterState) -> T) -> Option<T> {
    cx.try_read_global::<CenterGlobal, Option<T>>(|global, _| {
        let guard = global.0.lock().ok()?;
        Some(f(&guard))
    })
    .flatten()
}

fn write_async<T>(cx: &AsyncApp, f: impl FnOnce(&mut CenterState) -> T) -> Option<T> {
    cx.update_global::<CenterGlobal, Option<T>>(|global, _| {
        let mut guard = global.0.lock().ok()?;
        Some(f(&mut guard))
    })
}

fn refresh(owner: AnyWindowHandle, cx: &mut AsyncApp) -> bool {
    owner.update(cx, |_, window, _| window.refresh()).is_ok()
}

/// How many asks wait in this window, for the bell's badge.
pub(crate) fn pending_count(handle: AnyWindowHandle, cx: &App) -> usize {
    read(cx, |state| {
        state
            .asks
            .iter()
            .filter(|ask| ask.owner == handle && ask.phase != Phase::Done)
            .count()
    })
    .unwrap_or(0)
}

/// Settled results stay in the bell, but do not prevent pane hibernation.
#[cfg(target_os = "windows")]
pub(crate) fn has_unsettled(handle: AnyWindowHandle, cx: &App) -> bool {
    read(cx, |state| {
        state.reserved(handle)
            || state.asks.iter().any(|ask| {
                ask.owner == handle && matches!(ask.phase, Phase::Pending | Phase::Submitting)
            })
    })
    .unwrap_or(false)
}

/// The bell reports where it was painted, so the list can hang from it in
/// either host — the rail's corner or the collapsed title bar.
pub(crate) fn set_anchor(handle: AnyWindowHandle, bounds: Bounds<Pixels>, cx: &App) {
    let _ = write(cx, |state| state.desk(handle).anchor = Some(bounds));
}

pub(crate) fn toggle_bell(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let _ = write(cx, |state| {
        let desk = state.desk(handle);
        desk.panel = !desk.panel;
        desk.peek = None;
        desk.grab_focus = desk.panel;
        desk.generation += 1;
    });
    window.refresh();
}

fn open(notification: Notification, cx: &mut AsyncApp) {
    let crate::terminal::notification::Kind::AgentAsk {
        gate: Some(gate),
        window: owner,
        ..
    } = notification.kind
    else {
        // No private request means this ask was not claimed by tty7. Emma's
        // terminal questionnaire remains responsible for it.
        return;
    };
    let (request, ask) = match gate.protocol {
        AskProtocol::V1 => match AskRequest::read(&gate.request_id) {
            Ok(request) => {
                if request.pane_id != gate.pane_key {
                    return;
                }
                if request.questions.is_empty() {
                    // A card with no question cannot be answered; the producer's
                    // fallback is the only sane path.
                    log::warn!("tty7 ask {} has no questions", request.request_id);
                    request.expire();
                    return;
                }
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or(0);
                if request.expires_at.is_some_and(|at| now_ms > at) {
                    // A stale request from a dead producer: clean it up rather
                    // than claim a card nobody is waiting for.
                    request.expire();
                    return;
                }
                let view = to_gate_view(&request);
                (view, Some(Arc::new(request)))
            }
            Err(error) => {
                log::warn!("tty7-ask request unavailable: {error:#}");
                return;
            }
        },
        AskProtocol::Legacy => {
            match tty7_core::core::managed_pi::read_gate_request(&gate.pane_key, &gate.request_id) {
                Ok(request) => (request, None),
                Err(error) => {
                    log::warn!("Emma ask request unavailable: {error:#}");
                    return;
                }
            }
        }
    };
    // The bridge may repeat a notice; the request it names is one ask, and
    // the one already here may be half answered.
    let known = read_async(cx, |state| {
        state.asks.iter().any(|ask| ask.id == request.request_id)
    });
    if known == Some(true) {
        return;
    }
    let input = match owner.update(cx, |_, window, cx| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .placeholder(t(L10nKey::AskOther))
        })
    }) {
        Ok(input) => input,
        Err(error) => {
            log::warn!("Emma ask could not create its input: {error:#}");
            return;
        }
    };
    let id = request.request_id.clone();
    let card = AskCard {
        socket: None,
        id: id.clone(),
        draft: Draft::new(&request),
        request: Arc::new(request),
        ask,
        protocol: gate.protocol,
        owner,
        pane: notification.pane,
        input,
        phase: Phase::Pending,
        snoozed: false,
        failed: false,
        note_needs_answer: false,
    };
    // Claim only when the card actually reaches the screen (its sheet or its
    // list is up). A card queued behind another one must not claim: the
    // producer's 5 s window then falls back to its own prompt, and the lease
    // drops the queued card once the request file is gone.
    let admitted = write_async(cx, |state| {
        let (peeking, visible) = admit(state, card);
        if visible && let Some(ask) = state.ask(&id).and_then(|card| card.ask.clone()) {
            if let Err(error) = ask.claim() {
                log::warn!("tty7 ask: could not claim {}: {error:#}", ask.request_id);
            }
        }
        peeking
    });
    if admitted == Some(true) {
        schedule_peek(owner, cx);
    }
    schedule_lease(id, owner, cx);
    refresh(owner, cx);
}

/// Take an ask in and decide how it announces itself. Returns whether the
/// list opened by itself for it.
fn admit(state: &mut CenterState, card: AskCard) -> (bool, bool) {
    let (id, owner, pane) = (card.id.clone(), card.owner, card.pane);
    state.asks.push(card);
    if state.reserved(owner) {
        return (false, false);
    }
    let desk = state.desk(owner);
    if desk.sheet.is_some() || desk.panel {
        // Something is already in hand; the badge is notice enough.
        return (false, false);
    }
    if pane.is_some() && desk.front == pane {
        desk.show(&id);
        return (false, true);
    }
    desk.panel = true;
    desk.peek = Some(Instant::now() + PEEK);
    desk.generation += 1;
    (true, true)
}

/// Fold the list back once its peek has run out. A list the person touched
/// has no `peek` left and stays.
fn schedule_peek(owner: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PEEK).await;
        let folded = write_async(cx, |state| {
            let desk = state.desk(owner);
            if !desk.peek.is_some_and(|at| Instant::now() >= at) {
                return false;
            }
            desk.peek = None;
            desk.panel = false;
            true
        });
        if folded == Some(true) {
            refresh(owner, cx);
        }
    })
    .detach();
}

/// Keep the request file's lease alive while the ask is pending. Emma's
/// bridge reads a stale lease as a UI that went away and cancels the ask, so
/// a hard tty7 exit cannot leave the questionnaire waiting forever.
fn schedule_lease(id: String, owner: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(LEASE).await;
            let Some((request, protocol)) = read_async(cx, |state| {
                state
                    .asks
                    .iter()
                    .find(|ask| ask.id == id)
                    .map(|ask| (ask.request.clone(), ask.protocol))
            })
            .flatten() else {
                break;
            };
            if owner.update(cx, |_, _, _| ()).is_err() {
                // The window is gone and nobody can answer: hand the ask back.
                let _ = match protocol {
                    AskProtocol::V1 => v1_answer(&request, &[], true).write(),
                    AskProtocol::Legacy => write_ask_answer(&request, &[], true, None),
                };
                let _ = write_async(cx, |state| state.remove(&id));
                break;
            }
            if protocol == AskProtocol::V1 {
                let Ok(ask) = AskRequest::read(&request.request_id) else {
                    // The producer withdrew or settled it.
                    let _ = write_async(cx, |state| state.remove(&id));
                    refresh(owner, cx);
                    break;
                };
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or(0);
                if ask.expires_at.is_some_and(|at| now_ms > at) {
                    // The producer is gone; drop the card and its request/claim,
                    // but keep any answer written in the last tick.
                    ask.expire();
                    let _ = write_async(cx, |state| state.remove(&id));
                    refresh(owner, cx);
                    break;
                }
                let _ = ask.touch();
                continue;
            }
            if tty7_core::core::managed_pi::read_gate_request(&request.pane_id, &request.request_id)
                .is_err()
            {
                // Emma settled or withdrew it; there is nothing left to answer.
                let _ = write_async(cx, |state| state.remove(&id));
                refresh(owner, cx);
                break;
            }
            let _ = tty7_core::core::managed_pi::touch_gate_request(&request);
        }
    })
    .detach();
}

/// A v1 request shown through the same card as an Emma ask: one question per
/// slot, the first question's options fed into the flat fields the gate view
/// reads. The card never needs to know which wire format it came from.
fn to_gate_view(request: &AskRequest) -> EmmaGateRequest {
    if let Some(view) = &request.presentation {
        // The draft and the validator must read the same questions, so the
        // wire questions win over a stale copy inside the presentation.
        let mut view = view.clone();
        view.questions = request.questions.clone();
        return view;
    }
    let first = request.questions.first();
    EmmaGateRequest {
        pane_id: request.pane_id.clone(),
        request_id: request.request_id.clone(),
        tool_call_id: request.tool_call_id.clone(),
        kind: "ask".into(),
        stage: String::new(),
        title: request.title.clone(),
        question: first.map(|q| q.question.clone()).unwrap_or_default(),
        preview: first.map(|q| q.preview.clone()).unwrap_or_default(),
        options: first
            .map(|q| {
                q.options
                    .iter()
                    .map(|o| crate::core::managed_pi::EmmaGateOption {
                        index: o.index,
                        label: o.label.clone(),
                        action: String::new(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        questions: request.questions.clone(),
    }
}

/// The v1 answer for these choices, so the same draft that fills an Emma
/// answer also fills a `tty7-ask/v1` one.
fn v1_answer(request: &EmmaGateRequest, answers: &[AskAnswerEntry], cancel: bool) -> AskAnswer {
    AskAnswer {
        pane_id: request.pane_id.clone(),
        request_id: request.request_id.clone(),
        tool_call_id: request.tool_call_id.clone(),
        cancel,
        answers: answers.to_vec(),
        global_note: None,
    }
}

fn card(id: &str, cx: &App) -> Option<AskCard> {
    read(cx, |state| {
        state.asks.iter().find(|ask| ask.id == id).cloned()
    })
    .flatten()
}

fn typed(card: &AskCard, cx: &App) -> String {
    card.input.read(cx).value().to_string()
}

/// The card's draft with what is in the text field right now folded in: the
/// field belongs to the question on screen and is only copied out when the
/// person moves to another one.
fn live(card: &AskCard, cx: &App) -> Draft {
    let mut draft = card.draft.clone();
    if let Some(text) = draft.texts.get_mut(draft.step) {
        *text = typed(card, cx);
    }
    draft
}

/// Put the sheet aside without answering. The ask stays in the centre.
fn put_aside(id: &str, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let _ = write(cx, |state| {
        if let Some(ask) = state.ask(id) {
            if ask.phase == Phase::Automatic {
                state.remove(id);
                return;
            }
            ask.snoozed = true;
        }
        let desk = state.desk(handle);
        if desk.sheet.as_deref() == Some(id) {
            desk.sheet = None;
        }
    });
    window.refresh();
}

/// Open an ask's sheet from the list. Returns the pane to bring forward.
fn present(id: &str, window: &mut Window, cx: &mut App) -> Option<u64> {
    let handle = window.window_handle();
    let pane = write(cx, |state| {
        if state.reserved(handle) {
            return None;
        }
        let ask = state.ask(id)?;
        if ask.owner != handle {
            return None;
        }
        ask.snoozed = false;
        let pane = ask.pane;
        state.desk(handle).show(id);
        pane
    })
    .flatten();
    window.refresh();
    pane
}

fn close_panel(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let _ = write(cx, |state| {
        let desk = state.desk(handle);
        desk.panel = false;
        desk.peek = None;
    });
    window.refresh();
}

fn set_step(id: &str, step: usize, window: &mut Window, cx: &mut App) {
    let Some(card) = card(id, cx) else {
        return;
    };
    if step >= slots(&card.request) || step == card.draft.step {
        return;
    }
    if card.socket.is_some() && !card.editable() {
        return;
    }
    let leaving = typed(&card, cx);
    let leaving_note = card
        .socket
        .as_ref()
        .map(|s| s.note.read(cx).value().to_string());
    let arriving = write(cx, |state| {
        let ask = state.ask(id)?;
        let from = ask.draft.step;
        *ask.draft.texts.get_mut(from)? = leaving;
        if let Some(note) = leaving_note {
            ask.draft.notes[from] = note;
        }
        ask.draft.step = step;
        Some((ask.draft.texts[step].clone(), ask.draft.notes[step].clone()))
    })
    .flatten();
    if let Some((text, note)) = arriving {
        if let Some(socket) = &card.socket {
            socket
                .note
                .update(cx, |input, cx| input.set_value(note, window, cx));
        }
        card.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }
    window.refresh();
}

fn select(id: &str, slot: usize, option: usize, window: &mut Window, cx: &mut App) {
    let Some(card) = card(id, cx) else {
        return;
    };
    if !card.editable() {
        return;
    }
    let draft = live(&card, cx);
    let dropped = write(cx, |state| {
        let ask = state.ask(id)?;
        ask.draft = draft;
        ask.failed = false;
        ask.note_needs_answer = false;
        // Typed text masks the selected options in exclusive mode. The next
        // option click starts a fresh selection rather than toggling a hidden one.
        let replace_text = ask.exclusive_text(slot) && !text_of(&ask.draft, slot).is_empty();
        if replace_text {
            ask.draft.selected[slot].clear();
            ask.draft.texts[slot].clear();
        }
        Some(choose(&ask.request, &mut ask.draft, slot, option) || replace_text)
    })
    .flatten();
    if dropped == Some(true) && slot == card.draft.step {
        card.input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }
    window.refresh();
}

/// The primary action: answer, or — while a questionnaire still has an open
/// question — go to it.
fn submit(id: &str, window: &mut Window, cx: &mut App) {
    let Some(card) = card(id, cx) else {
        return;
    };
    if !card.editable() {
        return;
    }
    if card.socket.is_some() {
        card.submit_socket(window, cx);
        return;
    }
    let request = card.request.clone();
    let result = if let Some(ask) = &card.ask
        && is_gate(&request)
    {
        match gate_primary(&request) {
            Some(choice) => {
                let answer = v1_gate_answer(&request, choice);
                answer.validate(ask).and_then(|()| answer.write())
            }
            None => Err(anyhow::anyhow!("gate has no primary option")),
        }
    } else if let Some(ask) = &card.ask {
        // tty7-ask/v1: same draft, written back in the v1 answer shape. The
        // hook rejects an answer it cannot validate, so refuse here rather
        // than have it silently ignored until the ask times out.
        let draft = live(&card, cx);
        if let Some(open) = first_open(&request, &draft) {
            set_step(id, open, window, cx);
            return;
        }
        let Some(entries) = complete_answers(&request, &draft) else {
            let _ = write(cx, |state| {
                if let Some(ask) = state.ask(id) {
                    ask.failed = true;
                }
            });
            window.refresh();
            return;
        };
        let answer = v1_answer(&request, &entries, false);
        answer.validate(ask).and_then(|()| answer.write())
    } else if is_gate(&request) {
        match gate_primary(&request) {
            Some(choice) => write_gate_answer(&request, Some(choice), false),
            None => Err(anyhow::anyhow!("gate has no primary option")),
        }
    } else {
        let draft = live(&card, cx);
        if let Some(open) = first_open(&request, &draft) {
            set_step(id, open, window, cx);
            return;
        }
        let Some(entries) = complete_answers(&request, &draft) else {
            let _ = write(cx, |state| {
                if let Some(ask) = state.ask(id) {
                    ask.failed = true;
                }
            });
            window.refresh();
            return;
        };
        write_ask_answer(&request, &entries, false, None)
    };
    settle(&card, result, window, cx);
}

/// The gate's primary decision: the first option that moves the work on,
/// and failing that whatever it offers first.
fn gate_primary(request: &EmmaGateRequest) -> Option<usize> {
    gate_choice(request, false).or_else(|| request.options.first().map(|option| option.index))
}

/// A v1 gate choice, using the gate's real question index so it matches the
/// request the hook validates against.
fn v1_gate_answer(request: &EmmaGateRequest, choice: usize) -> AskAnswer {
    let question_index = request
        .questions
        .first()
        .map(|question| question.index)
        .unwrap_or(0);
    v1_answer(
        request,
        &[AskAnswerEntry {
            question_index,
            option_indexes: vec![choice],
            text: None,
            notes: None,
        }],
        false,
    )
}

/// Answer a gate with one of its options.
fn decide(id: &str, choice: usize, window: &mut Window, cx: &mut App) {
    let Some(card) = card(id, cx) else {
        return;
    };
    if !card.editable() {
        return;
    }
    let result = if let Some(ask) = &card.ask {
        let answer = v1_gate_answer(&card.request, choice);
        answer.validate(ask).and_then(|()| answer.write())
    } else {
        write_gate_answer(&card.request, Some(choice), false)
    };
    settle(&card, result, window, cx);
}

fn settle(card: &AskCard, result: anyhow::Result<()>, window: &mut Window, cx: &mut App) {
    let id = card.id.clone();
    let owner = card.owner;
    match result {
        Ok(()) => {
            let _ = write(cx, |state| {
                if let Some(ask) = state.ask(&id) {
                    ask.phase = Phase::Done;
                    ask.failed = false;
                }
            });
            cx.spawn(async move |cx| {
                cx.background_executor().timer(SETTLE).await;
                let _ = write_async(cx, |state| state.remove(&id));
                refresh(owner, cx);
            })
            .detach();
        }
        Err(error) => {
            // Usually the request already settled elsewhere; the lease loop
            // drops the card on its next pass. Say so rather than sit silent.
            log::warn!("could not submit Emma ask answer: {error:#}");
            let _ = write(cx, |state| {
                if let Some(ask) = state.ask(&id) {
                    ask.failed = true;
                }
            });
        }
    }
    window.refresh();
}

/// The colours every surface here is drawn in, read once per frame from the
/// live theme so the centre follows light and dark like the rest of the app.
#[derive(Clone, Copy)]
struct Ink {
    card: gpui::Hsla,
    border: gpui::Hsla,
    text: gpui::Hsla,
    soft: gpui::Hsla,
    wash: gpui::Hsla,
    accent: gpui::Hsla,
    on_accent: gpui::Hsla,
    danger: gpui::Hsla,
    dark: bool,
}

fn ink(cx: &App) -> Ink {
    let theme = cx.theme();
    let accent: gpui::Hsla = cx
        .try_global::<crate::ui::presets::ActiveAccent>()
        .map_or(theme.primary, |accent| gpui::rgb(accent.0).into());
    let dark = crate::ui::presets::surface_is_dark(theme.popover);
    Ink {
        card: theme.popover,
        border: theme.border,
        text: theme.foreground,
        soft: theme.muted_foreground,
        wash: theme.foreground.opacity(if dark { 0.06 } else { 0.04 }),
        accent,
        on_accent: if accent.l > 0.62 {
            gpui::black()
        } else {
            gpui::white()
        },
        danger: theme.danger,
        dark,
    }
}

fn shadow(y: f32, blur: f32, alpha: f32) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: gpui::hsla(0., 0., 0., alpha),
        offset: gpui::point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// The agent's plate, as the sidebar draws it, so an ask is recognised by
/// the same mark as the row it came from.
fn agent_mark(agent: Option<CLIAgent>, size: f32, dark: bool) -> gpui::Div {
    use crate::ui::sidebar_panes::{STACK_ASPECT, STACK_RADIUS, card_edge, pane_plate};
    let (field, mark) = pane_plate(agent, dark);
    let glyph = match agent {
        Some(agent) => Icon::empty().path(agent.icon_path()).size(px(size * 0.64)),
        None => Icon::empty()
            .path("icons/tty7-terminal-card.svg")
            .size(px(size)),
    };
    div()
        .flex_none()
        .w(px(size))
        .h(px((size * STACK_ASPECT).round()))
        .rounded(px(size * STACK_RADIUS))
        .bg(gpui::rgb(field))
        .when_some(card_edge(field, dark), |plate, edge| {
            plate.border_1().border_color(gpui::rgb(edge))
        })
        .flex()
        .items_center()
        .justify_center()
        .child(glyph.text_color(gpui::rgb(mark)))
}

/// Who is asking: the pane's agent and the name of the tab it lives in.
fn source(
    app: &Tty7App,
    pane: Option<u64>,
    window: &Window,
    cx: &App,
) -> (Option<CLIAgent>, Option<String>) {
    let Some(pane) = pane else {
        return (None, None);
    };
    app.tabs
        .iter()
        .enumerate()
        .find_map(|(index, tab)| {
            let slot = tab
                .pane
                .leaves()
                .into_iter()
                .find(|leaf| leaf.entity_id().as_u64() == pane)?;
            Some((
                slot.terminal()
                    .and_then(|terminal| terminal.read(cx).agent()),
                Some(app.tab_label(tab, index, Some(window), cx)),
            ))
        })
        .unwrap_or((None, None))
}

/// The line under an ask's title: where it came from and what kind it is.
fn byline(tab: Option<&str>, request: &EmmaGateRequest) -> String {
    let stage = request.stage.trim();
    match (tab, stage.is_empty()) {
        (Some(tab), false) => format!("{tab} · {stage}"),
        (Some(tab), true) => tab.to_owned(),
        (None, false) => stage.to_owned(),
        (None, true) => "Emma".to_owned(),
    }
}

/// Fade a surface in and let it settle the last few pixels, on the same
/// damped curve the sidebar moves on. `rise` is the distance it travels.
fn arrive(
    surface: gpui::Stateful<gpui::Div>,
    key: (SharedString, usize),
    length: Duration,
    rise: f32,
) -> AnyElement {
    if !crate::ui::tab_strip::badge_motion_enabled() {
        return surface.into_any_element();
    }
    surface
        .with_animation(key, sticky_animation(length), move |surface, delta| {
            surface.opacity(delta).mt(px(rise * (1. - delta)))
        })
        .into_any_element()
}

/// The same arrival for a surface that hangs off the bottom of its box: it
/// settles the last few pixels up, not down. The offset is painted, not laid
/// out, so the card's resting place is never in question.
fn arrive_from_below(
    surface: gpui::Stateful<gpui::Div>,
    key: (SharedString, usize),
    length: Duration,
    lift: f32,
) -> AnyElement {
    if !crate::ui::tab_strip::badge_motion_enabled() {
        return surface.into_any_element();
    }
    surface
        .with_animation(key, sticky_animation(length), move |surface, delta| {
            surface
                .opacity(delta)
                .relative()
                .top(px(lift * (1. - delta)))
        })
        .into_any_element()
}

pub(crate) fn render(
    app: &Tty7App,
    active_pane: Option<u64>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> (Option<AnyElement>, bool) {
    let handle = window.window_handle();
    let Some((asks, sheet, panel, anchor, generation, focus, grab, released)) =
        write(cx, |state| {
            // A pane coming to the front brings its asks back out of the centre.
            if state.desk(handle).front != active_pane {
                state.desk(handle).front = active_pane;
                for ask in &mut state.asks {
                    if ask.owner == handle && active_pane.is_some() && ask.pane == active_pane {
                        ask.snoozed = false;
                    }
                }
            }
            // The pane in front owns its ask: open it unless one is in hand.
            if !state.reserved(handle)
                && state.desk(handle).sheet.is_none()
                && active_pane.is_some()
            {
                let next = state
                    .asks
                    .iter()
                    .find(|ask| {
                        ask.owner == handle
                            && ask.pane == active_pane
                            && !ask.snoozed
                            && ask.phase == Phase::Pending
                            && ask.blocking()
                    })
                    .map(|ask| ask.id.clone());
                if let Some(id) = next {
                    state.desk(handle).show(&id);
                }
            }
            let asks: Vec<AskCard> = state
                .asks
                .iter()
                .filter(|ask| ask.owner == handle)
                .cloned()
                .collect();
            let desk = state.desk(handle);
            let sheet = desk.sheet.clone();
            // A list that opened by itself is only a notice: it must not take
            // the keyboard from whoever is typing in the terminal.
            let manual = desk.panel && desk.peek.is_none();
            let holding = sheet.is_some() || manual;
            let grab = std::mem::take(&mut desk.grab_focus) && holding;
            // Once our surface is gone the terminal gets the keyboard back,
            // however the surface left.
            let released = desk.held && !holding;
            desk.held = holding;
            (
                asks,
                sheet,
                desk.panel,
                desk.anchor,
                desk.generation,
                desk.focus.clone(),
                grab,
                released,
            )
        })
    else {
        return (None, false);
    };
    if released {
        app.focus_active(window, cx);
    }
    if sheet.is_none() && !panel {
        return (None, false);
    }
    let focus = focus.unwrap_or_else(|| {
        let focus = cx.focus_handle();
        let _ = write(cx, |state| state.desk(handle).focus = Some(focus.clone()));
        focus
    });
    if grab {
        window.focus(&focus, cx);
    }
    let ink = ink(cx);
    let open = sheet
        .as_deref()
        .and_then(|id| asks.iter().find(|ask| ask.id == id));
    let modal = open.is_some();
    let layer = match open {
        Some(ask) => render_sheet(app, ask, &focus, generation, ink, window, cx),
        None => render_panel(app, &asks, anchor, &focus, generation, ink, window, cx),
    };
    (Some(layer), modal)
}

/// One question as the sheet draws it. A flat request — the older shape, with
/// its options beside the title — reads as a single question.
fn question_at(request: &EmmaGateRequest, slot: usize) -> EmmaAskQuestion {
    if let Some(question) = request.questions.get(slot) {
        return question.clone();
    }
    EmmaAskQuestion {
        question: request.question.clone(),
        preview: request.preview.clone(),
        options: request
            .options
            .iter()
            .map(|option| tty7_core::core::managed_pi::EmmaAskOption {
                index: option.index,
                label: option.label.clone(),
                description: String::new(),
                preview: String::new(),
            })
            .collect(),
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Weight {
    Primary,
    Quiet,
}

/// A footer button, drawn here rather than borrowed so the primary takes the
/// app's accent and the quiet one stays text until it is pointed at.
fn action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    weight: Weight,
    enabled: bool,
    ink: Ink,
) -> gpui::Stateful<gpui::Div> {
    let base = div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .px(px(14.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(label.into());
    let base = match weight {
        Weight::Primary => base.bg(ink.accent).text_color(ink.on_accent),
        Weight::Quiet => base.text_color(ink.soft),
    };
    if !enabled {
        return base.opacity(0.4);
    }
    base.cursor_pointer().map(|button| match weight {
        Weight::Primary => button.hover(|s| s.opacity(0.9)).active(|s| s.opacity(0.8)),
        Weight::Quiet => button
            .hover(move |s| s.bg(ink.wash).text_color(ink.text))
            .active(move |s| s.bg(ink.wash.opacity(0.1))),
    })
}

fn render_sheet(
    app: &Tty7App,
    ask: &AskCard,
    focus: &FocusHandle,
    generation: usize,
    ink: Ink,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> AnyElement {
    let id = ask.id.clone();
    let request = ask.request.clone();
    let gate = is_gate(&request);
    let automatic = ask.phase == Phase::Automatic;
    let done = ask.phase == Phase::Done || automatic;
    let draft = if automatic {
        ask.draft.clone()
    } else {
        live(ask, cx)
    };
    let viewport = window.viewport_size();
    // Center over the visible terminal area, or over the window on pages
    // without a terminal (Inbox, Recent and Home).
    let area = if app.todo_open || app.tabs.is_empty() {
        None
    } else {
        app.pane_viewport.get().or_else(|| app.pane_area.get())
    };
    let (left, top, area_width, area_height) = match area {
        Some(area) => (
            area.left().as_f32(),
            area.top().as_f32(),
            area.size.width.as_f32(),
            area.size.height.as_f32(),
        ),
        None => (0., 0., viewport.width.as_f32(), viewport.height.as_f32()),
    };
    let width = if gate || ask.document() {
        GATE_WIDTH
    } else {
        SHEET_WIDTH
    }
    .min((area_width - 48.).max(240.));
    let max_height = (area_height - 2. * SHEET_VERTICAL_MARGIN).max(240.);
    let (agent, tab) = source(app, ask.pane, window, cx);
    let agent = ask.wire_agent().or(agent);

    let header = h_flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .child(agent_mark(agent, 22., ink.dark))
        .child(
            v_flex()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .truncate()
                        .text_size(px(15.))
                        .line_height(px(20.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(ink.text)
                        .child(title_of(&request)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(ink.soft)
                        .child(byline(tab.as_deref(), &request)),
                ),
        )
        .child(
            div()
                .id("ask-sheet-close")
                .when(cfg!(test), |d| {
                    d.debug_selector(|| "ask-sheet-close".into())
                })
                .flex_none()
                .size(px(26.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(ink.soft)
                .hover(move |s| s.bg(ink.wash).text_color(ink.text))
                .child(Icon::new(IconName::Close).size(px(14.)))
                .on_click({
                    let id = id.clone();
                    move |_, window, cx| put_aside(&id, window, cx)
                }),
        );

    let body = if automatic {
        automatic_body(ask, &draft, max_height, ink)
    } else if gate {
        gate_body(&request, max_height, ink)
    } else {
        ask_body(ask, &draft, max_height, ink, cx)
    };

    // The footer: what went wrong on the left, what can be done on the right.
    let open = (!gate && !ask.partial())
        .then(|| first_open(&request, &draft))
        .flatten();
    let primary = if automatic {
        t(L10nKey::AskAutomatic).to_owned()
    } else if ask.phase == Phase::Submitting {
        t(L10nKey::AskSubmitting).to_owned()
    } else if done {
        format!("{} ✓", t(L10nKey::AskSubmitted))
    } else if gate {
        gate_primary(&request)
            .map(|index| gate_label(&request, index))
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| t(L10nKey::AskSubmit).to_owned())
    } else if open.is_some_and(|slot| slot != draft.step) {
        t(L10nKey::AskNext).to_owned()
    } else {
        t(L10nKey::AskSubmit).to_owned()
    };
    // The primary is live as soon as pressing it does something: answer, or
    // move on to the question still open.
    let ready = ask.editable() && (gate || open.is_none_or(|slot| slot != draft.step));
    let mut footer = h_flex().flex_none().items_center().gap(px(8.)).child(
        div()
            .min_w_0()
            .flex_1()
            .truncate()
            .text_size(px(12.))
            .text_color(ink.danger)
            .when(ask.failed, |note| note.child(t(L10nKey::AskFailed)))
            .when(ask.note_needs_answer, |note| {
                note.child(t(L10nKey::AskNoteNeedsAnswer))
            }),
    );
    if !done && let Some(deadline) = ask.deadline() {
        footer = footer.child(div().text_size(px(12.)).text_color(ink.soft).child(format!(
                "{}s",
                deadline
                    .saturating_sub(tty7_core::core::ask_v1::now_ms())
                    .div_ceil(1000)
            )));
    }
    if !done {
        if ask.protocol == AskProtocol::V1 || ask.socket.is_some() {
            footer = footer.child(
                action(
                    "ask-cancel",
                    t(L10nKey::Cancel),
                    Weight::Quiet,
                    ask.editable(),
                    ink,
                )
                .when(cfg!(test), |d| d.debug_selector(|| "ask-cancel".into()))
                .on_click({
                    let id = id.clone();
                    move |_, window, cx| {
                        if let Some(card) = card(&id, cx) {
                            if card.socket.is_some() {
                                card.send_socket(serde_json::json!({"type":"cancel"}), window, cx);
                            } else {
                                let result = v1_answer(&card.request, &[], true).write();
                                settle(&card, result, window, cx);
                            }
                        }
                    }
                }),
            );
        }
        footer = footer.child(
            action("ask-later", t(L10nKey::AskLater), Weight::Quiet, true, ink).on_click({
                let id = id.clone();
                move |_, window, cx| put_aside(&id, window, cx)
            }),
        );
        // Every other decision the gate offers sits beside the primary one.
        let primary = gate.then(|| gate_primary(&request)).flatten();
        for option in request.options.iter().filter(|_| gate) {
            let index = option.index;
            if Some(index) == primary || option.label.trim().is_empty() {
                continue;
            }
            footer = footer.child(
                action(
                    ("ask-decide", index),
                    option.label.clone(),
                    Weight::Quiet,
                    true,
                    ink,
                )
                .on_click({
                    let id = id.clone();
                    move |_, window, cx| decide(&id, index, window, cx)
                }),
            );
        }
    }
    footer = footer.child(
        action("ask-primary", primary, Weight::Primary, ready, ink)
            .when(cfg!(test), |d| d.debug_selector(|| "ask-primary".into()))
            .on_click({
                let id = id.clone();
                move |_, window, cx| submit(&id, window, cx)
            }),
    );

    let card = v_flex()
        .id(ElementId::Name(format!("ask-sheet-{id}").into()))
        .when(cfg!(test), |d| d.debug_selector(|| "ask-sheet".into()))
        .occlude()
        .w(px(width))
        .max_h(px(max_height))
        .p(px(18.))
        .gap(px(14.))
        .rounded(px(14.))
        .bg(ink.card)
        .border_1()
        .border_color(ink.border)
        .shadow(shadow(24., 64., if ink.dark { 0.5 } else { 0.18 }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(header)
        .child(body)
        .child(footer);

    let typing = ask.input.focus_handle(cx);
    let notes_focus = ask
        .socket
        .as_ref()
        .map(|s| (s.note.focus_handle(cx), s.global_note.focus_handle(cx)));
    let slot = draft.step;
    let options: Vec<usize> = question_at(&request, slot)
        .options
        .iter()
        .map(|option| option.index)
        .collect();
    div()
        .id("ask-sheet-layer")
        .absolute()
        .inset_0()
        .occlude()
        .bg(crate::ui::presets::scrim_fill(cx))
        .track_focus(focus)
        .on_mouse_down(MouseButton::Left, {
            let id = id.clone();
            move |_, window, cx| put_aside(&id, window, cx)
        })
        .on_key_down(move |ev: &gpui::KeyDownEvent, window, cx| {
            let key = ev.keystroke.key.as_str();
            let chord = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
            let in_text = typing.is_focused(window)
                || notes_focus
                    .as_ref()
                    .is_some_and(|(a, b)| a.is_focused(window) || b.is_focused(window));
            match key {
                "escape" => put_aside(&id, window, cx),
                // In the text field a bare Enter is a new line.
                "enter" if chord || !in_text => submit(&id, window, cx),
                _ if !in_text && !gate && !chord => {
                    // 1–9 pick the option in that place.
                    let place = key.parse::<usize>().ok().filter(|n| *n >= 1);
                    let Some(option) = place.and_then(|n| options.get(n - 1)) else {
                        return;
                    };
                    select(&id, slot, *option, window, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
        })
        .child(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(area_width))
                .h(px(area_height))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(arrive_from_below(
                    card,
                    (SharedString::from("ask-sheet-in"), generation),
                    MOVE,
                    10.,
                )),
        )
        .into_any_element()
}

/// A stage gate is a document to read and one decision under it.
fn gate_body(request: &EmmaGateRequest, max_height: f32, ink: Ink) -> AnyElement {
    let document = if request.preview.trim().is_empty() {
        request.question.clone()
    } else {
        request.preview.clone()
    };
    div()
        .id("ask-gate-document")
        .when(cfg!(test), |d| {
            d.debug_selector(|| "ask-gate-document".into())
        })
        .flex_1()
        .min_h(px(120.))
        .max_h(px((max_height - 150.).max(120.)))
        .overflow_y_scrollbar()
        .rounded(px(10.))
        .bg(ink.wash)
        .px(px(18.))
        .py(px(14.))
        .text_size(px(13.))
        .text_color(ink.text)
        .child(gpui_component::text::TextView::markdown(
            ElementId::Name(format!("ask-gate-markdown-{}", request.request_id).into()),
            document,
        ))
        .into_any_element()
}

/// The radio or checkbox in front of an option.
fn option_mark(multi: bool, selected: bool, ink: Ink) -> gpui::Div {
    let mark = div()
        .flex_none()
        .mt(px(1.))
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(if selected {
            ink.accent
        } else {
            ink.soft.opacity(0.55)
        });
    if multi {
        return mark.rounded(px(4.)).when(selected, |mark| {
            mark.bg(ink.accent).child(
                Icon::new(IconName::Check)
                    .size(px(11.))
                    .text_color(ink.on_accent),
            )
        });
    }
    mark.rounded_full().when(selected, |mark| {
        mark.child(div().size(px(8.)).rounded_full().bg(ink.accent))
    })
}

/// The existing question remains the fallback for requests without descriptive
/// text. The tool name, if supplied, is independent of the answer's call id.
fn ask_lines<'a>(ask: &'a AskCard, question: &'a EmmaAskQuestion) -> [Option<&'a str>; 3] {
    let permission = ask.ask.as_ref().and_then(|ask| ask.permission.as_ref());
    let tool = permission.and_then(|p| p.tool.as_deref());
    let summary = permission.map_or("", |p| p.summary.as_str());
    let detail = permission.and_then(|p| p.detail.as_deref()).unwrap_or("");
    let title = ask.request.title.trim();
    let summary = if summary.is_empty() && detail.is_empty() {
        question.question.trim()
    } else {
        summary
    };
    [
        tool,
        (!summary.is_empty()
            && (ask.socket.is_some() || summary != title)
            && Some(summary) != tool)
            .then_some(summary),
        (!detail.is_empty() && detail != title && detail != summary && Some(detail) != tool)
            .then_some(detail),
    ]
}

fn automatic_body(ask: &AskCard, draft: &Draft, max_height: f32, ink: Ink) -> AnyElement {
    let mut body = v_flex()
        .id("ask-automatic-result")
        .min_h_0()
        .max_h(px((max_height - 150.).max(120.)))
        .overflow_y_scrollbar()
        .gap(px(8.));
    for (slot, q) in ask.request.questions.iter().enumerate() {
        let chosen = ask.picked(draft, slot);
        let text = text_of(draft, slot);
        let lines = q
            .options
            .iter()
            .filter(|o| chosen.contains(&o.index))
            .map(|o| o.label.as_str())
            .chain((!text.is_empty()).then_some(text))
            .chain((!draft.notes[slot].is_empty()).then_some(draft.notes[slot].as_str()))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        if !lines.is_empty() {
            body = body
                .child(div().text_color(ink.soft).child(q.question.clone()))
                .child(div().text_color(ink.text).child(lines));
        }
    }
    body.into_any_element()
}

fn ask_body(
    ask: &AskCard,
    draft: &Draft,
    max_height: f32,
    ink: Ink,
    cx: &mut Context<Tty7App>,
) -> AnyElement {
    let id = ask.id.clone();
    let request = &ask.request;
    let count = slots(request);
    let slot = draft.step.min(count - 1);
    let question = question_at(request, slot);
    let locked = !ask.editable();
    let mut body = v_flex()
        .id("ask-body")
        .flex_1()
        .min_h_0()
        .max_h(px((max_height - 150.).max(120.)))
        .overflow_y_scrollbar()
        .gap(px(10.));

    if count > 1 {
        // One chip per question: where you are, and what is still open.
        let mut steps = h_flex().flex_none().flex_wrap().gap(px(6.));
        for index in 0..count {
            let here = index == slot;
            let ok = answered(request, draft, index);
            let header = request.questions[index].header.trim();
            let label = if header.is_empty() {
                format!("{}", index + 1)
            } else {
                header.to_owned()
            };
            steps = steps.child(
                h_flex()
                    .id(("ask-step", index))
                    .when(cfg!(test), |d| {
                        d.debug_selector(move || format!("ask-step-{index}").into())
                    })
                    .h(px(24.))
                    .px(px(9.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .map(|chip| {
                        if here {
                            chip.bg(ink.accent.opacity(0.14)).text_color(ink.accent)
                        } else {
                            chip.text_color(ink.soft)
                                .hover(move |s| s.bg(ink.wash).text_color(ink.text))
                        }
                    })
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .when(ok, |dot| dot.bg(ink.accent))
                            .when(!ok, |dot| {
                                dot.border_1().border_color(ink.soft.opacity(0.6))
                            }),
                    )
                    .child(label)
                    .on_click({
                        let id = id.clone();
                        move |_, window, cx| set_step(&id, index, window, cx)
                    }),
            );
        }
        body = body.child(steps);
    }

    for (line, text) in ask_lines(ask, &question).into_iter().enumerate() {
        let Some(text) = text else { continue };
        body = body.child(
            div()
                .id(("ask-description", line))
                .when(cfg!(test), |d| {
                    d.debug_selector(move || format!("ask-description-{line}").into())
                })
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(ink.text)
                .child(text.to_owned()),
        );
    }
    if !question.preview.trim().is_empty() {
        body = body.child(
            div()
                .rounded(px(10.))
                .bg(ink.wash)
                .px(px(14.))
                .py(px(10.))
                .text_size(px(13.))
                .text_color(ink.text)
                .child(gpui_component::text::TextView::markdown(
                    ElementId::Name(format!("ask-preview-{id}-{slot}").into()),
                    ask.preview(&question.preview),
                )),
        );
    }
    if question.multi_select {
        body = body.child(
            div()
                .text_size(px(11.))
                .text_color(ink.soft)
                .child(t(L10nKey::AskMulti)),
        );
    }

    let chosen = ask.picked(draft, slot);
    let mut list = v_flex().gap(px(4.));
    for (place, option) in question.options.iter().enumerate() {
        let index = option.index;
        let selected = chosen.contains(&index);
        list = list.child(
            h_flex()
                .id(("ask-option", place))
                .when(cfg!(test), |d| {
                    d.debug_selector(move || format!("ask-option-{place}").into())
                })
                .items_start()
                .gap(px(10.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(9.))
                .map(|row| {
                    if selected {
                        row.bg(ink.accent.opacity(0.12))
                    } else {
                        row.hover(move |s| s.bg(ink.wash))
                    }
                })
                .when(!locked, |row| {
                    row.cursor_pointer().on_click({
                        let id = id.clone();
                        move |_, window, cx| select(&id, slot, index, window, cx)
                    })
                })
                .child(option_mark(question.multi_select, selected, ink))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ink.text)
                                .child(option.label.clone()),
                        )
                        .when(!option.description.trim().is_empty(), |text| {
                            text.child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(ink.soft)
                                    .child(option.description.clone()),
                            )
                        }),
                )
                // The key that picks this option, for the first nine.
                .when(place < 9, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .mt(px(1.))
                            .text_size(px(11.))
                            .text_color(ink.soft.opacity(0.7))
                            .child(format!("{}", place + 1)),
                    )
                }),
        );
    }
    body = body.child(list);
    if ask.socket.is_some() {
        for option in question
            .options
            .iter()
            .filter(|o| chosen.contains(&o.index) && !o.preview.trim().is_empty())
        {
            body = body.child(gpui_component::text::TextView::markdown(
                ElementId::Name(format!("ask-option-preview-{id}-{slot}-{}", option.index).into()),
                ask.preview(&option.preview),
            ));
        }
    }

    // Free text is always an answer: for a single choice it stands in for
    // the options, for a multiple choice it travels with them.
    if ask.free_text(slot) && ask.phase != Phase::Automatic {
        body = body.child(
            div()
                .flex_none()
                .rounded(px(9.))
                .border_1()
                .border_color(ink.border)
                .p(px(4.))
                .child(
                    Input::new(&ask.input)
                        .disabled(locked)
                        .appearance(false)
                        .h(px(54.)),
                ),
        );
    }
    if let Some(socket) = &ask.socket
        && ask.notes()
        && ask.phase != Phase::Automatic
    {
        body = body
            .child(Input::new(&socket.note).disabled(locked))
            .child(Input::new(&socket.global_note).disabled(locked));
    }
    let _ = cx;
    body.into_any_element()
}

/// The list behind the bell: every ask still waiting in this window. A row
/// takes you to its pane and opens the ask there.
#[allow(clippy::too_many_arguments)]
fn render_panel(
    app: &Tty7App,
    asks: &[AskCard],
    anchor: Option<Bounds<Pixels>>,
    focus: &FocusHandle,
    generation: usize,
    ink: Ink,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> AnyElement {
    let handle = window.window_handle();
    let peeking = read(cx, |state| {
        state
            .desks
            .iter()
            .any(|desk| desk.owner == handle && desk.peek.is_some())
    })
    .unwrap_or(false);
    let viewport = window.viewport_size();
    let width = PANEL_WIDTH.min((viewport.width.as_f32() - 16.).max(200.));
    let (left, top) = match anchor {
        Some(bounds) => (bounds.left().as_f32(), bounds.bottom().as_f32() + 6.),
        None => (12., 48.),
    };
    let left = left.min(viewport.width.as_f32() - width - 8.).max(8.);
    let max_height = (viewport.height.as_f32() - top - 16.).max(120.);

    let pending: Vec<&AskCard> = asks.iter().filter(|ask| ask.phase != Phase::Done).collect();
    let first = pending.first().map(|ask| ask.id.clone());

    let header = h_flex()
        .flex_none()
        .h(px(30.))
        .px(px(8.))
        .gap(px(6.))
        .items_center()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(ink.soft)
        .child(t(L10nKey::AskCenterTitle))
        .when(!pending.is_empty(), |header| {
            header.child(
                div()
                    .text_color(ink.soft.opacity(0.7))
                    .child(format!("{}", pending.len())),
            )
        });

    let mut list = v_flex().gap(px(1.));
    for (place, ask) in pending.iter().enumerate() {
        let (agent, tab) = source(app, ask.pane, window, cx);
        let agent = ask.wire_agent().or(agent);
        let subtitle = match ask.phase {
            Phase::Automatic => t(L10nKey::AskAutomatic).to_owned(),
            Phase::Submitting => t(L10nKey::AskSubmitting).to_owned(),
            _ => byline(tab.as_deref(), &ask.request),
        };
        let id = ask.id.clone();
        list = list.child(
            h_flex()
                .id(("ask-row", place))
                .when(cfg!(test), |d| {
                    d.debug_selector(move || format!("ask-row-{place}").into())
                })
                .h(px(44.))
                .px(px(8.))
                .gap(px(10.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(move |s| s.bg(ink.wash))
                .child(agent_mark(agent, 20., ink.dark))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(ink.text)
                                .child(title_of(&ask.request)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .text_color(ink.soft)
                                .child(subtitle),
                        ),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(13.))
                        .text_color(ink.soft.opacity(0.7)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(pane) = present(&id, window, cx) {
                        this.reveal_pane(pane, window, cx);
                    }
                })),
        );
    }
    let content = if pending.is_empty() {
        div()
            .h(px(56.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .text_color(ink.soft)
            .child(t(L10nKey::AskCenterEmpty))
            .into_any_element()
    } else {
        div()
            .id("ask-panel-list")
            .max_h(px((max_height - 44.).max(88.)))
            .overflow_y_scrollbar()
            .child(list)
            .into_any_element()
    };

    let card = v_flex()
        .id("ask-panel")
        .when(cfg!(test), |d| d.debug_selector(|| "ask-panel".into()))
        .occlude()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .p(px(6.))
        .rounded(px(12.))
        .bg(ink.card)
        .border_1()
        .border_color(ink.border)
        .shadow(shadow(12., 32., if ink.dark { 0.45 } else { 0.14 }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // Reaching for a list that opened by itself keeps it: it stops being
        // a notice on a timer and becomes a list in hand.
        .on_hover(move |hovered, window, cx| {
            if !*hovered {
                return;
            }
            let kept = write(cx, |state| state.desk(handle).peek.take().is_some());
            if kept == Some(true) {
                window.refresh();
            }
        })
        .child(header)
        .child(content);
    let card = arrive(
        card,
        (SharedString::from("ask-panel-in"), generation),
        STATE,
        -6.,
    );

    // A notice must not swallow clicks meant for the terminal under it.
    if peeking {
        return div().absolute().inset_0().child(card).into_any_element();
    }
    div()
        .id("ask-panel-layer")
        .absolute()
        .inset_0()
        .track_focus(focus)
        .on_mouse_down(MouseButton::Left, |_, window, cx| close_panel(window, cx))
        .on_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => close_panel(window, cx),
                    "enter" => {
                        let Some(id) = first.as_deref() else {
                            return;
                        };
                        if let Some(pane) = present(id, window, cx) {
                            this.reveal_pane(pane, window, cx);
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }),
        )
        .child(card)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_v1_request_renders_through_the_gate_view() {
        let ask = AskRequest {
            pane_id: "42".into(),
            request_id: "abcd1234ef567890".into(),
            tool_call_id: "toolu_1".into(),
            title: "DB".into(),
            presentation: None,
            permission: None,
            expires_at: None,
            questions: vec![EmmaAskQuestion {
                index: 0,
                header: "DB".into(),
                question: "Which database?".into(),
                options: vec![crate::core::managed_pi::EmmaAskOption {
                    index: 0,
                    label: "Postgres".into(),
                    description: String::new(),
                    preview: String::new(),
                }],
                ..Default::default()
            }],
        };
        let view = to_gate_view(&ask);
        assert_eq!(view.request_id, "abcd1234ef567890");
        assert_eq!(view.question, "Which database?");
        assert_eq!(view.questions.len(), 1);
        assert!(!is_gate(&view));

        // The answer carries the tool call back, so the hook can match it.
        let answer = v1_answer(
            &view,
            &[AskAnswerEntry {
                question_index: 0,
                option_indexes: vec![0],
                text: None,
                notes: None,
            }],
            false,
        );
        assert_eq!(answer.tool_call_id, "toolu_1");
        assert_eq!(answer.request_id, "abcd1234ef567890");
    }

    #[test]
    fn a_v1_presentation_is_rendered_verbatim() {
        let mut presentation = questionnaire();
        presentation.request_id = "abcd1234ef567890".into();
        presentation.tool_call_id = "toolu_1".into();
        let ask = AskRequest {
            pane_id: presentation.pane_id.clone(),
            request_id: presentation.request_id.clone(),
            tool_call_id: presentation.tool_call_id.clone(),
            title: presentation.title.clone(),
            presentation: Some(presentation.clone()),
            permission: None,
            expires_at: None,
            // The wire questions win over the presentation's copy, so the
            // draft and the validator read the same list.
            questions: presentation.questions.clone(),
        };
        let view = to_gate_view(&ask);
        assert_eq!(view, presentation);

        // A stale copy inside the presentation does not override the wire.
        let mut stale = presentation.clone();
        stale.questions.clear();
        let ask = AskRequest {
            presentation: Some(stale),
            ..ask
        };
        assert_eq!(to_gate_view(&ask).questions, presentation.questions);
    }

    fn request(json: &str) -> EmmaGateRequest {
        serde_json::from_str(json).expect("a request")
    }

    fn questionnaire() -> EmmaGateRequest {
        request(
            r#"{"paneId":"p","requestId":"r","toolCallId":"t","kind":"ask","title":"Plan",
            "questions":[
              {"index":3,"header":"Scope","question":"How wide?",
               "options":[{"index":0,"label":"Narrow"},{"index":1,"label":"Wide"}]},
              {"index":7,"header":"Checks","question":"Which checks?","multiSelect":true,
               "options":[{"index":0,"label":"Unit"},{"index":1,"label":"Lint"}]}
            ]}"#,
        )
    }

    #[test]
    fn answers_are_keyed_by_the_questions_own_index() {
        let request = questionnaire();
        let mut draft = Draft::new(&request);
        choose(&request, &mut draft, 0, 1);
        choose(&request, &mut draft, 1, 0);
        choose(&request, &mut draft, 1, 1);
        let answers = answers(&request, &draft);
        assert_eq!(answers.len(), 2);
        assert_eq!(
            (answers[0].question_index, &answers[0].option_indexes),
            (3, &vec![1])
        );
        assert_eq!(
            (answers[1].question_index, &answers[1].option_indexes),
            (7, &vec![0, 1])
        );
    }

    #[test]
    fn incomplete_answers_are_not_serialized_as_a_submission() {
        let request = questionnaire();
        let mut draft = Draft::new(&request);
        choose(&request, &mut draft, 0, 1);
        assert_eq!(answers(&request, &draft).len(), 1);
        assert!(complete_answers(&request, &draft).is_none());

        choose(&request, &mut draft, 1, 0);
        assert_eq!(complete_answers(&request, &draft).unwrap().len(), 2);
    }

    #[test]
    fn a_single_choice_carries_an_option_or_text_never_both() {
        let request = questionnaire();
        let mut draft = Draft::new(&request);
        choose(&request, &mut draft, 0, 0);
        // Typing after picking: the typed answer is the answer.
        draft.texts[0] = "  somewhere between  ".into();
        let typed = &answers(&request, &draft)[0];
        assert!(typed.option_indexes.is_empty());
        assert_eq!(typed.text.as_deref(), Some("somewhere between"));
        // Picking after typing: the option is, and the text is dropped.
        assert!(choose(&request, &mut draft, 0, 1));
        let picked = &answers(&request, &draft)[0];
        assert_eq!(picked.option_indexes, vec![1]);
        assert_eq!(picked.text, None);
    }

    #[test]
    fn a_multiple_choice_toggles_and_keeps_its_text() {
        let request = questionnaire();
        let mut draft = Draft::new(&request);
        choose(&request, &mut draft, 1, 0);
        choose(&request, &mut draft, 1, 1);
        assert!(!choose(&request, &mut draft, 1, 0));
        draft.texts[1] = "and a smoke run".into();
        assert_eq!(first_open(&request, &draft), Some(0));
        let answer = &answers(&request, &draft)[0];
        assert_eq!(answer.option_indexes, vec![1]);
        assert_eq!(answer.text.as_deref(), Some("and a smoke run"));
    }

    #[test]
    fn a_flat_request_is_one_question_at_index_zero() {
        let request = request(
            r#"{"paneId":"p","requestId":"r","toolCallId":"t","kind":"ask","question":"Go?",
            "options":[{"index":0,"label":"Yes"},{"index":1,"label":"No"}]}"#,
        );
        assert!(!is_gate(&request));
        assert_eq!(slots(&request), 1);
        assert_eq!(question_at(&request, 0).options.len(), 2);
        let mut draft = Draft::new(&request);
        assert_eq!(first_open(&request, &draft), Some(0));
        choose(&request, &mut draft, 0, 1);
        assert_eq!(first_open(&request, &draft), None);
        let answers = answers(&request, &draft);
        assert_eq!(
            (answers[0].question_index, &answers[0].option_indexes),
            (0, &vec![1])
        );
    }

    #[test]
    fn a_gate_leads_with_the_option_that_moves_the_work_on() {
        let request = request(
            r#"{"paneId":"p","requestId":"r","toolCallId":"t","kind":"gate","stage":"shape",
            "options":[{"index":0,"label":"Stash","action":"stash"},
                       {"index":1,"label":"Continue","action":"continue"},
                       {"index":2,"label":"Fix","action":"fix"}]}"#,
        );
        assert!(is_gate(&request));
        assert_eq!(gate_primary(&request), Some(1));
        assert_eq!(gate_label(&request, 1), "Continue");
        assert_eq!(byline(Some("api"), &request), "api · shape");
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn described_permission_uses_the_existing_card_and_answer_lifecycle(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::notification::{AgentAskGate, Kind, Source};
        use tty7_core::core::ask_protocol::PermissionDescription;

        // The production paths resolve the private control directory via HOME;
        // isolate it in a child, without changing the other tests' environment.
        const CHILD: &str = "TTY7_TEST_F10_CARD";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let module = module_path!().split_once("::").unwrap().1;
            let test = format!(
                "{module}::described_permission_uses_the_existing_card_and_answer_lifecycle"
            );
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture"])
                .env(CHILD, "1")
                .env("USERPROFILE", dir.path())
                .env("HOME", dir.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}
{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let (owner, pane) = app.update_in(&mut vcx, |app, window, cx| {
            let pane = app.tabs[app.active]
                .pane
                .focused_or_first(window, cx)
                .unwrap();
            (window.window_handle(), pane.entity_id().as_u64())
        });
        let mut async_cx = cx.to_async();
        let notice = |request: &AskRequest| Notification {
            source: Source::Pane(pane),
            kind: Kind::AgentAsk {
                agent: "Pi".into(),
                context: String::new(),
                window: owner,
                gate: Some(AgentAskGate {
                    pane_key: request.pane_id.clone(),
                    request_id: request.request_id.clone(),
                    protocol: AskProtocol::V1,
                }),
            },
            title: "Pi".into(),
            body: tty7_core::core::ask_protocol::notice(&request.pane_id, &request.request_id),
            pane: Some(pane),
        };
        let mut request = AskRequest {
            pane_id: "42".into(),
            request_id: "permission1".into(),
            tool_call_id: "opaque-call-id".into(),
            title: "Allow the tool?".into(),
            questions: vec![EmmaAskQuestion {
                question: "Legacy message".into(),
                options: ["Yes", "No"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, label)| crate::core::managed_pi::EmmaAskOption {
                        index,
                        label: label.into(),
                        description: String::new(),
                        preview: String::new(),
                    })
                    .collect(),
                ..Default::default()
            }],
            permission: Some(PermissionDescription {
                tool: Some("Bash".into()),
                summary: "printf hello".into(),
                detail: Some("Print a greeting".into()),
            }),
            ..Default::default()
        };
        request.write().unwrap();
        open(notice(&request), &mut async_cx);
        open(notice(&request), &mut async_cx);
        vcx.run_until_parked();
        assert!(AskRequest::is_claimed(&request.request_id));
        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(pending_count(owner, cx), 1);
            let card = card(&request.request_id, cx).unwrap();
            let question = question_at(&card.request, 0);
            assert_eq!(
                ask_lines(&card, &question),
                [Some("Bash"), Some("printf hello"), Some("Print a greeting")]
            );
        });
        for selector in [
            "ask-description-0",
            "ask-description-1",
            "ask-description-2",
        ] {
            assert!(
                vcx.debug_bounds(selector).is_some(),
                "{selector} is painted"
            );
        }
        let option = vcx.debug_bounds("ask-option-0").unwrap().center();
        vcx.simulate_click(option, gpui::Modifiers::default());
        vcx.run_until_parked();
        let submit_button = vcx.debug_bounds("ask-primary").unwrap().center();
        vcx.simulate_click(submit_button, gpui::Modifiers::default());
        vcx.run_until_parked();
        let answer = AskAnswer::read(&request.request_id)
            .unwrap()
            .expect("first submission");
        answer.validate(&request).unwrap();
        assert_eq!(answer.answers[0].option_indexes, [0]);
        assert!(!answer.cancel);
        // The producer owns the answer file and removes it after consuming
        // the answer; the card's own second submit is a no-op while Done.
        open(notice(&request), &mut async_cx);
        app.update_in(&mut vcx, |_, window, cx| {
            assert_eq!(read(cx, |state| state.asks.len()), Some(1));
            submit(&request.request_id, window, cx);
        });
        assert!(AskAnswer::read(&request.request_id).unwrap().is_some());
        if let Ok(path) = crate::core::ask_protocol::answer_path(&request.request_id) {
            let _ = std::fs::remove_file(path);
        }
        request.remove().unwrap();
        vcx.executor().advance_clock(SETTLE);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-sheet").is_none());

        // Pi confirm has only a title and message, not an independent tool.
        request.request_id = "permission2".into();
        request.permission = Some(PermissionDescription {
            tool: None,
            summary: request.title.clone(),
            detail: Some("Print a greeting".into()),
        });
        request.write().unwrap();
        open(notice(&request), &mut async_cx);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-description-0").is_none());
        assert!(vcx.debug_bounds("ask-description-1").is_none());
        assert!(vcx.debug_bounds("ask-description-2").is_some());
        let cancel_button = vcx.debug_bounds("ask-cancel").unwrap().center();
        vcx.simulate_click(cancel_button, gpui::Modifiers::default());
        vcx.run_until_parked();
        let answer = AskAnswer::read(&request.request_id)
            .unwrap()
            .expect("cancel");
        answer.validate(&request).unwrap();
        assert!(answer.cancel);
        request.remove().unwrap();
        vcx.executor().advance_clock(SETTLE);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-sheet").is_none());

        request.request_id = "permission3".into();
        request.write().unwrap();
        open(notice(&request), &mut async_cx);
        vcx.run_until_parked();
        assert!(AskRequest::is_claimed(&request.request_id));
        request.expires_at = Some(1);
        request.write().unwrap();
        vcx.executor().advance_clock(LEASE);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-sheet").is_none());
        assert!(AskRequest::read(&request.request_id).is_err());
        assert!(!AskRequest::is_claimed(&request.request_id));
        assert!(AskAnswer::read(&request.request_id).unwrap().is_none());
    }

    #[gpui::test]
    fn an_ask_opens_over_its_own_pane_and_waits_behind_the_bell_otherwise(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let front = app.update_in(&mut vcx, |app, window, cx| {
            app.tabs[app.active]
                .pane
                .focused_or_first(window, cx)
                .map(|leaf| leaf.entity_id().as_u64())
        });
        assert!(front.is_some(), "the harness has a pane in front");
        let push = |vcx: &mut gpui::VisualTestContext,
                    id: &str,
                    pane: Option<u64>,
                    mut request: EmmaGateRequest| {
            app.update_in(vcx, |_, window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx).multi_line(true));
                request.request_id = id.into();
                let card = AskCard {
                    socket: None,
                    id: id.into(),
                    draft: Draft::new(&request),
                    request: Arc::new(request),
                    ask: None,
                    protocol: AskProtocol::Legacy,
                    owner: window.window_handle(),
                    pane,
                    input,
                    phase: Phase::Pending,
                    snoozed: false,
                    failed: false,
                    note_needs_answer: false,
                };
                let _ = write(cx, |state| admit(state, card));
                window.refresh();
            });
            vcx.run_until_parked();
        };
        let pending = |vcx: &mut gpui::VisualTestContext| {
            app.update_in(vcx, |_, window, cx| {
                pending_count(window.window_handle(), cx)
            })
        };

        // Another pane's ask never takes the screen: it lands in the list.
        push(
            &mut vcx,
            "far",
            front.map(|pane| pane + 1_000_000),
            questionnaire(),
        );
        assert_eq!(pending(&mut vcx), 1);
        assert!(vcx.debug_bounds("ask-panel").is_some(), "the list peeks");
        assert!(vcx.debug_bounds("ask-sheet").is_none());

        // Its row opens it.
        let row = vcx.debug_bounds("ask-row-0").expect("a row for the ask");
        vcx.simulate_click(row.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("ask-sheet").is_some(),
            "the row opens the ask"
        );
        assert!(vcx.debug_bounds("ask-panel").is_none());

        // Choosing is not answering, and putting it aside answers nothing.
        let option = vcx.debug_bounds("ask-option-1").expect("an option");
        vcx.simulate_click(option.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        let chosen = app.update_in(&mut vcx, |_, _, cx| {
            card("far", cx).map(|card| card.draft.selected[0].clone())
        });
        assert_eq!(chosen, Some(vec![1]));
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-sheet").is_none(), "Esc puts it aside");
        assert_eq!(pending(&mut vcx), 1, "and it is still waiting");

        // The pane in front owns its ask: it opens at once, even while
        // the pointer is still over an open sidebar preview's source row.
        let sidebar_row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(sidebar_row, None, gpui::Modifiers::none());
        vcx.executor()
            .advance_clock(crate::ui::sidebar_preview::PREVIEW_DELAY);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
        push(&mut vcx, "near", front, questionnaire());
        vcx.executor().advance_clock(MOVE);
        vcx.run_until_parked();
        // With a visible pane, center on its viewport.
        let sheet = vcx.debug_bounds("ask-sheet").expect("a sheet");
        let area = app
            .update_in(&mut vcx, |app, _, _| app.pane_viewport.get())
            .expect("the panes were painted");
        assert!(
            (sheet.center().x - area.center().x).abs() <= px(1.)
                && (sheet.center().y - area.center().y).abs() <= px(1.),
            "the sheet is centred on the panes: {sheet:?} vs {area:?}"
        );
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
        assert!(!app.update_in(&mut vcx, |app, _, _| app.sidebar_preview.active()));
        assert_eq!(pending(&mut vcx), 2);
        let close = vcx.debug_bounds("ask-sheet-close").expect("a close button");
        vcx.simulate_click(close.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-sheet").is_none());
        assert_eq!(pending(&mut vcx), 2);

        // Inbox hides the terminal; an approval gate centers on the window.
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();
        push(
            &mut vcx,
            "gate",
            front,
            request(
                r#"{"paneId":"p","requestId":"gate","toolCallId":"t","kind":"gate","stage":"shape",
                "preview":"Review the plan.","options":[{"index":0,"label":"Continue","action":"continue"}]}"#,
            ),
        );
        vcx.executor().advance_clock(MOVE);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("ask-gate-document").is_some());
        let sheet = vcx.debug_bounds("ask-sheet").expect("an approval gate");
        let viewport = app.update_in(&mut vcx, |_, window, _| window.viewport_size());
        assert!(
            (sheet.center().x - viewport.width / 2.).abs() <= px(1.)
                && (sheet.center().y - viewport.height / 2.).abs() <= px(1.),
            "the gate is centred on the window: {sheet:?} vs {viewport:?}"
        );
        vcx.simulate_click(gpui::point(px(1.), px(1.)), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("ask-sheet").is_none(),
            "the backdrop puts it aside"
        );
        assert_eq!(pending(&mut vcx), 3);
    }
}
