//! In-app center for Emma asks claimed by the tty7 bridge.
//!
//! Only a claimed ask reaches this module: the Pi bridge writes a private
//! request file and folds a one-line notice into the pane status. Anything
//! unclaimed stays with Emma's own terminal questionnaire.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext, AsyncApp, Context, ElementId, Entity, Global,
    Window, div, prelude::*, px, rgb,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Disableable, Sizable};
use tty7_core::core::managed_pi::{
    AskAnswerEntry, EmmaGateRequest, write_ask_answer, write_gate_answer,
};

use crate::terminal::notification::Notification;
use crate::ui::app::Tty7App;

const LIFETIME: Duration = Duration::from_secs(5);
const STACK_WIDTH: f32 = 800.;
const STACK_HEIGHT: f32 = 560.;

static SENDER: Mutex<Option<smol::channel::Sender<Notification>>> = Mutex::new(None);

#[derive(Default)]
struct CenterGlobal(Mutex<CenterState>);
impl Global for CenterGlobal {}

#[derive(Default)]
struct CenterState {
    asks: Vec<AskCard>,
    collapsed: Vec<AskCard>,
    bell_owner: Option<AnyWindowHandle>,
    seq: u64,
}

#[derive(Clone)]
struct AskCard {
    id: String,
    request: EmmaGateRequest,
    owner: AnyWindowHandle,
    pane: Option<u64>,
    input: Entity<InputState>,
    expires_at: Option<Instant>,
    frozen: bool,
    done: bool,
    submitting: bool,
    step: usize,
    selected: Vec<Vec<usize>>,
    seq: u64,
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
    cx.spawn(async move |cx| {
        while let Ok(notification) = rx.recv().await {
            open(notification, cx);
        }
    })
    .detach();
}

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

pub(crate) fn pending_count(handle: AnyWindowHandle, cx: &App) -> usize {
    cx_global(cx, |state| {
        state
            .asks
            .iter()
            .chain(state.collapsed.iter())
            .filter(|ask| ask.owner == handle)
            .count()
    })
    .unwrap_or(0)
}

pub(crate) fn toggle_bell(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    let changed = cx_global_mut(cx, |state| {
        state.bell_owner = if state.bell_owner == Some(handle) {
            None
        } else {
            Some(handle)
        };
    });
    if changed.is_some() {
        window.refresh();
    }
}

fn cx_global<T>(cx: &App, f: impl FnOnce(&CenterState) -> T) -> Option<T> {
    let state = cx.global::<CenterGlobal>();
    let guard = state.0.lock().ok()?;
    Some(f(&guard))
}

fn cx_global_mut<T>(cx: &App, f: impl FnOnce(&mut CenterState) -> T) -> Option<T> {
    let state = cx.global::<CenterGlobal>();
    let mut guard = state.0.lock().ok()?;
    Some(f(&mut guard))
}

fn async_global<T>(cx: &AsyncApp, f: impl FnOnce(&CenterState) -> T) -> Option<T> {
    cx.try_read_global::<CenterGlobal, Option<T>>(|global, _| {
        let guard = global.0.lock().ok()?;
        Some(f(&guard))
    })
    .flatten()
}

fn async_global_mut<T>(cx: &AsyncApp, f: impl FnOnce(&mut CenterState) -> T) -> Option<T> {
    cx.update_global::<CenterGlobal, Option<T>>(|global, _| {
        let mut guard = global.0.lock().ok()?;
        Some(f(&mut guard))
    })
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
    let request =
        match tty7_core::core::managed_pi::read_gate_request(&gate.pane_key, &gate.request_id) {
            Ok(request) => request,
            Err(error) => {
                log::warn!("Emma ask request unavailable: {error:#}");
                return;
            }
        };
    let input = match owner.update(cx, |_, window, cx| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .placeholder("补充说明…")
        })
    }) {
        Ok(input) => input,
        Err(error) => {
            log::warn!("Emma ask could not create its input: {error:#}");
            return;
        }
    };
    let id = request.request_id.clone();
    let pane = notification.pane;
    let question_count = request.questions.len().max(1);
    let Some(seq) = async_global_mut(cx, |state| {
        state.seq = state.seq.wrapping_add(1);
        let seq = state.seq;
        state.asks.push(AskCard {
            id: id.clone(),
            request,
            owner,
            pane,
            input,
            expires_at: Some(Instant::now() + LIFETIME),
            frozen: false,
            done: false,
            submitting: false,
            step: 0,
            selected: vec![Vec::new(); question_count],
            seq,
        });
        seq
    }) else {
        return;
    };
    schedule_expiry(id.clone(), owner, seq, cx);
    schedule_tick(id.clone(), owner, cx);
    schedule_lease(id, owner, cx);
    let _ = owner.update(cx, |_, window, _| window.refresh());
}

