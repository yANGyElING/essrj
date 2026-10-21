//! Windows-only desktop presentation for admitted agent questions.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Global, Image, ImageFormat, Render, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img, point,
    prelude::*, px, rgb, rgba, size,
};

use crate::terminal::notification::{Kind, Notification};

const LIFETIME: Duration = Duration::from_secs(5);
const WIDTH: f32 = 452.;
const HEIGHT: f32 = 105.;
const MARGIN: f32 = 24.;
// CSS blur radii are twice the Gaussian sigma used by GPUI. Reserve the
// shader's complete 3-sigma tail, including the downward offset.
const SHADOW_SIGMA: f32 = 17.;
const SHADOW_Y: f32 = 17.;
const SHADOW: f32 = SHADOW_Y + 3. * SHADOW_SIGMA;
static SENDER: Mutex<Option<smol::channel::Sender<(Notification, Instant)>>> = Mutex::new(None);

#[derive(Default)]
struct ActiveCard(Option<AnyWindowHandle>);
impl Global for ActiveCard {}

pub(crate) fn init(cx: &mut App) {
    let mut sender = SENDER.lock().unwrap();
    if sender.is_some() {
        return;
    }
    let (tx, rx) = smol::channel::bounded::<(Notification, Instant)>(32);
    *sender = Some(tx);
    drop(sender);
    cx.set_global(ActiveCard::default());
    cx.spawn(async move |cx| {
        while let Ok((notification, at)) = rx.recv().await {
            if at.elapsed() < LIFETIME {
                cx.update(|cx| open(notification, cx));
            }
        }
    })
    .detach();
    observe_owner_close(cx);
}

fn observe_owner_close(cx: &mut App) {
    cx.on_window_closed(|cx, id| {
        let active = cx.global::<ActiveCard>().0;
        if let Some(active) = active {
            if active.window_id() == id {
                cx.global_mut::<ActiveCard>().0 = None;
            } else {
                let owner = active.read::<Card, _, _>(cx, |view, cx| view.read(cx).owner);
                if owner.ok().is_some_and(|owner| owner.window_id() == id) {
                    cx.global_mut::<ActiveCard>().0 = None;
                    let _ = active.update(cx, |_, window, _| window.remove_window());
                }
            }
        }
    })
    .detach();
}

pub(crate) fn show(notification: Notification) {
    let sent = SENDER
        .lock()
        .ok()
        .and_then(|sender| {
            sender
                .as_ref()
                .map(|tx| tx.try_send((notification, Instant::now())).is_ok())
        })
        .unwrap_or(false);
    if !sent {
        log::warn!("agent ask presentation unavailable or full");
    }
}

fn card_bounds(work: Bounds<gpui::Pixels>) -> Bounds<gpui::Pixels> {
    let width = px(WIDTH).min(work.size.width);
    let height = px(HEIGHT).min(work.size.height);
    Bounds::new(
        point(
            (work.right() - width - px(MARGIN)).max(work.left()),
            (work.top() + px(MARGIN)).min(work.bottom() - height),
        ),
        size(width, height),
    )
}

fn open(notification: Notification, cx: &mut App) {
    open_with_display(notification, cx, |owner, cx| {
        owner
            .update(cx, |_, window, cx| window.display(cx))
            .ok()
            .flatten()
    });
}

