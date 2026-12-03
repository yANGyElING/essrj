//! Persistent desktop presentation for Emma stage gates.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Global, Image, ImageFormat, Render,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, div, img, point, prelude::*, px, rgb, size,
};
use gpui_component::button::Button;
use gpui_component::button::ButtonVariants as _;
use gpui_component::{Sizable as _, TitleBar};

use tty7_core::core::managed_pi::{
    EmmaGateRequest, read_gate_request, touch_gate_request, write_gate_answer,
};

use crate::terminal::notification::AgentAskGate;

const WIDTH: f32 = 754.;
const HEIGHT: f32 = 720.;
const MIN_WIDTH: f32 = 640.;
const MIN_HEIGHT: f32 = 420.;
const MARGIN: f32 = 24.;

#[derive(Default)]
struct ActiveGate(Option<AnyWindowHandle>);
impl Global for ActiveGate {}

fn gate_bounds(work: Bounds<gpui::Pixels>) -> Bounds<gpui::Pixels> {
    let width = px(WIDTH).min((work.size.width - px(MARGIN * 2.)).max(px(MIN_WIDTH)));
    let height = px(HEIGHT).min((work.size.height - px(MARGIN * 2.)).max(px(MIN_HEIGHT)));
    Bounds::new(
        point(
            (work.right() - width - px(MARGIN)).max(work.left() + px(MARGIN)),
            (work.top() + px(MARGIN)).min(work.bottom() - height - px(MARGIN)),
        ),
        size(width, height),
    )
}

pub(crate) fn open(
    gate: AgentAskGate,
    owner: AnyWindowHandle,
    display: &dyn gpui::PlatformDisplay,
    cx: &mut App,
) -> bool {
    let request = match read_gate_request(&gate.pane_key, &gate.request_id) {
        Ok(request) => request,
        Err(error) => {
            log::warn!("Emma gate request unavailable: {error:#}");
            return false;
        }
    };
    if let Some(previous) = cx.global_mut::<ActiveGate>().0.take() {
        let _ = previous.update(cx, |_, window, _| window.remove_window());
    }
    let watched = request.clone();
    let bounds = gate_bounds(display.visible_bounds());
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("tty7".to_owned()),
            titlebar: Some(TitlebarOptions {
                traffic_light_position: Some(crate::ui::theme::traffic_light_position()),
                ..TitleBar::title_bar_options()
            }),
            focus: true,
            kind: gpui::WindowKind::Normal,
            is_movable: true,
            is_resizable: true,
            is_minimizable: true,
            display_id: Some(display.id()),
            window_background: WindowBackgroundAppearance::Opaque,
            window_decorations: Some(WindowDecorations::Client),
            window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| GateCard::new(owner, request, window, cx)),
    );
    match opened {
        Ok(handle) => {
            cx.global_mut::<ActiveGate>().0 = Some(handle.into());
            // The bridge removes the request file when the answer is settled
            // or the session goes away. Reap the window instead of hanging.
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(4))
                        .await;
                    if handle.update(cx, |_, _window, _| {}).is_err() {
                        break;
                    }
                    if read_gate_request(&watched.pane_id, &watched.request_id).is_err()
                        || touch_gate_request(&watched).is_err()
                    {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                        break;
                    }
                }
            })
            .detach();
            true
        }
        Err(error) => {
            log::warn!("Emma gate window could not be opened: {error:#}");
            false
        }
    }
}

/// Register the gate's global state together with its close observer.
///
/// Both `open()` and the observer below read `ActiveGate`, so the global must
/// exist before either path can run. Reachable through
/// `agent_ask_notification::init`, which calls this exactly once at startup.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(ActiveGate::default());
    observe_owner_close(cx);
}

fn observe_owner_close(cx: &mut App) {
    cx.on_window_closed(|cx, id| {
        let active = cx.global::<ActiveGate>().0;
        let Some(active) = active else { return };
        if active.window_id() == id {
            cx.global_mut::<ActiveGate>().0 = None;
            return;
        }
        let state = active.read::<GateCard, _, _>(cx, |view, cx| {
            let card = view.read(cx);
            (
                card.owner,
                card.request.clone(),
                card.decided.load(Ordering::SeqCst),
            )
        });
        let Ok((owner, request, decided)) = state else {
            return;
        };
        if owner.window_id() == id {
            cx.global_mut::<ActiveGate>().0 = None;
            // The bridge owns the answer slot; an owner going away is a close.
            // Writing cancel is idempotent and prevents an indefinite wait.
            if !decided {
                let _ = write_gate_answer(&request, None, true);
            }
            let _ = active.update(cx, |_, window, _| window.remove_window());
        }
    })
    .detach();
}