fn schedule_expiry(id: String, owner: AnyWindowHandle, seq: u64, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(LIFETIME).await;
        let expired = async_global_mut(cx, |state| {
            let Some(position) = state
                .asks
                .iter()
                .position(|ask| ask.id == id && ask.seq == seq)
            else {
                return false;
            };
            let ask = &state.asks[position];
            if ask.frozen || ask.done || !ask.expires_at.is_some_and(|at| Instant::now() >= at) {
                return false;
            }
            let ask = state.asks.remove(position);
            state.collapsed.push(ask);
            true
        });
        if expired == Some(true) {
            let _ = owner.update(cx, |_, window, _| window.refresh());
        }
    })
    .detach();
}

fn schedule_tick(id: String, owner: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let Some(active) = async_global(cx, |state| {
                state
                    .asks
                    .iter()
                    .any(|ask| ask.id == id && !ask.frozen && !ask.done && ask.expires_at.is_some())
            }) else {
                break;
            };
            if !active {
                break;
            }
            if owner.update(cx, |_, window, _| window.refresh()).is_err() {
                break;
            }
        }
    })
    .detach();
}

fn schedule_lease(id: String, owner: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let Some(request) = async_global(cx, |state| {
                state
                    .asks
                    .iter()
                    .chain(state.collapsed.iter())
                    .find(|ask| ask.id == id)
                    .map(|ask| ask.request.clone())
            })
            .flatten() else {
                break;
            };
            if owner.update(cx, |_, _, _| ()).is_err() {
                let _ = tty7_core::core::managed_pi::write_ask_answer(&request, &[], true, None);
                remove(&id, cx);
                break;
            }
            if tty7_core::core::managed_pi::read_gate_request(&request.pane_id, &request.request_id)
                .is_err()
            {
                remove(&id, cx);
                let _ = owner.update(cx, |_, window, _| window.refresh());
                break;
            }
            let _ = tty7_core::core::managed_pi::touch_gate_request(&request);
        }
    })
    .detach();
}