fn open_with_display(
    notification: Notification,
    cx: &mut App,
    display_for_owner: impl FnOnce(
        AnyWindowHandle,
        &mut App,
    ) -> Option<std::rc::Rc<dyn gpui::PlatformDisplay>>,
) {
    let Kind::AgentAsk {
        agent,
        context,
        window: owner,
    } = notification.kind
    else {
        return;
    };
    let display = display_for_owner(owner, cx);
    let Some(display) = display else { return };
    let card = card_bounds(display.visible_bounds());
    let bounds = Bounds::new(
        card.origin - point(px(SHADOW), px(SHADOW)),
        card.size + size(px(SHADOW * 2.), px(SHADOW * 2.)),
    );
    // Latest admitted question replaces the old card. Each timer owns only its
    // own handle, so an older timeout cannot close the replacement.
    if let Some(previous) = cx.global_mut::<ActiveCard>().0.take() {
        let _ = previous.update(cx, |_, window, _| window.remove_window());
    }
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: false,
            non_activating: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id: Some(display.id()),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |_, cx| {
            cx.new(|_| Card {
                owner,
                pane: notification.pane,
                agent,
                body: single_line(&notification.body),
                context: single_line(&context),
                width: card.size.width,
            })
        },
    );
    match opened {
        Ok(handle) => {
            cx.global_mut::<ActiveCard>().0 = Some(handle.into());
            cx.spawn(async move |cx| {
                cx.background_executor().timer(LIFETIME).await;
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            })
            .detach();
        }
        Err(_) => log::warn!("agent ask window could not be opened"),
    }
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect()
}

