//! The look of the settings window, in one place.
//!
//! Every page is built from the same small set of parts — a nav column, a page
//! title, a group label and a row — so the measurements and the derived fills
//! they paint with live here instead of being repeated per page. Nothing in
//! this module knows about a specific setting.

use gpui::{
    AnimationExt as _, AnyElement, App, Div, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Rgba, Stateful, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px, rgb,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::ui::presets;

/// Width of the navigation column at rest. Narrow windows keep the smaller
/// floor in `settings.rs`; this is what a full-size window opens with.
pub(crate) const NAV_WIDTH: f32 = 240.;
/// A settings page never gets wider than this, however wide the window is.
pub(crate) const CONTENT_MAX: f32 = 672.;
/// Padding between the page edge and its content, both sides.
pub(crate) const PAGE_PAD_X: f32 = 26.;
/// Inset of a row's content from its own card edge.
pub(crate) const ROW_PAD_X: f32 = 16.;
pub(crate) const ROW_MIN_H: f32 = 50.;
/// Vertical air between two rows.
pub(crate) const CARD_RADIUS: f32 = 12.;
/// The gap between two cards that meet directly, with no label between them.
pub(crate) const CARD_SPACING: f32 = 12.;
/// Air above a group label and between it and the first row under it.
pub(crate) const GROUP_PAD_TOP: f32 = 24.;
pub(crate) const GROUP_PAD_BOTTOM: f32 = 8.;
pub(crate) const NAV_ITEM_H: f32 = 34.;
pub(crate) const NAV_ITEM_RADIUS: f32 = 9.;
/// The colour tile in front of a nav item.
pub(crate) const NAV_TILE: f32 = 24.;
pub(crate) const NAV_TILE_RADIUS: f32 = 6.5;

/// Type sizes. The settings window runs a step below the workspace: a row
/// label is body text, its description a caption, and neither competes with
/// the page title.
pub(crate) const TITLE_SIZE: f32 = 20.;
pub(crate) const PAGE_TITLE_SIZE: f32 = 22.;
pub(crate) const ROW_LABEL_SIZE: f32 = 13.5;
pub(crate) const ROW_DESC_SIZE: f32 = 12.;
pub(crate) const GROUP_LABEL_SIZE: f32 = 13.5;
pub(crate) const NAV_LABEL_SIZE: f32 = 13.5;
pub(crate) const NAV_COUNT_SIZE: f32 = 11.;
pub(crate) const CHIP_SIZE: f32 = 12.;
/// The gap between a row's label column and its control.
pub(crate) const ROW_GAP: f32 = 20.;
/// A description stops at a comfortable measure instead of running the width
/// of the card.
pub(crate) const ROW_DESC_MAX_W: f32 = 430.;

/// The fills the settings chrome paints with, derived from the active theme so
/// that a preset switch moves the whole window at once.
pub(crate) struct Chrome {
    /// The nav column — a step away from the page behind it.
    pub(crate) nav: Rgba,
    /// The page a section is drawn on.
    pub(crate) page: Rgba,
    /// A row's grouped card: soft light gray in light themes (`~#f4f4f6` on
    /// white) and subtly raised in dark themes.
    pub(crate) card: Rgba,
    /// Elevated surface for controls (dropdowns, steppers, quiet buttons)
    /// sitting inside a card or on the page header.
    pub(crate) control: Rgba,
    pub(crate) control_hover: Rgba,
    pub(crate) control_edge: Rgba,
    /// Description ink calibrated to stay >= 4.5:1 legible inside `card`.
    pub(crate) desc: Rgba,
    /// A well *inside* a card (segmented control groove, the search field).
    pub(crate) well: Rgba,
    pub(crate) nav_hover: Rgba,
    pub(crate) nav_active: Rgba,
    /// The hover behind a row inside a card.
    pub(crate) hover: Rgba,
    /// The one-pixel edge that defines a grouped card.
    pub(crate) card_edge: Rgba,
    /// The raised cell of a segmented control.
    pub(crate) seg_on: Rgba,
    /// The groove a switch and a slider run in.
    pub(crate) track: Rgba,
    pub(crate) hair: Hsla,
}

fn rgba_to_u32(color: Rgba) -> u32 {
    ((color.r * 255.).round().clamp(0., 255.) as u32) << 16
        | ((color.g * 255.).round().clamp(0., 255.) as u32) << 8
        | ((color.b * 255.).round().clamp(0., 255.) as u32)
}

pub(crate) fn chrome(cx: &App) -> Chrome {
    let theme = cx.theme();
    let surfaces = cx.global::<presets::Surfaces>();
    let base = surfaces.window.base;
    let nav = surfaces.sidebar.base;
    let dark = is_dark(base);
    let card = match dark {
        true => presets::mix(base, 0xffffff, 0.065),
        // Light themes use a soft tinted fill inside each rounded group box
        // derived from the active theme's own canvas.
        false => presets::mix(base, 0x000000, 0.038),
    };
    let control = match dark {
        true => presets::mix(card, 0xffffff, 0.08),
        false => presets::mix(base, 0xffffff, 0.96),
    };
    let muted_rgb = rgba_to_u32(theme.muted_foreground.into());
    let desc = presets::legible_ink(card, muted_rgb, 4.5);
    Chrome {
        nav: rgb(nav),
        page: rgb(base),
        card: rgb(card),
        control: rgb(control),
        control_hover: match dark {
            true => rgb(presets::mix(control, 0xffffff, 0.06)),
            false => rgb(presets::mix(control, 0x000000, 0.02)),
        },
        control_edge: match dark {
            true => rgb(presets::mix(card, 0xffffff, 0.13)),
            false => rgb(presets::mix(base, 0x000000, 0.14)),
        },
        desc: rgb(desc),
        well: match dark {
            true => rgb(presets::mix(nav, 0xffffff, 0.08)),
            false => rgb(presets::mix(card, 0x000000, 0.055)),
        },
        nav_hover: match dark {
            true => rgb(presets::mix(nav, 0xffffff, 0.06)),
            false => rgb(presets::mix(nav, 0x000000, 0.05)),
        },
        nav_active: match dark {
            true => rgb(presets::mix(nav, 0xffffff, 0.14)),
            false => rgb(presets::mix(nav, 0x000000, 0.09)),
        },
        hover: match dark {
            true => rgb(presets::mix(card, 0xffffff, 0.04)),
            false => rgb(presets::mix(card, 0x000000, 0.028)),
        },
        card_edge: match dark {
            true => rgb(presets::mix(card, 0xffffff, 0.075)),
            false => rgb(presets::mix(base, 0x000000, 0.085)),
        },
        seg_on: match dark {
            true => rgb(presets::mix(card, 0xffffff, 0.18)),
            false => rgb(presets::mix(base, 0xffffff, 0.98)),
        },
        track: match dark {
            true => rgb(presets::mix(card, 0xffffff, 0.16)),
            false => rgb(presets::mix(card, 0x000000, 0.15)),
        },
        hair: theme.border,
    }
}

/// One row as it arrives at a [`Page`]. A row joins the card being built; the
/// card closes and paints itself as soon as something else arrives, which is
/// what gives a run of rows the single surface of an inset-grouped list.
pub(crate) struct SettingsRow(pub Stateful<Div>);

impl IntoElement for SettingsRow {
    type Element = <Stateful<Div> as IntoElement>::Element;

    fn into_element(self) -> Self::Element {
        self.0.into_element()
    }
}

/// What a [`Page`] will take as a child.
pub(crate) trait PageChild {
    fn push_onto(self, page: &mut Page);
}

/// `Div` is not `Copy`, so appending to a borrowed root swaps a fresh one in.
fn append(root: &mut Div, child: impl IntoElement) {
    let current = std::mem::replace(root, v_flex());
    *root = current.child(child);
}

impl PageChild for SettingsRow {
    fn push_onto(self, page: &mut Page) {
        page.rows.push(self.0.into_any_element());
    }
}

impl PageChild for Div {
    fn push_onto(self, page: &mut Page) {
        page.push_block(self);
    }
}

impl PageChild for Stateful<Div> {
    fn push_onto(self, page: &mut Page) {
        page.push_block(self);
    }
}

/// A row that carries its own context menu is still a row: the menu wrapper
/// only decides what a right click opens, not where the row sits.
impl PageChild for gpui_component::menu::ContextMenu<Stateful<Div>> {
    fn push_onto(self, page: &mut Page) {
        page.rows.push(self.into_any_element());
    }
}

impl PageChild for AnyElement {
    fn push_onto(self, page: &mut Page) {
        page.push_block(self);
    }
}

impl PageChild for Page {
    fn push_onto(self, page: &mut Page) {
        page.push_block(self.done());
    }
}

impl IntoElement for Page {
    type Element = <Div as IntoElement>::Element;

    fn into_element(self) -> Self::Element {
        self.done().into_element()
    }
}

/// A settings page: a column of group labels and cards.
///
/// Rows handed to [`Page::child`] are collected and flushed as one card, so a
/// group is written as the rows it holds and nothing has to wrap them.
pub(crate) struct Page {
    root: Div,
    rows: Vec<AnyElement>,
    chrome: Chrome,
    /// Whether the last thing appended was a card, which is the only case that
    /// takes the 12 point gap: a group label brings its own spacing.
    last_was_card: bool,
}

impl Page {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            root: v_flex().w_full(),
            rows: Vec::new(),
            chrome: chrome(cx),
            last_was_card: false,
        }
    }

    /// Close the open card, if there is one, and paint it.
    fn flush(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.rows);
        let mut children: Vec<AnyElement> = Vec::with_capacity(rows.len() * 2);
        for (i, row) in rows.into_iter().enumerate() {
            // The rule between two rows starts at the row's insets, not at the
            // card's edge: the card reads as one surface the rows share.
            if i > 0 {
                children.push(
                    div()
                        .h(px(1.))
                        .mx(px(ROW_PAD_X))
                        .bg(self.chrome.hair)
                        .into_any_element(),
                );
            }
            children.push(row);
        }
        let spaced = self.last_was_card;
        append(
            &mut self.root,
            v_flex()
                .w_full()
                .when(spaced, |card| card.mt(px(CARD_SPACING)))
                .rounded(px(CARD_RADIUS))
                .border_1()
                .border_color(self.chrome.card_edge)
                .bg(self.chrome.card)
                .overflow_hidden()
                .children(children),
        );
        self.last_was_card = true;
    }

    /// Append something that is not a row: the open card closes first, and the
    /// next card starts a group rather than continuing this run.
    fn push_block(&mut self, child: impl IntoElement) {
        self.flush();
        self.last_was_card = false;
        append(&mut self.root, child);
    }

    pub(crate) fn done(mut self) -> Div {
        self.flush();
        self.root
    }

    /// Offset the whole page from whatever precedes it.
    pub(crate) fn mt(mut self, top: gpui::Pixels) -> Self {
        self.root = self.root.mt(top);
        self
    }

    pub(crate) fn child(mut self, child: impl PageChild) -> Self {
        child.push_onto(&mut self);
        self
    }

    pub(crate) fn children<C: PageChild>(mut self, children: impl IntoIterator<Item = C>) -> Self {
        for child in children {
            child.push_onto(&mut self);
        }
        self
    }

    pub(crate) fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        match condition {
            true => f(self),
            false => self,
        }
    }

    pub(crate) fn when_some<T>(self, value: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match value {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

fn is_dark(ink: u32) -> bool {
    let (r, g, b) = (
        (ink >> 16 & 0xff) as f32,
        (ink >> 8 & 0xff) as f32,
        (ink & 0xff) as f32,
    );
    0.2126 * r + 0.7152 * g + 0.0722 * b < 128.
}

// ---- controls -------------------------------------------------------------

/// A switch at the size the settings page draws it: a 40×24 groove with a 20
/// point knob, green when on.
pub(crate) const SEG_H: f32 = 28.;
pub(crate) const SEG_PAD: f32 = 2.;
pub(crate) const SEG_GAP: f32 = 2.;
pub(crate) const SEG_RADIUS: f32 = 9.;
pub(crate) const SEG_CELL_H: f32 = 24.;
pub(crate) const SEG_CELL_PAD: f32 = 10.;
pub(crate) const SEG_CELL_RADIUS: f32 = 7.;
pub(crate) const SEG_FONT_SIZE: f32 = 12.;

pub(crate) const SWITCH_W: f32 = 38.;
pub(crate) const SWITCH_H: f32 = 22.;
const SWITCH_KNOB: f32 = 18.;
const SWITCH_INSET: f32 = 2.;
/// Enabled switch uses Apple-style system blue matching the settings design.
const SWITCH_ON_LIGHT: u32 = 0x007aff;
const SWITCH_ON_DARK: u32 = 0x0a84ff;
const KNOB: u32 = 0xffffff;

/// What a switch last painted, and when it started moving. The knob slides
/// only while a flip is fresh: a value that arrives from somewhere other than
/// a click on this switch — the page opening, "restore defaults", a preset
/// change — paints at rest instead of sliding.
#[derive(Clone, Copy)]
struct SwitchPaint {
    painted: bool,
    since: std::time::Instant,
}

/// `gpui_component`'s switch is 36×20 at its largest size; the settings page
/// draws the 40×24 one from the design, so it paints its own.
pub(crate) struct Switch {
    id: gpui::ElementId,
    checked: bool,
    disabled: bool,
    label: Option<gpui::SharedString>,
    on_click: Option<std::rc::Rc<dyn Fn(&bool, &mut gpui::Window, &mut App)>>,
}

impl Switch {
    pub(crate) fn new(id: impl Into<gpui::ElementId>) -> Self {
        Self {
            id: id.into(),
            checked: false,
            disabled: false,
            label: None,
            on_click: None,
        }
    }

    pub(crate) fn label(mut self, label: impl Into<gpui::SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub(crate) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&bool, &mut gpui::Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(std::rc::Rc::new(handler));
        self
    }
}

pub(crate) fn switch(id: impl Into<gpui::ElementId>) -> Switch {
    Switch::new(id)
}

impl IntoElement for Switch {
    type Element = gpui::Component<Switch>;

    fn into_element(self) -> Self::Element {
        gpui::Component::new(self)
    }
}

impl gpui::RenderOnce for Switch {
    fn render(self, window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let disabled = self.disabled;
        let on_click = self.on_click.clone();
        let track: Rgba = if checked {
            let base = cx.global::<presets::Surfaces>().window.base;
            rgb(if is_dark(base) {
                SWITCH_ON_DARK
            } else {
                SWITCH_ON_LIGHT
            })
        } else {
            chrome(cx).track
        };
        let paint_state = window.use_keyed_state(self.id.clone(), cx, |_, _| SwitchPaint {
            painted: checked,
            since: std::time::Instant::now(),
        });
        // A flip that is older than the slide is not an animation any more: the
        // knob settles where the value says it belongs. Settling here rather
        // than from a timer is what keeps a fast double click from being
        // overwritten by a stale target a fifth of a second later.
        let mut paint = *paint_state.read(cx);
        // The three animation styles share this one clock. Snappy shortens
        // it; Off skips the animation entirely.
        let slide = crate::ui::motion::duration(150);
        if paint.painted != checked && paint.since.elapsed() >= slide {
            paint.painted = checked;
            _ = paint_state.update(cx, |state, _| *state = paint);
        }
        let max_x = SWITCH_W - SWITCH_KNOB - SWITCH_INSET * 2.;
        let knob = div()
            .size(px(SWITCH_KNOB))
            .flex_shrink_0()
            .rounded(px(SWITCH_KNOB / 2.))
            .bg(rgb(KNOB))
            .shadow_md();
        // Reduce Motion: a value that arrives from somewhere other than a
        // click, or an OS that asks for less motion, paints at rest instead of
        // sliding. The state is still recorded so a later click animates from
        // the value that is actually on screen.
        let motion_ok = crate::ui::motion::enabled();
        let knob: AnyElement = if !disabled && motion_ok && paint.painted != checked {
            knob.with_animation(
                gpui::ElementId::NamedInteger("settings-switch-knob".into(), checked as u64),
                gpui::Animation::new(slide),
                move |knob, delta| {
                    let x = if checked {
                        max_x * delta
                    } else {
                        max_x - max_x * delta
                    };
                    knob.left(px(x))
                },
            )
            .into_any_element()
        } else {
            knob.left(px(if checked { max_x } else { 0. }))
                .into_any_element()
        };

        let bar = div()
            .id(self.id.clone())
            .role(gpui::Role::Switch)
            .when_some(self.label, |bar, label| bar.aria_label(label))
            .aria_toggled(if checked {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .w(px(SWITCH_W))
            .h(px(SWITCH_H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .border(px(SWITCH_INSET))
            .border_color(gpui::transparent_black())
            .rounded(px(SWITCH_H / 2.))
            .bg(track)
            .when(disabled, |bar| bar.opacity(0.5))
            .cursor_pointer()
            .child(knob);

        let bar = match on_click.filter(|_| !disabled) {
            Some(on_click) => {
                let paint_state = paint_state.clone();
                let keyboard_click = on_click.clone();
                let keyboard_paint = paint_state.clone();
                let accent = cx.theme().accent;
                bar.focusable()
                    .focus(move |bar| bar.border_color(accent))
                    .on_key_down(move |ev, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "space" | "enter") && !ev.is_held {
                            cx.stop_propagation();
                            keyboard_paint.update(cx, |state, _| {
                                state.painted = checked;
                                state.since = std::time::Instant::now();
                            });
                            keyboard_click(&!checked, window, cx);
                        }
                    })
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        _ = paint_state.update(cx, |state, _| {
                            *state = SwitchPaint {
                                painted: checked,
                                since: std::time::Instant::now(),
                            }
                        });
                        on_click(&!checked, window, cx);
                    })
                    // A switch inside a row that opens a page must not open it:
                    // the press is already stopped, and the release would still
                    // reach the row's click.
                    .on_click(|_, _, cx| cx.stop_propagation())
            }
            None => bar,
        };

        div().child(h_flex().gap_2().items_center().child(bar))
    }
}