fn remove(id: &str, cx: &AsyncApp) {
    let _ = async_global_mut(cx, |state| {
        state.asks.retain(|ask| ask.id != id);
        state.collapsed.retain(|ask| ask.id != id);
    });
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

fn is_gate(request: &EmmaGateRequest) -> bool {
    if request.kind == "gate" {
        return true;
    }
    if request.kind == "ask" {
        return false;
    }
    // Older requests predate `kind`; only the flat stage-gate shape qualifies.
    !request.options.is_empty()
        && request
            .options
            .iter()
            .all(|option| !option.action.is_empty())
}

fn all_answered(card: &AskCard, cx: &App) -> bool {
    let multi_question = card.request.questions.len() > 1;
    let text = if multi_question {
        String::new()
    } else {
        card.input.read(cx).value().trim().to_owned()
    };
    if card.request.questions.is_empty() {
        return !card.selected.first().is_some_and(|v| v.is_empty()) || !text.is_empty();
    }
    card.request.questions.iter().enumerate().all(|(i, _q)| {
        !card.selected.get(i).is_some_and(|v| v.is_empty())
            || (!multi_question && i == card.step && !text.is_empty())
    })
}

fn answers_for(card: &AskCard, cx: &App) -> Vec<AskAnswerEntry> {
    let multi_question = card.request.questions.len() > 1;
    let text = if multi_question {
        String::new()
    } else {
        card.input.read(cx).value().trim().to_owned()
    };
    let count = card.request.questions.len().max(1);
    (0..count)
        .map(|i| {
            let option_indexes = card.selected.get(i).cloned().unwrap_or_default();
            let single = card
                .request
                .questions
                .get(i)
                .is_some_and(|question| !question.multi_select);
            AskAnswerEntry {
                question_index: i,
                // Emma rejects single-select answers that carry both an option
                // and free text. The input serves as the free-text answer only
                // when no option was chosen.
                option_indexes: option_indexes.clone(),
                text: if i == card.step
                    && !text.is_empty()
                    && (!single || option_indexes.is_empty())
                {
                    Some(text.clone())
                } else {
                    None
                },
                notes: None,
            }
        })
        .filter(|entry| !entry.option_indexes.is_empty() || entry.text.is_some())
        .collect()
}

fn gate_choice(request: &EmmaGateRequest, stash: bool) -> Option<usize> {
    request
        .options
        .iter()
        .find(|option| (option.action == "stash") == stash)
        .map(|option| option.index)
}

fn claim_submit(id: &str, cx: &App) -> bool {
    cx_global_mut(cx, |state| {
        let Some(ask) = state
            .asks
            .iter_mut()
            .chain(state.collapsed.iter_mut())
            .find(|ask| ask.id == id)
        else {
            return false;
        };
        if ask.submitting {
            false
        } else {
            ask.submitting = true;
            true
        }
    })
    .unwrap_or(false)
}

fn release_submit(id: &str, cx: &App) {
    let _ = cx_global_mut(cx, |state| {
        if let Some(ask) = state
            .asks
            .iter_mut()
            .chain(state.collapsed.iter_mut())
            .find(|ask| ask.id == id)
        {
            ask.submitting = false;
        }
    });
}

fn submit(id: &str, window: &mut Window, cx: &mut App) {
    if !claim_submit(id, cx) {
        return;
    }
    let card = cx_global(&*cx, |state| {
        state
            .asks
            .iter()
            .chain(state.collapsed.iter())
            .find(|ask| ask.id == id)
            .cloned()
    })
    .flatten();
    let Some(card) = card else {
        release_submit(id, cx);
        return;
    };
    let result = if is_gate(&card.request) {
        let choice = gate_choice(&card.request, false)
            .or_else(|| card.request.options.first().map(|option| option.index));
        match choice {
            Some(choice) => write_gate_answer(&card.request, Some(choice), false),
            None => Err(anyhow::anyhow!("gate has no primary option")),
        }
    } else {
        let answers = answers_for(&card, cx);
        if answers.is_empty() {
            release_submit(id, cx);
            return;
        }
        write_ask_answer(&card.request, &answers, false, None)
    };
    match result {
        Ok(()) => {
            let _ = cx_global_mut(&*cx, |state| {
                if let Some(ask) = state
                    .asks
                    .iter_mut()
                    .chain(state.collapsed.iter_mut())
                    .find(|ask| ask.id == id)
                {
                    ask.done = true;
                }
            });
            window.refresh();
            let owner = card.owner;
            let card_id = card.id.clone();
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                remove(&card_id, cx);
                let _ = owner.update(cx, |_, window, _| window.refresh());
            })
            .detach();
        }
        Err(error) => {
            log::warn!("could not submit Emma ask answer: {error:#}");
            release_submit(id, cx);
            window.refresh();
        }
    }
}

fn gate_stash(id: &str, window: &mut Window, cx: &mut App) {
    if !claim_submit(id, cx) {
        return;
    }
    let card = cx_global(&*cx, |state| {
        state
            .asks
            .iter()
            .chain(state.collapsed.iter())
            .find(|ask| ask.id == id)
            .cloned()
    })
    .flatten();
    let Some(card) = card else {
        release_submit(id, cx);
        return;
    };
    let Some(choice) = gate_choice(&card.request, true) else {
        release_submit(id, cx);
        return;
    };
    if let Err(error) = write_gate_answer(&card.request, Some(choice), false) {
        log::warn!("could not stash Emma gate: {error:#}");
        release_submit(id, cx);
        window.refresh();
        return;
    }
    let _ = cx_global_mut(&*cx, |state| {
        if let Some(ask) = state
            .asks
            .iter_mut()
            .chain(state.collapsed.iter_mut())
            .find(|ask| ask.id == id)
        {
            ask.done = true;
        }
    });
    window.refresh();
    let owner = card.owner;
    let card_id = card.id.clone();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(320))
            .await;
        remove(&card_id, cx);
        let _ = owner.update(cx, |_, window, _| window.refresh());
    })
    .detach();
}