struct GateCard {
    owner: AnyWindowHandle,
    request: EmmaGateRequest,
    scroll: gpui::ScrollHandle,
    decided: Arc<AtomicBool>,
}

impl GateCard {
    fn new(
        owner: AnyWindowHandle,
        request: EmmaGateRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let decided = Arc::new(AtomicBool::new(false));
        let close_request = request.clone();
        let close_decided = decided.clone();
        window.on_window_should_close(cx, move |_window, _cx| {
            if !close_decided.swap(true, Ordering::SeqCst) {
                let _ = write_gate_answer(&close_request, None, true);
            }
            true
        });
        Self {
            owner,
            request,
            scroll: gpui::ScrollHandle::new(),
            decided,
        }
    }

    fn submit(&mut self, option: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.decided.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Err(error) = write_gate_answer(&self.request, Some(option), false) {
            log::warn!("could not submit Emma gate answer: {error:#}");
        }
        window.remove_window();
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.decided.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Err(error) = write_gate_answer(&self.request, None, true) {
            log::warn!("could not cancel Emma gate: {error:#}");
        }
        window.remove_window();
        cx.notify();
    }

    fn header_icon(&self) -> Arc<Image> {
        static ICON: std::sync::OnceLock<Arc<Image>> = std::sync::OnceLock::new();
        ICON.get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!("../../assets/icons/sparkle.svg").to_vec(),
            ))
        })
        .clone()
    }

    fn option(&self, stash: bool) -> Option<(usize, String)> {
        let chosen = self
            .request
            .options
            .iter()
            .find(|option| (option.action == "stash") == stash)?;
        Some((chosen.index, chosen.label.clone()))
    }
}

impl Render for GateCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = self.option(true);
        let primary = self.option(false);
        let heading = if self.request.title.trim().is_empty() {
            "Emma · Next step".to_owned()
        } else {
            self.request.title.clone()
        };
        let subtitle = if self.request.stage.trim().is_empty() {
            self.request.question.clone()
        } else {
            format!("{} · {}", self.request.stage, self.request.question)
        };
        let markdown = if self.request.preview.trim().is_empty() {
            self.request.question.clone()
        } else {
            self.request.preview.clone()
        };
        let scroll = self.scroll.clone();
        let icon = self.header_icon();

        div()
            .size_full()
            .font_family("Segoe UI")
            .bg(rgb(0xffffff))
            .flex()
            .flex_col()
            .p(px(32.))
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_4()
                    .child(img(icon).size(px(64.)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(28.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0x17171a))
                                    .child(heading),
                            )
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .text_color(rgb(0x707078))
                                    .child(subtitle),
                            ),
                    ),
            )
            .child(
                div()
                    .id("emma-gate-document")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(0xe3e3e6))
                    .bg(rgb(0xfcfcfd))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px_6()
                    .py_5()
                    .child(gpui_component::text::TextView::markdown(
                        "emma-gate-markdown",
                        markdown,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(match secondary {
                        Some((index, label)) => Button::new("emma-gate-stash")
                            .label(label)
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit(index, window, cx)
                            }))
                            .into_any_element(),
                        None => div().into_any_element(),
                    })
                    .child(match primary {
                        Some((index, label)) => Button::new("emma-gate-continue")
                            .label(label)
                            .small()
                            .primary()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit(index, window, cx)
                            }))
                            .into_any_element(),
                        None => div().into_any_element(),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_bounds_keep_the_card_in_the_upper_right_margin() {
        let work = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
        let card = gate_bounds(work);
        assert_eq!(card.size, size(px(WIDTH), px(HEIGHT)));
        assert_eq!(card.right(), work.right() - px(MARGIN));
        assert_eq!(card.top(), work.top() + px(MARGIN));
    }

    /// The close observer reads `ActiveGate` on *every* window close, not just
    /// the gate's own. Before `init` registered the global, closing any window
    /// (including the Agent Ask card that shares the observer set) panicked with
    /// `no state of type ...ActiveGate exists`. Registering through `init` must
    /// make that path a no-op while no gate is open.
    #[gpui::test]
    fn init_registers_the_global_so_window_closes_do_not_panic(cx: &mut gpui::TestAppContext) {
        let owner = cx.add_window(|_, _| gpui::EmptyView);
        cx.update(|cx| {
            init(cx);
        });
        // This used to panic before the observer could return early.
        owner
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(cx.global::<ActiveGate>().0.is_none());
        });
    }
}