struct Card {
    owner: AnyWindowHandle,
    pane: Option<u64>,
    agent: String,
    body: String,
    context: String,
    width: gpui::Pixels,
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        static LOGO: std::sync::OnceLock<Arc<Image>> = std::sync::OnceLock::new();
        let logo = LOGO
            .get_or_init(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Svg,
                    include_bytes!("../../assets/logo.svg").to_vec(),
                ))
            })
            .clone();
        let pane = self.pane;
        div().size_full().font_family("Segoe UI").child(
            div()
                .id("agent-ask-card")
                .role(gpui::Role::Button)
                .aria_label(format!(
                    "{}: {} — {}. Open source pane / 返回来源会话",
                    self.agent, self.body, self.context
                ))
                .absolute()
                .left(px(SHADOW))
                .top(px(SHADOW))
                .w(self.width)
                .h(px(HEIGHT))
                .rounded(px(23.))
                .bg(rgb(0xffffff))
                .border_1()
                .border_color(rgb(0xd6d6d6))
                .cursor_pointer()
                .shadow(vec![
                    gpui::BoxShadow {
                        color: rgba(0x00000021).into(),
                        offset: point(px(0.), px(SHADOW_Y)),
                        blur_radius: px(SHADOW_SIGMA),
                        spread_radius: px(0.),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: rgba(0x00000009).into(),
                        offset: point(px(0.), px(3.)),
                        blur_radius: px(4.5),
                        spread_radius: px(0.),
                        inset: false,
                    },
                ])
                .on_click(move |_, window, cx| {
                    window.remove_window();
                    if let Some(leaf_id) = pane {
                        cx.defer(move |cx| crate::ui::tray::reveal_pane(leaf_id, cx));
                    }
                })
                .child(
                    img(logo)
                        .absolute()
                        .left(px(18.))
                        .top(px(18.))
                        .size(px(46.)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(77.))
                        .right(px(20.))
                        .top(px(15.))
                        .overflow_hidden()
                        .text_color(rgb(0x17171a))
                        .child(
                            div()
                                .text_size(px(20.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .line_height(px(25.))
                                .truncate()
                                .child(single_line(&self.agent)),
                        )
                        .child(
                            div()
                                .text_size(px(20.))
                                .line_height(px(25.))
                                .truncate()
                                .child(self.body.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(18.))
                                .line_height(px(23.))
                                .text_color(rgb(0x777777))
                                .truncate()
                                .child(self.context.clone()),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ask(owner: AnyWindowHandle, body: &str) -> Notification {
        Notification {
            source: crate::terminal::notification::Source::Pane(42),
            kind: Kind::AgentAsk {
                agent: "Cursor".into(),
                context: "northwind · session".into(),
                window: owner,
            },
            title: "Cursor · northwind".into(),
            body: body.into(),
            pane: Some(42),
        }
    }

    #[gpui::test]
    fn replacement_gets_its_own_five_seconds_and_owner_close_retires_card(
        cx: &mut gpui::TestAppContext,
    ) {
        let owner = cx.add_window(|_, _| gpui::EmptyView);
        cx.update(|cx| {
            cx.set_global(ActiveCard::default());
            observe_owner_close(cx);
            open(ask(owner.into(), "first"), cx);
        });
        cx.run_until_parked();
        let first = cx.update(|cx| cx.global::<ActiveCard>().0.unwrap());
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        assert!(first.update(cx, |_, _, _| ()).is_ok());
        cx.update(|cx| open(ask(owner.into(), "replacement"), cx));
        cx.run_until_parked();
        let second = cx.update(|cx| cx.global::<ActiveCard>().0.unwrap());
        assert_ne!(first, second);
        assert!(first.update(cx, |_, _, _| ()).is_err());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(
            second.update(cx, |_, _, _| ()).is_ok(),
            "old timer must not close replacement"
        );
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        assert!(second.update(cx, |_, _, _| ()).is_err());
        cx.update(|cx| open(ask(owner.into(), "last"), cx));
        cx.run_until_parked();
        let last = cx.update(|cx| cx.global::<ActiveCard>().0.unwrap());
        owner
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert!(last.update(cx, |_, _, _| ()).is_err());
        assert!(cx.update(|cx| cx.global::<ActiveCard>().0.is_none()));
    }

    #[gpui::test]
    fn unavailable_owner_does_not_create_or_replace_a_card(cx: &mut gpui::TestAppContext) {
        let valid = cx.add_window(|_, _| gpui::EmptyView);
        let stale = cx.add_window(|_, _| gpui::EmptyView);
        stale
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            cx.set_global(ActiveCard::default());
            observe_owner_close(cx);
            open(ask(stale.into(), "stale"), cx);
            assert!(cx.global::<ActiveCard>().0.is_none());
            open(ask(valid.into(), "valid"), cx);
            let before = cx.global::<ActiveCard>().0.unwrap();
            open(ask(stale.into(), "stale replacement"), cx);
            assert_eq!(cx.global::<ActiveCard>().0, Some(before));
            assert!(before.update(cx, |_, _, _| ()).is_ok());
        });
    }

    #[gpui::test]
    fn missing_display_does_not_create_or_replace_a_card(cx: &mut gpui::TestAppContext) {
        let owner = cx.add_window(|_, _| gpui::EmptyView);
        cx.update(|cx| {
            cx.set_global(ActiveCard::default());
            observe_owner_close(cx);
            // TestPlatform always supplies a display. Inject its absence at the
            // same resolution boundary used by production, with a live owner.
            let no_display = |owner: AnyWindowHandle, cx: &mut App| {
                assert!(owner.update(cx, |_, _, _| ()).is_ok());
                None
            };
            open_with_display(ask(owner.into(), "no display"), cx, no_display);
            assert!(cx.global::<ActiveCard>().0.is_none());
            open(ask(owner.into(), "valid"), cx);
            let before = cx.global::<ActiveCard>().0.unwrap();
            open_with_display(ask(owner.into(), "no display replacement"), cx, no_display);
            assert_eq!(cx.global::<ActiveCard>().0, Some(before));
            assert!(before.update(cx, |_, _, _| ()).is_ok());
        });
    }

    #[test]
    fn shadow_padding_contains_the_complete_gaussian_tail() {
        assert!(SHADOW >= SHADOW_Y.abs() + 3. * SHADOW_SIGMA);
        assert!(SHADOW >= 3. + 3. * 4.5);
    }

    #[test]
    fn placement_uses_work_area_including_negative_monitor_origins() {
        let work = Bounds::new(point(px(-1920.), px(40.)), size(px(1920.), px(1040.)));
        assert_eq!(
            card_bounds(work),
            Bounds::new(point(px(-476.), px(64.)), size(px(452.), px(105.)))
        );
        let tiny = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(80.)));
        assert_eq!(card_bounds(tiny), tiny);
    }
    #[test]
    fn multiline_payload_stays_on_one_line_without_losing_unicode() {
        assert_eq!(single_line("请确认\r\n权限\t✓"), "请确认  权限 ✓");
        assert_eq!(LIFETIME, Duration::from_secs(5));
    }
}