fn select(id: &str, question_index: usize, option_index: usize, window: &mut Window, cx: &App) {
    let changed = cx_global_mut(cx, |state| {
        let Some(card) = state.asks.iter_mut().find(|ask| ask.id == id) else {
            return false;
        };
        let multi = card
            .request
            .questions
            .get(question_index)
            .is_some_and(|q| q.multi_select);
        let values = card
            .selected
            .get_mut(question_index)
            .expect("selection row exists");
        if multi {
            if let Some(position) = values.iter().position(|index| *index == option_index) {
                values.remove(position);
            } else {
                values.push(option_index);
            }
        } else {
            *values = vec![option_index];
        }
        true
    });
    if changed == Some(true) {
        window.refresh();
    }
}

fn set_step(id: &str, step: usize, window: &mut Window, cx: &App) {
    let changed = cx_global_mut(cx, |state| {
        if let Some(card) = state.asks.iter_mut().find(|ask| ask.id == id) {
            card.step = step;
            true
        } else {
            false
        }
    });
    if changed == Some(true) {
        window.refresh();
    }
}

fn activate(id: &str, window: &mut Window, cx: &mut App) {
    let card = cx_global_mut(&*cx, |state| {
        let ask = state
            .collapsed
            .iter()
            .position(|ask| ask.id == id)
            .map(|position| state.collapsed.remove(position))
            .or_else(|| {
                state
                    .asks
                    .iter()
                    .position(|ask| ask.id == id)
                    .map(|position| state.asks.remove(position))
            });
        let Some(mut ask) = ask else {
            return None;
        };
        ask.frozen = true;
        ask.expires_at = None;
        state.seq = state.seq.wrapping_add(1);
        ask.seq = state.seq;
        state.asks.insert(0, ask.clone());
        Some(ask)
    })
    .flatten();
    if let Some(card) = card {
        let handle = window.window_handle();
        let _ = cx_global_mut(cx, |state| {
            if state.bell_owner == Some(handle) {
                state.bell_owner = None;
            }
        });
        if let Some(pane) = card.pane {
            cx.defer(move |cx| crate::ui::tray::reveal_pane(pane, cx));
        }
    }
    window.refresh();
}

