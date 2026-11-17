//! Windows-only desktop presentation for admitted agent questions.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Global, Image, ImageFormat, Render, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img, point,
    prelude::*, px, rgb, size,
};

use crate::terminal::notification::{Kind, Notification};

const LIFETIME: Duration = Duration::from_secs(5);
const WIDTH: f32 = 452.;
const HEIGHT: f32 = 105.;
const MARGIN: f32 = 24.;
/// The card's own corner radius. Windows 11 hands the shape to DWM instead
/// (8px, fixed by the system), so there the card is square and this is unused.
const CORNER_RADIUS: f32 = 23.;
static SENDER: Mutex<Option<smol::channel::Sender<(Notification, Instant)>>> = Mutex::new(None);

#[derive(Default)]
struct ActiveCard(Option<AnyWindowHandle>);
impl Global for ActiveCard {}

/// Where this card's rounded corners come from.
///
/// The old card floated in a window 68px larger on every side and painted a
/// Gaussian shadow into that margin, so everything around it was see-through:
/// 94k px², twice the card's own area. Neither shape below keeps that margin —
/// the window *is* the card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CardShape {
    /// Windows 11: DWM rounds the window itself, so the window is opaque and
    /// the card inside it is square. The 68px ring is gone; what is still
    /// see-through is the four 8px notches DWM cuts out of the corners —
    /// about 55 px², a tenth of a percent of the card.
    DwmRounded,
    /// Windows 10 has no window rounding, so the card paints its own corners
    /// over a transparent window. Only the four corner notches show the
    /// desktop through — 454 px², under 1% of the card.
    SelfRounded,
}

/// Split on the OS build rather than on `cfg!`: the API arrives at 22000, and
/// taking the build as an argument is what lets both branches be covered by
/// the suite on whichever Windows runs it.
fn card_shape(build: u32) -> CardShape {
    if build >= 22_000 {
        CardShape::DwmRounded
    } else {
        CardShape::SelfRounded
    }
}

impl CardShape {
    /// Only an opaque surface can be clipped into a rounded window; Windows 10
    /// needs the alpha for the corners it paints itself.
    fn background(self) -> WindowBackgroundAppearance {
        match self {
            Self::DwmRounded => WindowBackgroundAppearance::Opaque,
            Self::SelfRounded => WindowBackgroundAppearance::Transparent,
        }
    }

    fn radius(self) -> f32 {
        match self {
            Self::DwmRounded => 0.,
            Self::SelfRounded => CORNER_RADIUS,
        }
    }

    /// Only the card that draws its own corners also draws their edge. On
    /// Windows 11 DWM's border follows the window it rounded, and a square 1px
    /// ring inside it would be cut at the corners.
    fn paints_hairline(self) -> bool {
        match self {
            Self::DwmRounded => false,
            Self::SelfRounded => true,
        }
    }
}

// `dwmapi` is reached through a raw extern because neither `windows` nor
// `windows-sys` enables the DWM module, and this is the one call tty7 makes
// into it. It lives behind `not(test)` as a whole: a test window is not backed
// by a real platform window, so there is no handle to hand DWM.
#[cfg(not(test))]
mod dwm {
    use gpui::Window;

    /// `DWMWA_WINDOW_CORNER_PREFERENCE` and its `DWMWCP_ROUND` value.
    const WINDOW_CORNER_PREFERENCE: u32 = 33;
    const ROUND: u32 = 2;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut core::ffi::c_void,
            attribute: u32,
            value: *const core::ffi::c_void,
            size: u32,
        ) -> i32;
    }

    /// Hand the shape to DWM. Failing is not fatal: the window is already
    /// square and opaque, which is the shape Windows 10 gets anyway.
    pub(super) fn round_window_corners(window: &mut Window) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            log::warn!("agent ask card has no window handle to round");
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let result = unsafe {
            DwmSetWindowAttribute(
                handle.hwnd.get() as _,
                WINDOW_CORNER_PREFERENCE,
                &ROUND as *const u32 as *const core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            )
        };
        if result < 0 {
            log::warn!("agent ask card could not ask DWM for rounded corners: {result:#x}");
        }
    }
}