pub(crate) fn render(
    active_pane: Option<u64>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> Option<AnyElement> {
    // The pane that is currently in front owns its ask: it stays open until
    // answered and never collapses into the bell.
    let handle = window.window_handle();
    let _ = cx_global_mut(&*cx, |state| {
        for ask in &mut state.asks {
            if ask.owner == handle && active_pane.is_some() && ask.pane == active_pane {
                ask.frozen = true;
                ask.expires_at = None;
            }
        }
    });

    let (asks, stack_asks, collapsed, bell_open) = cx_global(&*cx, |state| {
        let mut asks: Vec<AskCard> = state
            .asks
            .iter()
            .filter(|ask| ask.owner == handle)
            .cloned()
            .collect();
        asks.sort_by(|a, b| b.frozen.cmp(&a.frozen).then_with(|| b.seq.cmp(&a.seq)));
        let stack_asks: Vec<AskCard> = asks.iter().take(3).cloned().collect();
        let collapsed: Vec<AskCard> = state
            .collapsed
            .iter()
            .filter(|ask| ask.owner == handle)
            .cloned()
            .collect();
        (
            asks,
            stack_asks,
            collapsed,
            state.bell_owner == Some(handle),
        )
    })?;

    let viewport = window.viewport_size();
    let stack_left = (viewport.width - px(STACK_WIDTH)).max(px(0.)) / 2.;
    let stack_top = (viewport.height - px(STACK_HEIGHT)).max(px(0.)) / 2.;

    let mut layers = Vec::new();
    for (layer, ask) in stack_asks.iter().enumerate().rev() {
        let width = match layer {
            1 => STACK_WIDTH - 40.,
            2 => STACK_WIDTH - 80.,
            _ => STACK_WIDTH,
        };
        let left = stack_left + px((STACK_WIDTH - width) / 2.);
        let top = match layer {
            1 => stack_top - px(17.),
            2 => stack_top - px(31.),
            _ => stack_top,
        };
        layers.push(render_card(ask, layer == 0, left, top, width, window, cx));
    }

    let bell = if bell_open {
        div()
            .absolute()
            .left(px(12.))
            .top(px(48.))
            .w(px(340.))
            .max_h(px(420.))
            .overflow_y_scrollbar()
            .rounded(px(12.))
            .border_1()
            .border_color(rgb(0xe3e3e6))
            .bg(rgb(0xffffff))
            .shadow(shadow(16., 40., 0.18))
            .p(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(0x707078))
                    .px(px(8.))
                    .py(px(6.))
                    .child("待处理的问题"),
            )
            .children(collapsed.iter().chain(asks.iter()).map(|ask| {
                let id = ask.id.clone();
                let title = ask.request.title.clone();
                let pane = ask.pane;
                div()
                    .id(ElementId::Name(format!("ask-bell-item-{}", id).into()))
                    .cursor_pointer()
                    .rounded(px(8.))
                    .px(px(10.))
                    .py(px(9.))
                    .hover(|style| style.bg(rgb(0xf2f2f7)))
                    .on_click(move |_, window, cx| activate(&id, window, cx))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0x8a8a91))
                            .child(format!("来自会话 {}", pane.unwrap_or(0))),
                    )
            }))
            .into_any_element()
    } else {
        div().into_any_element()
    };

    if asks.is_empty() && collapsed.is_empty() {
        return None;
    }

    Some(
        div()
            .id("tty7-ask-center-overlay")
            .absolute()
            .inset_0()
            .children(layers)
            .child(bell)
            .into_any_element(),
    )
}

fn render_card(
    ask: &AskCard,
    top: bool,
    left: gpui::Pixels,
    top_px: gpui::Pixels,
    width: f32,
    window: &mut Window,
    cx: &Context<Tty7App>,
) -> AnyElement {
    let gate = is_gate(&ask.request);
    let ready = gate || all_answered(ask, cx);
    let id = ask.id.clone();
    let title = if ask.request.title.trim().is_empty() {
        "Emma · Ask".to_owned()
    } else {
        ask.request.title.clone()
    };
    let countdown = if top && !ask.frozen && !ask.done {
        let remaining = ask
            .expires_at
            .map(|at| {
                at.saturating_duration_since(Instant::now()).as_secs_f32() / LIFETIME.as_secs_f32()
            })
            .unwrap_or(0.)
            .clamp(0., 1.);
        Some(remaining)
    } else {
        None
    };

    let mut card = div()
        .id(ElementId::Name(format!("tty7-ask-card-{}", id).into()))
        .absolute()
        .left(left)
        .top(top_px)
        .w(px(width))
        .min_h(px(400.))
        .rounded(px(16.))
        .bg(rgb(0xffffff))
        .shadow(shadow(18., 48., 0.10))
        .border_1()
        .border_color(rgb(0xe9e9ec))
        .p(px(16.))
        .px(px(22.))
        .pb(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .when(top, |card| card.occlude())
        .when(top, |card| {
            card.on_click(cx.listener({
                let id = id.clone();
                move |_, _, window, cx| activate(&id, window, cx)
            }))
        });

    if let Some(remaining) = countdown {
        card = card.child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .h(px(3.))
                .w(px(width * remaining))
                .bg(rgb(0x0a84ff))
                .rounded(px(2.)),
        );
    }

    card = card.child(
        div()
            .text_size(px(24.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .line_height(px(30.))
            .text_color(rgb(0x17171a))
            .child(title.clone()),
    );

    let sheet = if gate {
        render_gate_sheet(ask, &id, window, cx)
    } else {
        render_ask_sheet(ask, &id, top, window, cx)
    };
    card = card.child(sheet);

    if gate {
        let stash = gate_choice(&ask.request, true);
        let primary = gate_choice(&ask.request, false)
            .or_else(|| ask.request.options.first().map(|option| option.index));
        card = card.child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .items_center()
                .child(if let Some(option) = stash {
                    Button::new(ElementId::Name(format!("ask-gate-stash-{}", id).into()))
                        .label(stash_label(&ask.request, option))
                        .small()
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |_, _, window, cx| gate_stash(&id, window, cx)
                        }))
                        .into_any_element()
                } else {
                    div().into_any_element()
                })
                .child(if let Some(option) = primary {
                    Button::new(ElementId::Name(format!("ask-gate-primary-{}", id).into()))
                        .label(primary_label(&ask.request, option))
                        .small()
                        .primary()
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |_, _, window, cx| submit(&id, window, cx)
                        }))
                        .into_any_element()
                } else {
                    div().into_any_element()
                }),
        );
    } else if ask.request.questions.len() <= 1 {
        card = card.child(
            div().flex().flex_row().justify_end().child(
                Button::new(ElementId::Name(format!("ask-submit-{}", id).into()))
                    .label(if ask.done { "已提交 ✓" } else { "提交" })
                    .small()
                    .primary()
                    .disabled(!ready)
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |_, _, window, cx| submit(&id, window, cx)
                    })),
            ),
        );
    }

    card.into_any_element()
}

fn render_gate_sheet(
    ask: &AskCard,
    id: &str,
    _window: &mut Window,
    _cx: &Context<Tty7App>,
) -> AnyElement {
    let document = if ask.request.preview.trim().is_empty() {
        ask.request.question.clone()
    } else {
        ask.request.preview.clone()
    };
    div()
        .id(ElementId::Name(format!("ask-sheet-{}", id).into()))
        .flex_1()
        .min_h(px(360.))
        .max_h(px(500.))
        .overflow_y_scrollbar()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(0xe3e3e6))
        .bg(rgb(0xfcfcfd))
        .p(px(20.))
        .px(px(22.))
        .child(gpui_component::text::TextView::markdown(
            ElementId::Name(format!("ask-gate-markdown-{}", id).into()),
            document,
        ))
        .into_any_element()
}

fn render_ask_sheet(
    ask: &AskCard,
    id: &str,
    top: bool,
    window: &mut Window,
    cx: &Context<Tty7App>,
) -> AnyElement {
    let questions = &ask.request.questions;
    let multi_question = questions.len() > 1;
    let mut sheet = div()
        .id(ElementId::Name(format!("ask-sheet-{}", id).into()))
        .flex_1()
        .min_h(px(0.))
        .max_h(px(420.))
        .overflow_y_scrollbar()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(0xe3e3e6))
        .bg(rgb(0xfcfcfd))
        .p(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.));

    if multi_question {
        let mut tabs = div()
            .flex()
            .flex_row()
            .items_center()
            .rounded(px(10.))
            .bg(rgb(0xf2f2f7))
            .p(px(3.))
            .gap(px(4.));
        for (index, question) in questions.iter().enumerate() {
            let answered = ask
                .selected
                .get(index)
                .is_some_and(|selected| !selected.is_empty());
            let label = if question.header.trim().is_empty() {
                format!("Q{}", index + 1)
            } else {
                question.header.clone()
            };
            let mark = if answered { "■" } else { "□" };
            let id = id.to_owned();
            tabs = tabs.child(
                div()
                    .id(ElementId::NamedInteger(
                        format!("ask-tab-{}", id).into(),
                        index as u64,
                    ))
                    .cursor_pointer()
                    .rounded(px(8.))
                    .when(index == ask.step, |tab| tab.bg(rgb(0xffffff)))
                    .px(px(12.))
                    .py(px(7.))
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(format!("{mark} {label}"))
                    .on_click(move |_, window, cx| {
                        activate(&id, window, cx);
                        set_step(&id, index, window, cx)
                    }),
            );
        }
        let all_done = all_answered(ask, cx);
        let id = id.to_owned();
        tabs = tabs.child(
            div()
                .id(ElementId::Name(format!("ask-tab-submit-{}", id).into()))
                .cursor_pointer()
                .rounded(px(8.))
                .when(all_done, |tab| tab.bg(rgb(0xffffff)))
                .px(px(12.))
                .py(px(7.))
                .text_size(px(13.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(if all_done {
                    rgb(0x0a84ff)
                } else {
                    rgb(0x9a9aa1)
                })
                .child("✓ 提交")
                .on_click(move |_, window, cx| {
                    if all_answered_card(&id, window, cx) {
                        submit(&id, window, cx)
                    }
                }),
        );
        sheet = sheet.child(tabs);
    }

    let index = if multi_question { ask.step } else { 0 };
    let question = questions.get(index).cloned().unwrap_or_default();
    if multi_question && !question.question.trim().is_empty() {
        sheet = sheet.child(
            div()
                .text_size(px(16.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .line_height(px(24.))
                .text_color(rgb(0x17171a))
                .child(question.question.clone()),
        );
    }
    if !question.preview.trim().is_empty() {
        sheet = sheet.child(
            div()
                .text_size(px(16.))
                .line_height(px(26.))
                .text_color(rgb(0x3a3a3c))
                .child(question.preview.clone()),
        );
    }

    for option in &question.options {
        let option_index = option.index;
        let selected = ask
            .selected
            .get(index)
            .is_some_and(|values| values.contains(&option_index));
        let multi = question.multi_select;
        let id = id.to_owned();
        let mark = if multi {
            div()
                .w(px(18.))
                .h(px(18.))
                .flex_none()
                .rounded(px(4.))
                .border_1()
                .border_color(if selected {
                    rgb(0x0a84ff)
                } else {
                    rgb(0xc7c7cd)
                })
                .bg(if selected {
                    rgb(0x0a84ff)
                } else {
                    rgb(0xffffff)
                })
                .when(selected, |mark| {
                    mark.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xffffff))
                            .child("✓"),
                    )
                })
        } else {
            div()
                .w(px(18.))
                .h(px(18.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(if selected {
                    rgb(0x0a84ff)
                } else {
                    rgb(0xc7c7cd)
                })
                .when(selected, |mark| {
                    mark.child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .ml(px(4.))
                            .mt(px(4.))
                            .rounded_full()
                            .bg(rgb(0x0a84ff)),
                    )
                })
        };
        sheet = sheet.child(
            div()
                .id(ElementId::NamedInteger(
                    format!("ask-option-{}-{}", id, index).into(),
                    option_index as u64,
                ))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.))
                .rounded(px(9.))
                .border_1()
                .border_color(if selected {
                    rgb(0x0a84ff)
                } else {
                    rgb(0xe3e3e6)
                })
                .bg(if selected {
                    rgb(0xf3f8ff)
                } else {
                    rgb(0xffffff)
                })
                .px(px(15.))
                .py(px(11.))
                .hover(|row| row.bg(rgb(0xf7f7fa)))
                .on_click(move |_, window, cx| {
                    activate(&id, window, cx);
                    select(&id, index, option_index, window, cx)
                })
                .child(mark)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(option.label.clone()),
                        )
                        .when(!option.description.trim().is_empty(), |body| {
                            body.child(
                                div()
                                    .mt(px(3.))
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(rgb(0x707078))
                                    .child(option.description.clone()),
                            )
                        }),
                ),
        );
    }

    let selected = ask.selected.get(index).cloned().unwrap_or_default();
    let option_chosen = !multi_question && !question.multi_select && !selected.is_empty();
    if !multi_question && !option_chosen {
        sheet = sheet.child(
            div()
                .mt(px(2.))
                .rounded(px(9.))
                .border_1()
                .border_color(rgb(0xe3e3e6))
                .bg(rgb(0xffffff))
                .p(px(8.))
                .child(Input::new(&ask.input).h(px(56.))),
        );
    }
    let _ = (top, window);
    sheet.into_any_element()
}

fn all_answered_card(id: &str, _window: &mut Window, cx: &App) -> bool {
    cx_global(&*cx, |state| {
        state
            .asks
            .iter()
            .find(|ask| ask.id == id)
            .is_some_and(|ask| all_answered(ask, cx))
    })
    .unwrap_or(false)
}

fn stash_label(request: &EmmaGateRequest, index: usize) -> String {
    request
        .options
        .iter()
        .find(|option| option.index == index)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| "Stash".to_owned())
}

fn primary_label(request: &EmmaGateRequest, index: usize) -> String {
    request
        .options
        .iter()
        .find(|option| option.index == index)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| "Continue".to_owned())
}