/// Test windows are not backed by a real platform window, so the shape stays
/// whatever the card paints itself.
#[cfg(test)]
fn apply_shape(_shape: CardShape, _window: &mut Window) {}

#[cfg(not(test))]
fn apply_shape(shape: CardShape, window: &mut Window) {
    if shape == CardShape::DwmRounded {
        dwm::round_window_corners(window);
    }
}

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
            let is_gate = matches!(&notification.kind, Kind::AgentAsk { gate: Some(_), .. });
            if is_gate || at.elapsed() < LIFETIME {
                cx.update(|cx| open(notification, cx));
            }
        }
    })
    .detach();
    observe_owner_close(cx);
    crate::ui::emma_gate::observe_owner_close(cx);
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
        gate,
    } = notification.kind
    else {
        return;
    };
    let display = display_for_owner(owner, cx);
    let Some(display) = display else { return };
    if let Some(gate) = gate {
        // A parsed gate never falls back to the transient card: if its private
        // request is already gone the gate is stale, and a `TTY7_GATE_V1` body
        // would be worse than none. The bridge turns the silence into a cancel.
        let _ = crate::ui::emma_gate::open(gate, owner, display.as_ref(), notification.pane, cx);
        return;
    }
    // The window is the card: there is no margin for a shadow to live in, and
    // nothing outside the card for the desktop to show through.
    let card = card_bounds(display.visible_bounds());
    let shape = card_shape(crate::ui::theme::windows_build_number());
    // Latest admitted question replaces the old card. Each timer owns only its
    // own handle, so an older timeout cannot close the replacement.
    if let Some(previous) = cx.global_mut::<ActiveCard>().0.take() {
        let _ = previous.update(cx, |_, window, _| window.remove_window());
    }
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(card)),
            titlebar: None,
            focus: false,
            non_activating: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id: Some(display.id()),
            window_background: shape.background(),
            ..Default::default()
        },
        |window, cx| {
            apply_shape(shape, window);
            cx.new(|_| Card {
                owner,
                pane: notification.pane,
                agent,
                body: single_line(&notification.body),
                context: single_line(&context),
                shape,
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
    shape: CardShape,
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
        let shape = self.shape;
        div().size_full().font_family("Segoe UI").child(
            div()
                .id("agent-ask-card")
                .role(gpui::Role::Button)
                .aria_label(format!(
                    "{}: {} — {}. Open source pane / 返回来源会话",
                    self.agent, self.body, self.context
                ))
                .size_full()
                .rounded(px(shape.radius()))
                .bg(rgb(0xffffff))
                .when(shape.paints_hairline(), |card| {
                    card.border_1().border_color(rgb(0xd6d6d6))
                })
                .cursor_pointer()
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
                gate: None,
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
    fn windows_11_hands_the_shape_to_dwm_and_10_paints_its_own() {
        assert_eq!(card_shape(19_044), CardShape::SelfRounded);
        assert_eq!(card_shape(21_999), CardShape::SelfRounded);
        assert_eq!(card_shape(22_000), CardShape::DwmRounded);
        assert_eq!(card_shape(22_621), CardShape::DwmRounded);
    }

    #[test]
    fn only_the_self_painted_card_draws_its_edge() {
        // The 68px see-through ring is gone either way. Windows 11's shape is
        // clipped out of an opaque surface, so only the notches DWM cuts are
        // left; Windows 10's card paints its own, larger, corners and the
        // hairline that goes with them.
        assert_eq!(
            CardShape::DwmRounded.background(),
            WindowBackgroundAppearance::Opaque
        );
        assert_eq!(CardShape::DwmRounded.radius(), 0.);
        assert!(!CardShape::DwmRounded.paints_hairline());
        assert_eq!(
            CardShape::SelfRounded.background(),
            WindowBackgroundAppearance::Transparent
        );
        assert_eq!(CardShape::SelfRounded.radius(), CORNER_RADIUS);
        assert!(CardShape::SelfRounded.paints_hairline());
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
