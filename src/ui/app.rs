use gpui::{
    AnimationExt as _, App, Axis, Bounds, Context, Edges, Entity, FillRule, Focusable, Hsla,
    PathBuilder, Pixels, PromptLevel, Size, Subscription, Window, canvas, div, ease_out_quint, img,
    point, prelude::*, px, size,
};
use gpui_component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::select::{SearchableVec, SelectEvent, SelectState};
use gpui_component::slider::{SliderEvent, SliderState};
use gpui_component::{
    ActiveTheme as _, IndexPath, InteractiveElementExt as _, TitleBar, WindowExt as _,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::core::actions::*;
use crate::core::config::{
    Config, CursorMotion as ConfigCursorMotion, CursorStyle as ConfigCursorStyle,
    MouseZoomModifier, NewTabPosition, RightClickBehavior, RightPanelTab, ShellConfig,
    TabBarPosition, WindowBackdrop,
};
use crate::core::group_key::{AutoKey, GroupId};
use crate::core::session::{
    Session, SessionAxis, SessionPane, SessionTab, WorkspaceId, WorkspaceStore,
};
use crate::core::shells::ShellInventory;
use crate::core::ssh_config;
use crate::core::window_state::{WindowGeometry as _, WindowState};
use crate::daemon::protocol::{RemoteContext, ShellSpec, ssh_option_takes_value};
use crate::daemon::spawn::DaemonMismatch;
use crate::terminal::view::{ChildExited, TerminalView};
use crate::ui::forwards::{ForwardFields, added_forward, rule_of};
use crate::ui::host_registry::HostId;
use crate::ui::i18n::{L10nKey, set_locale, t, t_fmt, t_plural};
use crate::ui::palette::{
    ChromeState, Command, CommandGroup, CommandKind, PaletteEvent, PaletteView,
};
use crate::ui::pane::{CloseOutcome, Dir, Pane, PaneSlot};
use crate::ui::pane_focus::PaneFocusMotion;
use crate::ui::presets::Fill;
use crate::ui::scm::ScmIntent;
use crate::ui::settings::{Recording, SettingsSection, SettingsState, ThemeEditor};
use crate::ui::theme::{apply_theme, set_menus};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppearanceMode {
    Light,
    Dark,
    System,
}

impl AppearanceMode {
    pub(crate) fn current(cx: &App) -> Self {
        let config = cx.global::<Config>();
        if config.theme_follow_system {
            Self::System
        } else if crate::ui::presets::by_id(cx, &config.theme_preset).dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// What to start in a pane that is about to be opened.
pub(crate) enum SpawnAs {
    /// A local shell; `None` is whatever the default one is.
    Shell(Option<ShellSpec>),
    Ssh(Box<crate::daemon::protocol::NativeSshSpec>),
}

/// Where a row taken out of the new-tab menu lands.
///
/// Windows Terminal's rule, and the reason this is a parameter rather than two
/// menus: the same list of shells and hosts serves both, and ⌥ at click time
/// picks between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnWhere {
    NewTab,
    /// Beside the pane in front of the user, on [`Axis::Horizontal`] — the
    /// side `SplitRight` already puts a pane on. Deliberately not Windows
    /// Terminal's aspect-ratio guess: a split that lands somewhere different
    /// depending on the shape of the pane cannot be aimed.
    Split,
}

impl SpawnWhere {
    /// Read off the live keyboard state at click time. The menu hands its
    /// handler a synthetic click with no modifiers on it, so there is nowhere
    /// else the ⌥ the user is holding can be found.
    pub(crate) fn from_modifiers(mods: gpui::Modifiers) -> Self {
        if mods.alt {
            SpawnWhere::Split
        } else {
            SpawnWhere::NewTab
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThemeEdit {
    Background,
    Foreground,
    Accent,
    Cursor,
    Selection,
    Ansi(usize),
}

/// The 16 ANSI slots in the order a terminal numbers them: 0-7, then their
/// bright twins. A theme author needs to know that slot 9 is what `\e[91m`
/// paints — "Color 9" does not say that, and "Bright red" does.
const ANSI_COLOR_LABELS: [L10nKey; 16] = [
    L10nKey::AppThemeAnsiBlack,
    L10nKey::AppThemeAnsiRed,
    L10nKey::AppThemeAnsiGreen,
    L10nKey::AppThemeAnsiYellow,
    L10nKey::AppThemeAnsiBlue,
    L10nKey::AppThemeAnsiMagenta,
    L10nKey::AppThemeAnsiCyan,
    L10nKey::AppThemeAnsiWhite,
    L10nKey::AppThemeAnsiBrightBlack,
    L10nKey::AppThemeAnsiBrightRed,
    L10nKey::AppThemeAnsiBrightGreen,
    L10nKey::AppThemeAnsiBrightYellow,
    L10nKey::AppThemeAnsiBrightBlue,
    L10nKey::AppThemeAnsiBrightMagenta,
    L10nKey::AppThemeAnsiBrightCyan,
    L10nKey::AppThemeAnsiBrightWhite,
];

/// Looked up at render time, never stored: the editor outlives a language
/// change, and a label cached when it opened would stay in the old language.
pub(crate) fn theme_edit_label(edit: ThemeEdit) -> &'static str {
    t(match edit {
        ThemeEdit::Background => L10nKey::AppThemeColorBackground,
        ThemeEdit::Foreground => L10nKey::AppThemeColorForeground,
        ThemeEdit::Accent => L10nKey::AppThemeColorAccent,
        ThemeEdit::Cursor => L10nKey::AppThemeColorCursor,
        ThemeEdit::Selection => L10nKey::AppThemeColorSelection,
        ThemeEdit::Ansi(i) => ANSI_COLOR_LABELS[i.min(15)],
    })
}

fn hsla_to_u32(color: gpui::Hsla) -> u32 {
    let rgba: gpui::Rgba = color.into();
    let to = |f: f32| (f.clamp(0.0, 1.0) * 255.0).round() as u32;
    (to(rgba.r) << 16) | (to(rgba.g) << 8) | to(rgba.b)
}

// The steppers clamp to the same range `sanitize` allows, defined in
// tty7-core next to the validation: a local, narrower pair used to push a
// config-legal value the wrong way — `font_size: 50` shrank to 48 on "+",
// and the result was written back to the file (#550).
pub(crate) use crate::core::config::{
    FONT_SIZE_MAX, FONT_SIZE_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN,
};

pub(crate) const FONT_SIZE_STEP: f32 = 1.0;

pub(crate) const UI_FONT_SIZE_STEP: f32 = 1.0;

pub(crate) const LINE_HEIGHT_STEP: f32 = 0.05;

const MAX_CLOSED_TABS: usize = 20;

const RESIZE_STEP: f32 = 0.05;

pub(crate) const RECORD_COMMIT_DELAY_MS: u64 = 650;

/// The narrowest the terminal column may be squeezed to by the panels beside
/// it: roughly forty columns at the default font, which is a prompt with room
/// to read what it printed.
pub(crate) const TERMINAL_MIN_W: f32 = 360.;

/// Half the period of the home page's cursor, near enough the terminal's own
/// 530ms that the two do not read as different clocks.
pub(crate) const HOME_CURSOR_BLINK_MS: u64 = 600;

/// How wide one side panel may grow, given the floor under the terminal and the
/// floor under the *other* panel.
///
/// Each panel used to cap itself at half the window and know nothing about the
/// other, so the two of them could take the whole of it between them — two
/// halves leave nothing. On a 720-point window with both open the terminal was
/// left about 260 points, twenty-odd columns of the one pane the window exists
/// to show, and dragging either panel wider took the difference out of it.
/// Reserving the terminal's floor and the other panel's floor first means the
/// pane the user came for is spoken for before either panel is, and the cap
/// that comes out of it bounds the drag and the layout alike — so a panel
/// dragged to its limit stays where it was dropped instead of springing back.
///
/// The half-window cap stays, and this takes whichever of the two binds harder.
/// It is the one that binds on a wide window, where the reservation alone would
/// have *raised* the ceiling — on a 1440-point window it works out to 864, so
/// dropping it would have let a panel grow past where it could before under
/// cover of a change that is only meant to take width away from panels.
///
/// `others_floor` is the sum of the floors under every *other* column that is
/// open — the panel opposite, and the document column when a file or a diff is
/// docked. It is zero for each of them that is closed, which is why this takes
/// floors rather than reading them: only the caller knows what is up.
pub(crate) fn side_panel_max(viewport: f32, own_floor: f32, others_floor: f32) -> f32 {
    (viewport - TERMINAL_MIN_W - others_floor)
        .min(viewport * SIDE_PANEL_MAX_RATIO)
        .max(own_floor)
}

/// The half of the window neither panel may grow past on its own.
const SIDE_PANEL_MAX_RATIO: f32 = 0.5;

/// The narrowest a docked document column may be squeezed to: the header, a
/// readable run of about thirty columns, and the status bar under them. Below
/// this a file is a ribbon of hyphenated fragments and the column is worth
/// less than the terminal width it costs.
pub(crate) const DOCUMENT_MIN_W: f32 = 280.;

/// How wide the docked document column is, given the width the terminal and the
/// document share — the window less the sidebar and the right panel — and the
/// share of it the user asked for.
///
/// `None` is the narrow-window answer: there is no way to give both the
/// terminal and a document a width worth reading, so the caller falls back to
/// filling the workspace for this frame. That fallback is *derived*, never
/// stored — widening the window docks again on the next frame, and the user's
/// saved `document_layout` is untouched throughout.
///
/// The named two-thirds deliberately runs past the half-window cap the side
/// panels obey. That cap is there so neither *panel* can dominate a wide
/// display; the document is the thing the user is reading, and an increment
/// that silently became a half on every window wider than about 720 points of
/// body would be a lie. The terminal's floor still binds.
pub(crate) fn document_column_px(body: f32, ratio: f32) -> Option<f32> {
    if !body.is_finite() || body < TERMINAL_MIN_W + DOCUMENT_MIN_W {
        return None;
    }
    let ratio = if ratio.is_finite() { ratio } else { 0.5 };
    Some((body * ratio).clamp(DOCUMENT_MIN_W, body - TERMINAL_MIN_W))
}

pub(crate) const TITLE_BAR_HEIGHT: f32 = 44.;

/// macOS keeps the component title bar's bottom pixel for traffic-light alignment.
pub(crate) const TITLE_BAR_BORDER: f32 = if cfg!(target_os = "macos") { 1. } else { 0. };

/// The line the traffic lights and every [`title_strip_row`]'s contents sit
/// on, from the top of the window's content.
///
/// The lights hang from a point, not a centre, so macOS gives this back through
/// `theme::traffic_light_position` less half the system button's height.
pub(crate) const TITLE_STRIP_CENTRE: f32 = (TITLE_BAR_HEIGHT - TITLE_BAR_BORDER) / 2.;

pub(crate) fn title_strip_centre() -> gpui::Pixels {
    gpui::px(TITLE_STRIP_CENTRE)
}

/// Split the title bar's bottom edge between the rule a row draws and the
/// padding that stands in for the part of it the rule does not reach.
fn title_strip_rule_and_pad(rule: gpui::Pixels) -> (gpui::Pixels, gpui::Pixels) {
    let border = rule.min(gpui::px(TITLE_BAR_BORDER));
    (border, gpui::px(TITLE_BAR_BORDER - border.as_f32()))
}

/// The centre of the box a row built by [`title_strip_row`] gives its contents:
/// the bar's height, less whatever its bottom edge spends on rule and padding.
#[cfg(test)]
fn title_strip_content_centre(rule: gpui::Pixels) -> gpui::Pixels {
    let (border, pad) = title_strip_rule_and_pad(rule);
    gpui::px((TITLE_BAR_HEIGHT - border.as_f32() - pad.as_f32()) / 2.)
}

/// Give a row the title bar's geometry: its height, its vertical centring, and
/// a bottom edge that leaves the content box the height
/// [`title_strip_centre`] assumes.
///
/// A method rather than a function, because a row's own chain — its insets, its
/// tiles, its drag band — is what the file is about, and this is one more link in
/// it. Calling it mid-chain keeps the row readable instead of burying it in an
/// argument.
///
/// `rule` is the border the row wants. A row standing in for the title bar with
/// no visible rule passes [`TITLE_BAR_BORDER`] in a transparent ink, so the point
/// is spent on the box and not on the paint. A row that draws its own thinner
/// hairline keeps that hairline — it stays flush with the box's bottom edge
/// either way — and makes up the difference as padding, which is what keeps its
/// tiles on the same line as the lights over them.
pub(crate) trait TitleStripRow: Sized {
    fn title_strip_row(self, rule: gpui::Pixels, ink: gpui::Hsla) -> Self;
}

impl<R: gpui::Styled> TitleStripRow for R {
    fn title_strip_row(self, rule: gpui::Pixels, ink: gpui::Hsla) -> Self {
        let (border, pad) = title_strip_rule_and_pad(rule);
        self.h(gpui::px(TITLE_BAR_HEIGHT))
            .items_center()
            .border_b(border)
            .border_color(ink)
            .pb(pad)
    }
}

/// Work to run against the settings window once it has been built.
type SettingsFollowUp = Box<dyn FnOnce(&mut Tty7App, &mut Window, &mut Context<Tty7App>)>;

pub(crate) const TILE_SIZE: f32 = 28.;
pub(crate) const TILE_GLYPH: f32 = 15.;
/// A tile that sits in a body row rather than in chrome: the box shrinks to
/// the minimum hit target, but the glyph keeps the chrome size. An 11px glyph
/// here read as a disabled ornament next to 14px text, and put a second,
/// smaller folder in the same column as the panel's folder tab.
pub(crate) const TILE_SIZE_SM: f32 = 24.;
pub(crate) const TILE_GLYPH_SM: f32 = TILE_GLYPH;

/// The tile that lives *inside* a list row rather than beside one, for the
/// buttons a row reveals on hover.
///
/// A box below [`TILE_SIZE_SM`] because of width: three `TILE_SIZE_SM` squares
/// would eat 72 of the 236px a file name has to live in, where three of these
/// eat 54.
pub(crate) const TILE_SIZE_XS: f32 = 18.;
pub(crate) const TILE_GLYPH_XS: f32 = 11.;

/// Line-only controls share the toolbar icon size.
pub(crate) const TILE_GLYPH_LINE: f32 = 16.;

pub(crate) const TILE_PAD: f32 = (TILE_SIZE - TILE_GLYPH) / 2.;
pub(crate) const TILE_PAD_SM: f32 = (TILE_SIZE_SM - TILE_GLYPH_SM) / 2.;

const DOCS_URL: &str = "https://github.com/l0ng-ai/tty7#readme";
const DISCORD_URL: &str = "https://discord.gg/s3dethqz2V";
const ISSUES_URL: &str = "https://github.com/l0ng-ai/tty7/issues/new";

pub(crate) const CONTENT_INSET: f32 = 12.;

const TILE_EDGE_GAP: f32 = 5.;

pub(crate) fn tile_trailing_inset() -> f32 {
    (CONTENT_INSET - TILE_PAD).max(TILE_EDGE_GAP)
}

pub(crate) fn tile_trailing_inset_sm() -> f32 {
    (CONTENT_INSET - TILE_PAD_SM).max(TILE_EDGE_GAP)
}

pub(crate) const TITLE_BAR_LEAD: f32 = if cfg!(target_os = "macos") { 80. } else { 12. };

pub(crate) const WINDOW_CONTROLS_W: f32 = if cfg!(target_os = "macos") {
    0.
} else {
    3. * TILE_SIZE + 4.
};

pub(crate) fn title_bar_hug_offset() -> f32 {
    if cfg!(target_os = "macos") {
        0.
    } else {
        tile_trailing_inset() - TITLE_BAR_LEAD
    }
}

/// The bounds to remember for reopening this window at the same place.
///
/// Under client-side decorations the window's *outer* rectangle is the whole
/// surface, shadow included, and both Linux backends put the shadow back on
/// their own once the window is up: Wayland's first sized configure adds the
/// inset to whatever geometry was asked for (`compute_outer_size`), and on X11
/// the inset travels as `_GTK_FRAME_EXTENTS`, which a window manager only
/// advertises — and gpui only turns CSD on for — when it honours those extents
/// by keeping the *visible* frame put. Save the outer rectangle either way and
/// it comes back twice the shadow larger every launch; that is the bug Zed
/// fixed in ca9cee85e1 ("linux: Fix non-maximized Zed windows growing larger
/// across sessions", #22301), whose own measurements were taken on X11.
///
/// So save the inner rectangle, exactly as Zed does, on every platform. It is
/// the visible frame, which is what the backends re-inflate back to, and it
/// costs nothing elsewhere: `inner_window_bounds` defaults to `window_bounds`
/// on the `PlatformWindow` trait, and neither the macOS nor the Windows backend
/// nor gpui's `TestWindow` overrides it. On X11 without a compositor the same
/// holds for a different reason — `window_decorations()` answers `Server`, the
/// window border never calls `set_client_inset`, and the insets stay zero.
fn window_bounds_to_remember(window: &Window) -> Bounds<Pixels> {
    window.inner_window_bounds().get_bounds()
}

/// The band the tab strip claims for a drop, in the window's outer coordinates.
///
/// The strip is the top of the *content*, and under client-side decorations the
/// content sits inside the frame padding while `viewport` still measures the
/// whole surface, shadow included — so the band starts at the padding and stops
/// at the far edge of the frame, one padding in from each side. Anything else
/// leaves the outermost chips outside the zone that is supposed to contain
/// them. `window_paddings` answers `Edges::all(0)` under server-side
/// decorations, which is every platform but Linux CSD, so off Linux this stays
/// the full-width rectangle from the window's corner it has always been.
fn strip_band(viewport: Size<Pixels>, pad: Edges<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: point(pad.left, pad.top),
        size: size(
            (viewport.width - pad.left - pad.right).max(px(0.)),
            px(TITLE_BAR_HEIGHT),
        ),
    }
}

pub(crate) const WINDOW_MARK_SIZE: f32 = 20.;

/// A transparent sheet that answers one question: is the pointer inside the
/// box it covers. Lay it over a region as that region's *last* child and read
/// the flag to reveal chrome only while the pointer is there.
pub(crate) fn hover_sheet(id: &'static str, flag: &Rc<Cell<bool>>) -> gpui::Stateful<gpui::Div> {
    use gpui::{InteractiveElement as _, StatefulInteractiveElement as _};
    let flag = flag.clone();
    gpui::div()
        .id(id)
        .absolute()
        .inset_0()
        .on_hover(move |over, window, _cx| {
            if flag.get() != *over {
                flag.set(*over);
                window.refresh();
            }
        })
}

/// Whether a group of title-bar tiles paints this frame: always, unless
/// `auto_hide_titlebar_buttons` is on, and then only while the pointer is over
/// the bar the group sits in.
pub(crate) fn titlebar_chrome_shown(auto_hide: bool, pointer_over_bar: bool) -> bool {
    !auto_hide || pointer_over_bar
}

/// Take the paint off a chrome tile that [`titlebar_chrome_shown`] says is
/// resting, and nothing else.
///
/// Opacity, not `invisible()`: a hidden element's whole paint pass is skipped,
/// and that is where its click handler and tooltip are registered.
pub(crate) fn resting_chrome<E: gpui::Styled>(tile: E, shown: bool) -> E {
    match shown {
        true => tile,
        false => tile.opacity(0.),
    }
}

pub(crate) fn title_bar_drag(
    row: gpui::Stateful<gpui::Div>,
    key: &'static str,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::Stateful<gpui::Div> {
    window_move_gesture(row, key, window, cx).on_double_click(|_, window, _| {
        if cfg!(target_os = "linux") {
            window.zoom_window();
        } else {
            window.titlebar_double_click();
        }
    })
}

pub(crate) struct WindowMoveArm {
    should_move: bool,
}

pub(crate) fn window_move_gesture<K: Into<gpui::ElementId>>(
    row: gpui::Stateful<gpui::Div>,
    key: K,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let arm = window.use_keyed_state(key, cx, |_, _| WindowMoveArm { should_move: false });
    row.window_control_area(gpui::WindowControlArea::Drag)
        .on_mouse_down(
            gpui::MouseButton::Left,
            window.listener_for(&arm, |arm, _: &gpui::MouseDownEvent, _, _| {
                arm.should_move = true;
            }),
        )
        .on_mouse_down_out(
            window.listener_for(&arm, |arm, _: &gpui::MouseDownEvent, _, _| {
                arm.should_move = false;
            }),
        )
        .on_mouse_up(
            gpui::MouseButton::Left,
            window.listener_for(&arm, |arm, _: &gpui::MouseUpEvent, _, _| {
                arm.should_move = false;
            }),
        )
        .on_mouse_up_out(
            gpui::MouseButton::Left,
            window.listener_for(&arm, |arm, _: &gpui::MouseUpEvent, _, _| {
                arm.should_move = false;
            }),
        )
        .on_mouse_move(
            window.listener_for(&arm, |arm, _: &gpui::MouseMoveEvent, window, _| {
                if arm.should_move {
                    arm.should_move = false;
                    window.start_window_move();
                }
            }),
        )
}

pub(crate) fn window_mark() -> Option<impl IntoElement> {
    window_mark_sized(WINDOW_MARK_SIZE)
}

pub(crate) fn window_mark_sized(size: f32) -> Option<impl IntoElement> {
    if cfg!(target_os = "macos") {
        return None;
    }
    static LOGO: std::sync::OnceLock<Arc<gpui::Image>> = std::sync::OnceLock::new();
    let logo = LOGO
        .get_or_init(|| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                include_bytes!("../../assets/logo@256.png").to_vec(),
            ))
        })
        .clone();
    Some(img(logo).size(px(size)).flex_shrink_0())
}

pub struct Tab {
    pub pane: Pane,
    pub name: Option<String>,
    last_focused: Option<gpui::EntityId>,
    /// The pane zoomed in this tab, stashed here by `activate` while another
    /// tab is on screen — zoom is a tab's view state, not the window's, so
    /// looking at another tab and coming back must not lose it (#599). `None`
    /// while the tab is active: then the zoom lives in `Tty7App::maximized`.
    pub(crate) zoomed: Option<Entity<TerminalView>>,
    pub(crate) diff_overlay: Option<crate::ui::diff_overlay::DiffOverlayState>,
    pub(crate) code: Option<Box<crate::ui::code_editor::TabCode>>,
    /// The pinned sidebar group this tab was put in, by id, or `None` to
    /// leave it to auto grouping. A `Cell` because the sidebar files a tab
    /// that walks into a pinned folder while it is working out where to draw
    /// it, which it does from `&self`.
    pub(crate) group: std::cell::Cell<Option<crate::core::group_key::GroupId>>,
    /// The auto group this tab last resolved to. Stored nowhere — an auto
    /// group is derived — but remembered here so a tab whose repo probe is
    /// still in flight stays where it was instead of bouncing through
    /// Ungrouped for the frames the probe takes.
    pub(crate) auto_group: std::cell::RefCell<Option<crate::core::group_key::AutoKey>>,
    /// Which pinned folder this tab was last seen inside, so it joins one only
    /// on the way *in* — see [`crate::core::group_key::EntryWatch`].
    pub(crate) folder_watch: std::cell::Cell<crate::core::group_key::EntryWatch>,
    pub(crate) overlay_top: OverlayTop,
    /// Whether this tab's document fills the workspace or docks beside the
    /// terminal, once the tab has been told. `None` follows `document_layout`
    /// in the config, which is the default a fresh tab starts from and the
    /// last explicit choice anyone made.
    ///
    /// Per tab rather than per window because what you are doing differs per
    /// tab: reading a long file in one while an agent works in another wants
    /// the whole window here and half of it there, and a global switch made
    /// each of those flip the other.
    pub(crate) document_layout: Option<crate::core::config::DocumentLayout>,
    pub(crate) tree_id: std::cell::Cell<tty7_core::core::machine::TabId>,
    /// Where a directional focus move started, keyed by the pane it landed on
    /// and the direction that undoes it, so reversing a move comes back here
    /// instead of wherever geometry ranks first (#738). Per tab because the
    /// panes are.
    ///
    /// Keyed by pane and not by direction alone: one slot per direction is
    /// overwritten by the next move the same way, so a walk of two steps left
    /// and two back right ends somewhere other than it started — the very drift
    /// this is here to stop. A pane remembering its own way in retraces the
    /// whole walk.
    ///
    /// A recorded pane only ever breaks a tie between the panes already next to
    /// the one focus is leaving, so an entry left over from an older layout — or
    /// from before a click moved focus somewhere else entirely — can at worst
    /// pick a different neighbour, never a distant one. Entries naming a pane
    /// the tab no longer holds are dropped as the next one is written, so a
    /// closed pane leaves nothing behind either.
    focus_origin: std::collections::HashMap<(gpui::EntityId, Dir), gpui::EntityId>,
    /// The subagent run viewer opened from the sidebar's AGENTS section
    /// (`subagent_view.rs`). Transient like `code`/`diff_overlay`: it is not
    /// persisted and does not follow tab switches.
    pub(crate) subagent_view: Option<crate::ui::subagent_view::SubagentViewState>,
    /// When this tab is the real terminal auto-opened for a subagent run, the
    /// pane that delegated it — `(parent tab's [`Tab::born`], parent pane
    /// entity)` — and the run id. Such a tab is hidden from the flat sidebar
    /// rows and the tab strip and is drawn as a sub-row under its parent
    /// instead. `None` for an ordinary session tab. Transient like
    /// `subagent_view`: never persisted, so a restart leaves no orphan tabs.
    ///
    /// The tab is named by `born`, not `tree_id`: `tree_sync`'s
    /// `adopt_tab_ids` may rewrite a tab's `tree_id`, and a child pointing at
    /// the old id would go permanently invisible. The pane is named too
    /// because one split tab can hold two agents, each with its own snapshot;
    /// matching on the tab alone would let one pane's runs close the other's.
    pub(crate) subagent_of: Option<(SubagentParent, String)>,
    /// Fixed when the tab is built and never written again: the chip's entry
    /// animation is keyed by it. `tree_id` cannot serve — sync adopts the
    /// tree's id under a tab that is already on screen, and the chip would
    /// slide in again as if it had just been opened.
    pub(crate) born: u64,
    /// Set while the tab is asleep (#762): its panes were stopped and `pane`
    /// is `Pane::Empty`. What is kept instead is what it takes to bring them
    /// back — see [`Asleep`].
    pub(crate) asleep: Option<Asleep>,
}

/// A sleeping tab: nothing of it runs, and everything a wake needs is here.
///
/// `layout` is the tab as the restore path reads a tab — pane ids, cwds,
/// shells, agent sessions — so waking is that restore, run on one tab: each
/// pane's id asks the daemon for the screen it stored when the pane was
/// stopped, and an agent with a known session is resumed the way a reboot
/// resumes it. `view` is what the tab is called in the meantime, read off
/// the panes as they went to sleep (or off the tree's records, after a
/// restart), since there is no terminal left to ask.
pub(crate) struct Asleep {
    // Candidates stay outside the live layout until every leaf is ready.
    candidates: Vec<Option<PaneSlot>>,
    pub(crate) layout: SessionPane,
    pub(crate) view: tty7_core::core::tab_view::TabView,
    pub(crate) home: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum OverlayTop {
    #[default]
    Code,
    Diff,
}

/// The pane a subagent terminal belongs to: its tab, and the pane entity
/// inside it that delegated the run.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct SubagentParent {
    pub(crate) tab: u64,
    pub(crate) pane: gpui::EntityId,
}

/// The one thing about a tab that never changes, which the chip's entry
/// animation can key on — see [`Tab::born`].
fn next_tab_born() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Tab {
    pub(crate) fn new(pane: Pane) -> Self {
        Self {
            pane,
            born: next_tab_born(),
            name: None,
            last_focused: None,
            zoomed: None,
            diff_overlay: None,
            code: None,
            overlay_top: OverlayTop::default(),
            document_layout: None,
            group: std::cell::Cell::new(None),
            auto_group: std::cell::RefCell::new(None),
            folder_watch: std::cell::Cell::new(crate::core::group_key::EntryWatch::fresh()),
            tree_id: std::cell::Cell::new(tty7_core::core::machine::TabId::new()),
            focus_origin: Default::default(),
            subagent_view: None,
            subagent_of: None,
            asleep: None,
        }
    }

    pub(crate) fn from_tree(tree: &tty7_core::core::machine::Tab, pane: Pane) -> Self {
        Self {
            pane,
            born: next_tab_born(),
            name: tree.name.clone(),
            last_focused: None,
            zoomed: None,
            diff_overlay: None,
            code: None,
            overlay_top: OverlayTop::default(),
            document_layout: None,
            group: std::cell::Cell::new(tree.group),
            auto_group: std::cell::RefCell::new(tree.last_auto.clone()),
            // Only ever built for a tab that was just created elsewhere — by
            // `tty7 tab new`, or another window — so it is as new as one
            // opened here: opened inside a pinned folder, it joins it. Every
            // window that hears of it reaches the same answer.
            folder_watch: std::cell::Cell::new(crate::core::group_key::EntryWatch::fresh()),
            tree_id: std::cell::Cell::new(tree.id),
            focus_origin: Default::default(),
            subagent_of: None,
            subagent_view: None,
            asleep: None,
        }
    }

    pub(crate) fn is_asleep(&self) -> bool {
        self.asleep.is_some()
    }

    /// The layout a sleeping tab will wake into; `None` for a tab that is awake.
    pub(crate) fn asleep_layout(&self) -> Option<&SessionPane> {
        self.asleep.as_ref().map(|a| &a.layout)
    }

    /// The agent a sleeping tab was running when it went to sleep, so its row
    /// still says what it is while nothing in it can.
    pub(crate) fn asleep_agent(&self) -> Option<crate::core::cli_agent::CLIAgent> {
        self.asleep.as_ref().and_then(|a| a.view.agent)
    }

    pub(crate) fn focus_target(&self) -> Option<crate::ui::pane::PaneSlot> {
        match self.last_focused {
            Some(id) => self.pane.leaf_matching_or_first(|l| l.entity_id() == id),
            None => self.pane.first_leaf(),
        }
    }

    /// The pane a move in `dir` out of `at` should return to, if it reverses
    /// the move that brought focus to `at`.
    fn focus_origin(&self, at: gpui::EntityId, dir: Dir) -> Option<gpui::EntityId> {
        self.focus_origin.get(&(at, dir)).copied()
    }

    /// Remember that a move in `dir` carried focus from `from` to `to`, so the
    /// move back out of `to` returns. `live` names the panes the tab holds now:
    /// anything the layout has moved on from is forgotten here rather than
    /// accumulating for the life of the window.
    fn remember_focus_origin(
        &mut self,
        from: gpui::EntityId,
        to: gpui::EntityId,
        dir: Dir,
        live: &[gpui::EntityId],
    ) {
        self.focus_origin
            .retain(|(at, _), origin| live.contains(at) && live.contains(origin));
        self.focus_origin.insert((to, dir.opposite()), from);
    }

    pub(crate) fn detail_pane(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> Option<Entity<TerminalView>> {
        self.pane
            .focused_leaf(window, cx)
            .or_else(|| self.focus_target())
            .and_then(|slot| slot.terminal().cloned())
    }

    /// The leaf a tab names itself after — its title and, with it, the home
    /// that title's path is measured against.
    fn title_leaf(&self, window: Option<&Window>, cx: &App) -> Option<Entity<TerminalView>> {
        let leaf = match window {
            Some(window) => self
                .pane
                .focused_leaf(window, cx)
                .or_else(|| self.focus_target()),
            None => self.focus_target(),
        };
        leaf.and_then(|l| l.terminal().cloned())
    }

    pub(crate) fn leaf_title(&self, window: Option<&Window>, cx: &App) -> String {
        self.title_leaf(window, cx)
            .map(|l| l.read(cx).title.clone())
            .unwrap_or_default()
    }

    /// [`Self::leaf_title`] together with what a `~` in it would mean — one
    /// leaf lookup, so the title and the home shortening it can never come
    /// from different panes (#580).
    pub(crate) fn leaf_title_and_home(
        &self,
        window: Option<&Window>,
        cx: &App,
    ) -> (String, Option<std::path::PathBuf>) {
        let Some(leaf) = self.title_leaf(window, cx) else {
            return (String::new(), None);
        };
        let leaf = leaf.read(cx);
        (leaf.title.clone(), leaf.display_home(cx))
    }

    /// This tab as the shared label ladder reads it, together with what a `~`
    /// in whatever it ends up named would mean.
    ///
    /// [`TabView`](tty7_core::core::tab_view::TabView) is how a tab looks to
    /// someone who is *not* the window showing it — the switcher listing
    /// another window's workspace, `tty7 tab ls` on the far side of a socket.
    /// Building one here from the live pane is what stops this window having a
    /// second opinion: both sides then rank a given name, a title, an agent and
    /// a directory through
    /// [`TabView::label`](tty7_core::core::tab_view::TabView::label), so the
    /// strip's answer to "which repo is this?" is the switcher's answer too.
    ///
    /// Everything comes off the one leaf the tab names itself after, so the
    /// title and the directory standing in for it can never describe different
    /// panes (#580).
    pub(crate) fn label_view(
        &self,
        window: Option<&Window>,
        cx: &App,
    ) -> (
        tty7_core::core::tab_view::TabView,
        Option<std::path::PathBuf>,
    ) {
        let leaf = self.title_leaf(window, cx);
        self.label_view_for_leaf(leaf.as_ref(), cx)
    }

    fn label_view_for_leaf(
        &self,
        leaf: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> (
        tty7_core::core::tab_view::TabView,
        Option<std::path::PathBuf>,
    ) {
        let name = self.name.clone();
        if let Some(asleep) = &self.asleep {
            let view = tty7_core::core::tab_view::TabView {
                id: self.tree_id.get(),
                name,
                ..asleep.view.clone()
            };
            return (view, asleep.home.clone());
        }
        let Some(leaf) = leaf else {
            return (
                tty7_core::core::tab_view::TabView {
                    id: self.tree_id.get(),
                    name,
                    title: String::new(),
                    osc_title: None,
                    task_title: None,
                    cwd: None,
                    agent: None,
                    status: None,
                    live: false,
                    panes: 0,
                },
                None,
            );
        };
        let leaf = leaf.read(cx);
        let view = tty7_core::core::tab_view::TabView {
            id: self.tree_id.get(),
            name,
            // The tree's `title` is the foreground process name — what it falls
            // back on once a pane has said nothing about itself. A live pane's
            // equivalent is the placeholder it answers to unprompted: any
            // *other* default it was given (an SSH host, a workspace name) is a
            // name tty7 chose for it deliberately, and `stated_title` hands
            // those up as the title the pane is showing.
            title: crate::terminal::view::DEFAULT_TITLE.to_string(),
            osc_title: leaf.stated_title().map(str::to_string),
            task_title: leaf.agent_session().and_then(|s| s.title.clone()),
            cwd: leaf.effective_cwd().map(|p| p.display().to_string()),
            agent: leaf.agent(),
            status: leaf.agent_session().map(|s| s.status),
            live: !leaf.terminal.exited,
            panes: self.pane.terminals().len(),
        };
        (view, leaf.display_home(cx))
    }

    pub(crate) fn git_status(
        &self,
        window: Option<&Window>,
        cx: &App,
    ) -> Option<crate::terminal::git_status::GitStatus> {
        let leaf = match window {
            Some(window) => self.pane.focused_or_first(window, cx),
            None => self.pane.first_leaf().and_then(|s| s.terminal().cloned()),
        }?;
        leaf.read(cx).git_status(cx)
    }

    pub(crate) fn agent(&self, cx: &App) -> Option<crate::core::cli_agent::CLIAgent> {
        self.pane
            .terminals()
            .into_iter()
            .find_map(|l| l.read(cx).agent())
    }

    /// The tab's most urgent agent and the session that agent reported. Both
    /// halves come from one leaf, so a preview cannot name one pane's agent
    /// beside another pane's conversation.
    pub(crate) fn agent_with_session(
        &self,
        cx: &App,
    ) -> Option<(
        crate::core::cli_agent::CLIAgent,
        Option<crate::core::cli_agent::AgentSessionState>,
    )> {
        use crate::core::cli_agent::AgentStatus;
        let urgency = |s: AgentStatus| match s {
            AgentStatus::Waiting => 4,
            AgentStatus::Error => 3,
            AgentStatus::Working => 2,
            AgentStatus::Done => 1,
            AgentStatus::Idle => 0,
        };
        self.pane
            .terminals()
            .into_iter()
            .filter_map(|leaf| {
                let view = leaf.read(cx);
                let agent = view.status_agent()?;
                let session = view.agent_session();
                let rank = urgency(session.as_ref().map_or(AgentStatus::Idle, |s| s.status));
                Some((agent, session, rank))
            })
            .max_by_key(|(_, _, rank)| *rank)
            .map(|(agent, session, _)| (agent, session))
    }

    /// The tab's most urgent agent leaf, named and reported by that one leaf.
    ///
    /// `agent` and `agent_status` answer independently — the *first* leaf
    /// carrying an agent, and the highest urgency found *anywhere* in the tab
    /// — so reading them as a pair can put one pane's name beside another
    /// pane's state, a row no leaf ever had. Anywhere both halves are shown
    /// at once reads them from here instead (#543).
    pub(crate) fn agent_row(
        &self,
        cx: &App,
    ) -> Option<(
        crate::core::cli_agent::CLIAgent,
        crate::core::cli_agent::AgentStatus,
    )> {
        use crate::core::cli_agent::AgentStatus;
        let urgency = |s: AgentStatus| match s {
            AgentStatus::Waiting => 4,
            AgentStatus::Error => 3,
            AgentStatus::Working => 2,
            AgentStatus::Done => 1,
            AgentStatus::Idle => 0,
        };
        self.pane
            .terminals()
            .into_iter()
            .filter_map(|l| {
                let view = l.read(cx);
                let agent = view.status_agent()?;
                // A pane whose agent is running but has never reported a
                // session reads as idle, the same reading the badge has always
                // given it.
                let status = view
                    .agent_session()
                    .map(|s| s.status)
                    .unwrap_or(AgentStatus::Idle);
                Some((agent, status))
            })
            .max_by_key(|(_, status)| urgency(*status))
    }

    pub(crate) fn agent_status(&self, cx: &App) -> Option<crate::core::cli_agent::AgentStatus> {
        self.agent_row(cx).map(|(_, status)| status)
    }

    pub(crate) fn agent_working(&self, cx: &App) -> bool {
        self.pane.terminals().into_iter().any(|leaf| {
            let view = leaf.read(cx);
            view.status_agent().is_some()
                && view.agent_session().is_some_and(|session| {
                    session.status == crate::core::cli_agent::AgentStatus::Working
                })
        })
    }

    /// True once some pane in this tab has an agent that reported a session —
    /// pi has been entered and the conversation is underway. Before that, on
    /// a plain shell or at pi's welcome screen, the sidebar row shows no
    /// badge at all: the muted dot it used to carry read as "live" when
    /// nothing was.
    pub(crate) fn agent_session_started(&self, cx: &App) -> bool {
        self.pane.terminals().into_iter().any(|l| {
            let view = l.read(cx);
            view.status_agent().is_some() && view.agent_session().is_some()
        })
    }

    pub(crate) fn agent_unread_count(&self, cx: &App) -> usize {
        attention_count(self.pane.terminals().into_iter().map(|leaf| {
            let view = leaf.read(cx);
            (
                view.agent_session().map(|session| session.status),
                view.agent_result_unread(),
            )
        }))
    }

    pub(crate) fn agent_attention_unread_status(
        &self,
        cx: &App,
    ) -> Option<crate::core::cli_agent::AgentStatus> {
        attention_unread_status(self.pane.terminals().into_iter().map(|leaf| {
            let view = leaf.read(cx);
            (
                view.agent_session().map(|session| session.status),
                view.agent_result_unread(),
            )
        }))
    }

    pub(crate) fn agent_attention_generation(&self, cx: &App) -> u64 {
        self.pane.terminals().into_iter().fold(0u64, |total, leaf| {
            total.wrapping_add(leaf.read(cx).agent_attention_generation())
        })
    }

    pub(crate) fn agent_attention_count(&self, cx: &App) -> usize {
        self.agent_unread_count(cx)
    }
}

fn attention_count(
    panes: impl Iterator<Item = (Option<crate::core::cli_agent::AgentStatus>, bool)>,
) -> usize {
    use crate::core::cli_agent::AgentStatus;
    panes
        .filter(|(status, unread)| {
            *unread
                && matches!(
                    status,
                    Some(AgentStatus::Waiting | AgentStatus::Error | AgentStatus::Done)
                )
        })
        .count()
}

fn attention_unread_status(
    panes: impl Iterator<Item = (Option<crate::core::cli_agent::AgentStatus>, bool)>,
) -> Option<crate::core::cli_agent::AgentStatus> {
    use crate::core::cli_agent::AgentStatus::{Done, Error, Waiting};
    let urgency = |status| match status {
        Waiting => 3,
        Done => 2,
        Error => 1,
        _ => 0,
    };
    panes
        .filter_map(|(status, unread)| unread.then_some(status).flatten())
        .filter(|status| matches!(status, Waiting | Error | Done))
        .max_by_key(|status| urgency(*status))
}

/// What a rename box's contents mean for the tab's name.
#[derive(Debug, PartialEq, Eq)]
enum Rename {
    /// The box still holds what it was seeded with, so nothing was asked for.
    Unchanged,
    /// Emptied on purpose: the tab goes back to following its pane.
    Cleared,
    /// A name the user typed.
    Named(String),
}

/// Read a rename box against the label it was seeded with.
///
/// The box is prefilled with the label as rendered, so it is never empty when
/// it opens and a commit cannot tell "left alone" from "typed the same thing"
/// by looking at the value alone. `Blur` commits as readily as Enter does, so
/// without the comparison, opening the box and clicking away stored the label
/// as a name — and a name is a different thing from the title it was copied
/// from: it stops following the pane, freezing the tab on whatever it happened
/// to say at that moment, with no way to undo it.
fn rename_outcome(value: &str, prefill: &str) -> Rename {
    let value = value.trim();
    match value {
        v if v == prefill.trim() => Rename::Unchanged,
        "" => Rename::Cleared,
        v => Rename::Named(v.to_string()),
    }
}

/// The place a rename box was opened from. A tab prints its name in several
/// places at once; the box and its focus belong to the one that was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenameSurface {
    /// Top strip chip, tab menu and the RenameTab action.
    TabStrip,
    /// The session row in the sidebar.
    Sidebar,
    /// A pane's own header, identified by the pane's entity.
    PaneHeader(gpui::EntityId),
}

pub(crate) struct Renaming {
    /// The tab being renamed, by tree id rather than index: an index drifts
    /// the moment any other tab closes or the strip reorders, which used to
    /// force every unrelated tab event to throw the half-typed name away —
    /// and left a window where the commit landed on the wrong tab (#598).
    pub(crate) tab: tty7_core::core::machine::TabId,
    /// The pane being renamed, when the box was opened from a split's header.
    /// `None` names the whole tab; a double-click on a split pane's own title
    /// names only that pane.
    pub(crate) pane: Option<gpui::EntityId>,
    /// Which surface owns the editor. Without this, one tab rename drew the
    /// same focused `InputState` in every surface at once: double-clicking the
    /// right-hand title showed the box in the sidebar.
    pub(crate) surface: RenameSurface,
    pub(crate) input: Entity<InputState>,
    /// What the box was prefilled with, so a commit can tell an untouched box
    /// from a typed one. The box is seeded with the label already on screen,
    /// which means it is never empty and every commit would otherwise store a
    /// name — including the ones the user never typed.
    prefill: String,
    _subs: Vec<Subscription>,
}

impl Renaming {
    pub(crate) fn on_tab_strip(&self) -> bool {
        self.pane.is_none() && self.surface == RenameSurface::TabStrip
    }

    pub(crate) fn on_sidebar(&self) -> bool {
        self.pane.is_none() && self.surface == RenameSurface::Sidebar
    }

    pub(crate) fn on_pane_header(
        &self,
        tab: tty7_core::core::machine::TabId,
        pane: gpui::EntityId,
        current: bool,
        several: bool,
    ) -> bool {
        self.tab == tab
            && self.surface == RenameSurface::PaneHeader(pane)
            && match self.pane {
                Some(renaming_pane) => renaming_pane == pane,
                // A single pane's header is the tab's own title, so the tab
                // rename opened there belongs here too.
                None => current && !several,
            }
    }
}

pub(crate) struct GroupRename {
    /// The pinned group being renamed. By id, so a rename that lands after
    /// another window reordered or renamed the groups still names this one.
    pub(crate) group: crate::core::group_key::GroupId,
    pub(crate) input: Entity<InputState>,
    pub(crate) _subs: Vec<Subscription>,
}

pub(crate) struct LoopbackForwardPanelState {
    pub(crate) form_pane_id: Option<u64>,
    pub(crate) managed: Vec<crate::daemon::protocol::ManagedForward>,
    pub(crate) mf_kind: crate::daemon::protocol::SshForwardKind,
    pub(crate) mf_bind_host: Entity<InputState>,
    pub(crate) mf_bind_port: Entity<InputState>,
    pub(crate) mf_target_host: Entity<InputState>,
    pub(crate) mf_target_port: Entity<InputState>,
    pub(crate) mf_description: Entity<InputState>,
    /// The rule the form is editing, whole rather than by id: an edit that
    /// fails has to be able to put back what it took out, and the id alone
    /// cannot describe the rule it named.
    pub(crate) mf_editing: Option<crate::daemon::protocol::ManagedForward>,
    /// Why the last Add or Save did not take, in the far side's own words.
    /// Cleared the moment the form is closed or the edit is abandoned.
    pub(crate) mf_error: Option<String>,
    /// Return, on each of the boxes. Held here for the same reason the sftp
    /// form holds its own: a live subscription on a box nothing is showing
    /// would answer Return for a form that is gone.
    pub(crate) mf_subs: Vec<Subscription>,
    /// Whether the form is showing all five fields rather than the one.
    ///
    /// Almost every forward anyone builds by hand is "bring the remote's :3000
    /// over here", which is one number — and asking for five fields to collect
    /// one number is what made the panel feel like paperwork. The rest of the
    /// `ssh -L` grammar is still here, one disclosure away, for the forwards
    /// that really do need it.
    pub(crate) mf_advanced: bool,
}

#[derive(Clone, Copy)]
struct ZoomMotion {
    generation: u64,
    tab: usize,
    pane: gpui::EntityId,
    zooming_in: bool,
}

const PANE_ZOOM_MOTION_MS: u64 = 220;
const PANE_ZOOM_CLEANUP_MS: u64 = PANE_ZOOM_MOTION_MS + 40;

/// A confirmed appearance change grows out of the control that caused it.
/// The old theme is kept as a translucent veil outside an expanding circle:
/// the new theme is already live inside it, and every frame is one canvas
/// path rather than a per-element colour animation.
const THEME_REVEAL_MS: u64 = 300;
const THEME_REVEAL_CLEANUP_MS: u64 = THEME_REVEAL_MS + 60;

#[derive(Clone)]
struct ThemeRevealMotion {
    generation: u64,
    origin: gpui::Point<Pixels>,
    veil: Hsla,
    progress: Rc<Cell<f32>>,
}

/// A split handing its width from one pane to another — the pane arriving, or
/// the one on its way out — while the layout settles instead of snapping.
///
/// The width lives in the pane tree (`SplitHandle`); this is only the record
/// of where it is travelling, so a newer move can supersede an older one and
/// so a close can be finished after the collapse has been seen.
struct PaneLayoutMotion {
    generation: u64,
    tab: tty7_core::core::machine::TabId,
    pane: gpui::EntityId,
    split: crate::ui::pane::SplitHandle,
    from: f32,
    to: f32,
    /// `true` when the motion is a close waiting on its own collapse.
    closing: bool,
}

pub struct Tty7App {
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    /// The tab whose terminal is currently on screen. Sidebar selection moves
    /// first; this commits on the frame after the selection has painted.
    terminal_tab: Option<tty7_core::core::machine::TabId>,
    pub(crate) font_size: f32,
    pub(crate) line_height: f32,
    pub(crate) font_family: String,
    pub(crate) font_family_bold: Option<String>,
    pub(crate) font_family_italic: Option<String>,
    pub(crate) font_fallbacks: Vec<String>,
    pub(crate) font_features: Option<gpui::FontFeatures>,
    terminal_cursor_style: ConfigCursorStyle,
    terminal_scrollback_limit: usize,
    _config_watch: Subscription,
    _keystroke_watch: Subscription,
    _activation_watch: Subscription,
    _git_status_watch: Subscription,
    _appearance_watch: Subscription,
    /// The terminal-theme generation most recently queued to this app's panes.
    /// This is deliberately not a dark/light flag: switching between two dark
    /// palettes must still reach clients that re-query OSC 11/ANSI colors.
    reported_terminal_generation: u64,
    pub(crate) palette: Option<Entity<PaletteView>>,
    /// A palette that was just closed and is drawing its exit: it sits under
    /// every other overlay and takes no input, and a timer drops it one
    /// `STATE` beat later. `Some` while the palette is closed.
    pub(crate) palette_exit: Option<Entity<PaletteView>>,
    /// Identifies one palette beat, the way the rail's and the asides' own
    /// counters identify theirs.
    palette_motion_gen: u64,
    palette_sub: Option<Subscription>,
    /// Preset that was live when the palette's theme picker started previewing.
    /// `Some` means the theme on screen is a preview that was never written to
    /// disk, and closing the palette without confirming puts this one back.
    theme_preview_restore: Option<String>,
    pub(crate) closed: Vec<SessionTab>,
    /// Pairs the user closed by hand. Auto-open skips these so a running
    /// subagent the user dismissed does not come back on the next snapshot; a
    /// new run id still opens.
    pub(crate) dismissed_subagent_runs: std::collections::HashSet<(SubagentParent, String)>,
    /// Every conversation Pi and Claude Code left on this machine, newest
    /// first. User-level, not workspace-level: another checkout's history is
    /// still history.
    pub(crate) recent_sessions: Vec<crate::ui::recent_sessions::RecentConversation>,
    /// The row the list marks, by `RecentConversation::key`.
    pub(crate) recent_selected: Option<String>,
    /// The project the list is narrowed to, by its folder name. `None` is
    /// every project: the pill row's first choice, and the resting state.
    pub(crate) recent_project_filter: Option<String>,
    /// The last completed scan, with the time it landed. One entry, because the
    /// list has one scope.
    recent_cache: Option<(
        std::time::Instant,
        Vec<crate::ui::recent_sessions::RecentConversation>,
    )>,
    recent_refresh_inflight: bool,
    recent_refresh_dirty: bool,
    /// Sidebar bottom usage dock and side-anchored inspector popover state.
    pub(crate) sidebar_usage: crate::ui::sidebar_usage::SidebarUsageState,
    pub(crate) sidebar_recent_scroll: gpui::ScrollHandle,
    /// Per-group fold animation state: generation, the progress it started
    /// from, and the progress the group's rows are currently drawn at. A
    /// group that has never been folded has no entry and sits at rest.
    pub(crate) sidebar_group_fold:
        std::collections::HashMap<crate::core::group_key::GroupKey, (u64, f32, Rc<Cell<f32>>)>,
    pub(crate) renaming: Option<Renaming>,
    pub(crate) worktree_prompt: Option<crate::ui::worktree_prompt::WorktreePrompt>,
    pub(crate) maximized: Option<Entity<TerminalView>>,
    /// The pane/tab that owns the short zoom settle animation.
    pub(crate) zoom_motion: Option<ZoomMotion>,
    theme_reveal: Option<ThemeRevealMotion>,
    theme_reveal_gen: u64,
    pub(crate) reveal_origin: Option<gpui::Point<Pixels>>,
    /// The split whose width is still travelling: a pane arriving, or one
    /// whose close is waiting for its collapse to be seen.
    pane_layout_motion: Option<PaneLayoutMotion>,
    pane_layout_gen: u64,
    /// Where the active-pane border was drawn last frame, so a focus change
    /// moves it on Rex's 150ms ease-out instead of snapping.
    pane_focus_motion: Option<PaneFocusMotion>,
    pub(crate) mod_hint_badges: bool,
    pub(crate) mod_hint_gen: u64,
    /// Whether one of the work `activate` owes the new tab is already queued
    /// for the end of the frame. Rapid switching then costs one tail, not one
    /// per click.
    activate_tail_pending: bool,
    activate_tail_generation: u64,
    activate_refresh_roots: bool,
    /// How many more frames the sidebar paints on its own before the
    /// terminal follows. `Some(0)` means the selection's frame has been
    /// painted and the terminal is due on the next draw.
    terminal_activation_frames_left: Option<u8>,
    /// The pane the switch owes the keyboard, when the caller named one
    /// rather than letting the tab's own focus target take it. Held until the
    /// frame that draws that pane: gpui resolves a focused handle against the
    /// frame that was drawn, so focusing a pane one frame early would drop the
    /// next action on the floor.
    terminal_focus_leaf: Option<crate::ui::pane::PaneSlot>,
    /// What held the keyboard when the click landed. The handover only moves
    /// it if that is still where it is: a rename box opened by the same
    /// gesture — a double-click on a row — must not have the focus taken back
    /// from it a frame later.
    terminal_focus_from: Option<Option<gpui::FocusHandle>>,
    /// (Sleeping target, active tab at the time of selection).
    activate_after_wake: Option<(
        tty7_core::core::machine::TabId,
        tty7_core::core::machine::TabId,
    )>,
    /// (Sleeping successor, tab the user already confirmed closing).
    close_after_wake: Option<(
        tty7_core::core::machine::TabId,
        tty7_core::core::machine::TabId,
    )>,
    pub(crate) record_gen: u64,
    pub(crate) home_focus: gpui::FocusHandle,
    pub(crate) todo_open: bool,
    /// Recent shares the workbench's terminal-hiding/focus lifecycle.
    pub(crate) recent_open: bool,
    pub(crate) todo_focus: gpui::FocusHandle,
    pub(crate) todo_search: Entity<InputState>,
    _todo_search_sub: Subscription,
    /// Whether the new-item composer is open in the Pending column.
    pub(crate) todo_compose_open: bool,
    /// The composer's original note body. Enter submits it.
    pub(crate) todo_compose: Entity<InputState>,
    _todo_compose_sub: Subscription,
    /// Editable optimized title shown above the original body once 优化 lands.
    pub(crate) todo_compose_title_input: Entity<InputState>,
    _todo_compose_title_sub: Subscription,
    pub(crate) todo_compose_kind: Option<crate::ui::ideas::IdeaKind>,
    /// True once the user explicitly picked a kind from the dropdown so auto
    /// detection / 优化 never overwrites their manual choice.
    pub(crate) todo_compose_kind_manual: bool,
    pub(crate) todo_compose_priority: Option<crate::ui::ideas::IdeaPriority>,
    pub(crate) todo_compose_error: Option<gpui::SharedString>,
    /// The optimized title generated for this draft (present while the composer
    /// is displaying the two-tier Title + Original layout).
    pub(crate) todo_compose_title: Option<gpui::SharedString>,
    pub(crate) todo_compose_busy: bool,
    /// A Pi 优化 request is in flight for the composer.
    pub(crate) todo_compose_polishing: bool,
    /// Invalidates a 优化 answer that the draft has outlived.
    pub(crate) todo_compose_polish_gen: u64,
    /// Stops the in-flight 优化 child once the draft moves on.
    pub(crate) todo_compose_polish_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The board's project filter; `None` shows every project.
    pub(crate) todo_project: Option<String>,
    /// The board's kind filter; `None` shows every kind.
    pub(crate) todo_ideas: Vec<crate::ui::ideas::IdeaEntry>,
    /// Everything the Inbox workbench keeps between frames.
    pub(crate) todo_ui: crate::ui::todo_state::TodoUi,
    pub(crate) pane_picker: Option<crate::ui::sidebar_panes::PanePicker>,
    /// Whether the home page's cursor block is on this half-second.
    ///
    /// A `bool` a timer flips, not a per-frame animation — the same shape the
    /// terminal's own cursor uses. `with_animation(...).repeat()` asks for a
    /// frame sixty times a second to change one glyph's opacity twice, and the
    /// home page is otherwise perfectly still: it cost more than a live
    /// terminal did, on a window with nothing open in it.
    pub(crate) home_cursor_on: bool,
    pub(crate) activity_clock: Entity<crate::ui::activity_clock::ActivityClock>,
    pub(crate) render_sequence: u64,
    #[cfg(test)]
    pub(crate) sidebar_motion_for_test: Cell<Option<bool>>,
    /// Hover, unfold, slide and status-fade timing for the session rows.
    pub(crate) sidebar_row_motion: Rc<crate::ui::sidebar_motion::RowMotion>,
    pub(crate) shells: ShellInventory,
    pub(crate) shells_host: HostId,
    pub(crate) loopback_panel: LoopbackForwardPanelState,
    pub(crate) sftp_panel: crate::ui::sftp::SftpPanelState,
    pub(crate) right_panel: crate::ui::right_panel::RightPanelState,
    pub(crate) scm: crate::ui::scm::ScmPanelState,
    pub(crate) github: crate::ui::github::GitHubPanelState,
    pub(crate) diff_probes_inflight:
        std::collections::HashSet<(crate::ui::host_ops::HostId, std::path::PathBuf)>,
    pub(crate) diff_probes_restale:
        std::collections::HashSet<(crate::ui::host_ops::HostId, std::path::PathBuf)>,
    pub(crate) file_tree: crate::ui::file_tree::FileTreeState,
    pub(crate) editor: crate::ui::code_editor::EditorPanelState,
    pub(crate) sidebar_width: Rc<Cell<f32>>,
    pub(crate) sidebar_dragging: Rc<Cell<bool>>,
    pub(crate) sidebar_width_drag: Rc<Cell<Option<crate::ui::sidebar_width::WidthDrag>>>,
    /// While a drag is held the width follows the pointer through this
    /// critically damped follower instead of tracking it 1:1.
    pub(crate) sidebar_width_follow: Rc<RefCell<Option<crate::ui::sidebar_width::WidthFollower>>>,
    /// The current magnetic centre, recomputed from the visible titles. It
    /// moves the magnet and the snap, never the width the user chose.
    pub(crate) sidebar_ideal: Rc<Cell<f32>>,
    /// The restore spring. `Some` only while the width is travelling; the
    /// render loop samples it and asks for the next frame.
    pub(crate) sidebar_width_spring: Rc<RefCell<Option<crate::ui::sidebar_width::WidthSpring>>>,
    /// The divider is hovered: the grip and the width chip are showing.
    pub(crate) sidebar_width_hover: Rc<Cell<bool>>,
    /// What the last ideal measurement was taken over, so titles and window
    /// size that did not change are not re-shaped every frame.
    pub(crate) sidebar_width_fit: Rc<RefCell<Option<(crate::ui::sidebar_width::FitKey, f32)>>>,
    /// The floating subagent viewer's live position (`subagent_view.rs`):
    /// `Some` once it has been dragged this session (then it shadows the
    /// persisted config value); the in-flight drag offset while held.
    pub(crate) subagent_view_pos: Rc<Cell<Option<(f32, f32)>>>,
    pub(crate) subagent_view_drag: Rc<Cell<Option<(f32, f32, f32, f32)>>>,
    /// Esc-to-close interceptor, armed while any tab's viewer is open
    /// (`subagent_view.rs`).
    pub(crate) subagent_view_esc: Option<gpui::Subscription>,
    /// Esc while the pointer is over a subagent strip.
    pub(crate) subagent_side_esc: Option<gpui::Subscription>,
    pub(crate) subagent_side_window: Rc<Cell<Option<gpui::WindowId>>>,
    pub(crate) subagent_view_window: Rc<Cell<Option<gpui::WindowId>>>,
    /// Whether the pointer is over the sidebar and over the tab strip. The
    /// chrome tiles in each — new tab, the panel toggles, the app menu — are
    /// drawn only while its own flag is set, so a window nobody is pointing at
    /// carries no buttons at all. The right panel's own title bar is the
    /// exception: its tiles are always painted while the panel is open.
    /// How much width a settings row will actually get, measured once per
    /// render. `settings_row` is called from page builders that never see the
    /// window, and the answer differs per page — the SSH page spends a host
    /// list on top of the nav before the row gets anything.
    pub(crate) settings_row_width: Cell<f32>,
    /// The window width the settings chrome sized itself against, measured in
    /// the same pass. The pages that render their own chrome — the SSH host
    /// list, the theme panel — are as blind to the window as `settings_row` is.
    pub(crate) settings_viewport_w: Cell<f32>,
    /// Cleared at the top of every settings render, then set by the first row
    /// the live search matched, so exactly one row per page carries the anchor
    /// the page scrolls to.
    pub(crate) settings_hit_anchored: Cell<bool>,
    last_settings_location: (SettingsSection, gpui::Point<gpui::Pixels>),
    pub(crate) right_panel_width: Rc<Cell<f32>>,
    pub(crate) right_panel_dragging: Rc<Cell<bool>>,
    /// The docked document column's share of the terminal column, live. Held
    /// beside the config value rather than in it for the same reason the two
    /// panel widths are: a drag writes this cell on every mouse move and the
    /// config once, on mouse up.
    pub(crate) document_ratio: Rc<Cell<f32>>,
    pub(crate) document_dragging: Rc<Cell<bool>>,
    pub(crate) right_panel_visible: bool,
    pub(crate) right_panel_tab: RightPanelTab,
    pub(crate) sidebar_collapsed: bool,
    pub(crate) sidebar_scroll: gpui::ScrollHandle,
    pub(crate) reorder: Rc<RefCell<Option<crate::ui::reorder::Reorder>>>,
    /// The pane being dragged and its current landing target.
    pub(crate) pane_drag: crate::ui::pane_drag::PaneDragState,
    /// Where a tab held over the layout would be grafted in, as the last
    /// painted frame read it. The same bargain the pane drag's landing keeps:
    /// offered only once the tree agrees it changes something, so releasing
    /// over a highlight always does what the highlight showed.
    pub(crate) tab_merge: Cell<
        Option<(
            tty7_core::core::machine::TabId,
            crate::ui::pane_drag::DropZone<gpui::EntityId>,
        )>,
    >,
    /// The pane a drag would put down as a tab of its own, and where among the
    /// tabs it would go. Read back a frame later by the drop, like the two
    /// landings above.
    pub(crate) pane_detach: Cell<Option<(gpui::EntityId, usize)>>,
    /// Resolved cross-window drop target (tear-off into a new window, or dock
    /// into another compatible tty7 window) for the drag currently in flight.
    pub(crate) cross_window_drop: Cell<Option<crate::ui::window_drag::CrossWindowDrop>>,
    /// Most recently observed outer logical window bounds and display scale
    /// factor, read by sibling windows for re-entrancy-free hit testing.
    pub(crate) live_bounds: Bounds<Pixels>,
    pub(crate) live_scale_factor: f32,
    /// True when this window was created by tearing a tab or pane out of
    /// another window; dragging it back over any compatible window re-docks it.
    pub(crate) detached_from_tab: bool,
    /// Guard ensuring at most one native window-move dock watcher runs per
    /// window at a time.
    pub(crate) window_drag_watching: Rc<Cell<bool>>,
    /// Where the strip drew each tab's chip and where the sidebar drew each
    /// tab's row, by tab — the geometry a pane dropped on either of them reads
    /// its new place out of.
    ///
    /// Written from paint, so what a frame reads is where things were on the
    /// frame before. That is exactly as good as it needs to be: neither the
    /// strip nor the sidebar moves while a drag is in flight. A tab with no
    /// rectangle was not drawn — scrolled out of a full strip, filtered out of
    /// the sidebar — and takes no part in the reading.
    pub(crate) strip_slots: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// Horizontal selection pill state for the top tab strip, mirroring the
    /// left sidebar's [`PillTravel`] spring.
    pub(crate) strip_selection: Cell<crate::ui::tab_strip::StripPillTravel>,
    /// Where each visible top-strip tab was drawn last frame `(left, width)` in
    /// window coordinates, keyed by `TabId` so reorders never misread a slot.
    pub(crate) strip_tab_rects:
        Rc<RefCell<std::collections::HashMap<tty7_core::core::machine::TabId, (f32, f32)>>>,
    /// The top strip's chip container origin.x from last frame, used to convert
    /// `strip_tab_rects` into container-local coordinates for the gliding pill.
    pub(crate) strip_chips_origin_x: Rc<Cell<Option<f32>>>,
    /// The chip that just closed, still drawn for one beat while the row
    /// closes up behind it. One at a time; a second close replaces the first.
    pub(crate) chip_exit: Option<crate::ui::tab_strip::ChipExit>,
    pub(crate) chip_exit_generation: u64,
    #[cfg(test)]
    pub(crate) chip_motion_for_test: Cell<Option<bool>>,
    pub(crate) sidebar_slots: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// How far the row in the air is drawn from the place it will land, as the
    /// last frame that saw the drag measured it. The row hands that distance
    /// to the motion clock on the frame it lands, so it slides in from under
    /// the pointer instead of appearing where the slot already was.
    pub(crate) sidebar_release: Cell<Option<(tty7_core::core::machine::TabId, f32)>>,
    /// Where each tab's sidebar row sits in the list's own content
    /// coordinates, written from paint by the row canvases. The selection
    /// pill is positioned from this, so scrolling carries it with the rows.
    /// Keyed by tab, not by index: a reorder changes which tab an index names,
    /// and the pill would spend a frame reading another row's y.
    pub(crate) sidebar_stable_tops:
        Rc<RefCell<std::collections::HashMap<tty7_core::core::machine::TabId, f32>>>,
    /// Where each pinned group's block was drawn last frame, so a tab held
    /// over one can be told which group it is over.
    pub(crate) sidebar_group_slots:
        Rc<RefCell<Vec<(crate::core::group_key::GroupId, Bounds<Pixels>)>>>,
    /// Where the divider between the pinned groups and the rest was drawn
    /// last frame.
    pub(crate) sidebar_divider: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The card that opens when the pointer rests on a row. Cloned into the
    /// row's hover handler, which writes through it: hover fires with `&mut
    /// App`, where the view itself is out of reach.
    pub(crate) sidebar_preview: crate::ui::sidebar_preview::SidebarPreview,
    /// This workspace's pinned groups and folds, as the machine tree holds
    /// them.
    pub(crate) sidebar_groups: crate::core::group_key::WorkspaceGroups,
    /// Where the active tab's panes were last drawn, which is the frame of
    /// reference a drag's landing is worked out in.
    pub(crate) pane_area: Rc<Cell<Option<Bounds<Pixels>>>>,
    pane_edges: Rc<Cell<Option<(f32, f32)>>>,
    pub(crate) pane_viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The footer's model dropdown and thinking-strength ladder: which is
    /// open, what the running Pi in each pane last reported, and where the
    /// two triggers last painted (their cards hang off those bounds).
    pub(crate) model_menu_open: bool,
    pub(crate) model_route_states:
        std::collections::HashMap<u64, crate::core::provider_runtime::RouteState>,
    /// The selection each pane was last asked to use, drawn immediately while
    /// the running Pi catches up. Entries settle when the pane reports the
    /// pick, reports a different one, or the intent times out.
    pub(crate) model_selection_intent:
        std::collections::HashMap<u64, crate::ui::model_bar::SelectionIntent>,
    /// Bumped on every click that writes a selection. A background poll that
    /// started before the bump must not write its older reading back over it.
    pub(crate) model_route_epoch: u64,
    pending_pane_commands: std::collections::HashMap<gpui::EntityId, ManagedPiLaunch>,
    pub(crate) think_menu_open: bool,
    pub(crate) menu_anim_gen: u64,
    pub(crate) model_menu_gen: u64,
    pub(crate) think_menu_gen: u64,
    /// When each footer menu opened, so an exit that interrupts its rise can
    /// start from the opacity already on screen.
    pub(crate) model_menu_at: Option<std::time::Instant>,
    pub(crate) think_menu_at: Option<std::time::Instant>,
    pub(crate) menu_fades: Vec<crate::ui::menu_fade::MenuFade>,
    pub(crate) model_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) think_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) model_menu_scroll: gpui::ScrollHandle,
    pub(crate) model_menu_search: Option<Entity<gpui_component::input::InputState>>,
    pub(crate) _model_menu_search_sub: Option<Subscription>,
    pub(crate) model_menu_active_index: usize,
    pub(crate) model_collapsed_providers: RefCell<std::collections::HashSet<uuid::Uuid>>,
    pub(crate) model_collapsed_gens: RefCell<std::collections::HashMap<uuid::Uuid, u64>>,
    pub(crate) sidebar_motion: Option<crate::ui::tab_strip::PanelMotion>,
    pub(crate) sidebar_selection: Cell<crate::ui::tab_sidebar::PillTravel>,
    sidebar_motion_gen: u64,
    pub(crate) panel_anim_gen: u64,
    /// The right panel's last open/close, kept so the surface can finish its
    /// fade after `right_panel_visible` has already gone false.
    pub(crate) right_panel_motion: Option<crate::ui::tab_strip::PanelMotion>,
    right_panel_motion_gen: u64,
    /// Each pane's subagent strip state, keyed by pane: a split layout keeps
    /// one focus, fold set and review state per terminal.
    pub(crate) subagent_sides: RefCell<
        std::collections::HashMap<gpui::EntityId, crate::ui::subagent_side::SubagentSideUi>,
    >,
    /// The run opened as a page over its pane's terminal, if any.
    pub(crate) subagent_page: Option<crate::ui::subagent_side::SubagentPage>,
    #[cfg(test)]
    pub(crate) aside_motion_for_test: Cell<bool>,
    pub(crate) split_confirmation: Option<(gpui::EntityId, u64)>,
    split_confirmation_gen: u64,
    /// The tab the sidebar should bring into view on the next frame.
    pub(crate) sidebar_reveal: Rc<Cell<Option<tty7_core::core::machine::TabId>>>,
    /// Whether the pointer is over the sidebar's title-bar chrome, when
    /// `auto_hide_titlebar_buttons` asks the tiles to wait for it.
    pub(crate) sidebar_chrome_hover: Rc<Cell<bool>>,
    pub(crate) sidebar_search: Entity<InputState>,
    _sidebar_search_sub: Subscription,
    pub(crate) file_search: Entity<InputState>,
    _file_search_sub: Subscription,
    pub(crate) settings: Option<SettingsState>,
    /// The window settings are drawn in, and the workspace window that opened
    /// it (where focus goes back to on close). `None` while settings is shut —
    /// and always in tests, which keep drawing settings over the workspace so
    /// they can drive it through the one test window they have.
    settings_window: Option<(gpui::AnyWindowHandle, gpui::AnyWindowHandle)>,
    pub(crate) ssh_prompt: crate::ui::ssh_prompt::SshPromptState,
    pub(crate) sidebar_close_confirm: Option<SidebarCloseConfirm>,
    pub(crate) top_tab_close_confirm: Option<tty7_core::core::machine::TabId>,
    close_prompt_open: bool,
    pub(crate) group_rename: Option<GroupRename>,
    window_bounds: Bounds<Pixels>,
    pub(crate) workspace: WorkspaceId,
    window_title: std::cell::RefCell<String>,
    pub(crate) connect: Option<crate::ui::remote_workspace::ConnectFlow>,
    /// A create asked of a machine that was not connected yet; the connect
    /// finishing is what completes it (see `Tty7App::finish_connect`).
    pub(crate) pending_create: Option<crate::ui::remote_workspace::PendingCreate>,
    /// A create whose connect was refused for the control dialect — the state
    /// the "update server" button answers. Set aside rather than dropped, so
    /// the update the user runs next still ends in the workspace they asked
    /// for. Held apart from `pending_create` on purpose: only a connect to the
    /// same machine may spend it, and giving the machine up (dismissing the
    /// refusal, disconnecting) discards it.
    pub(crate) parked_create: Option<crate::ui::remote_workspace::PendingCreate>,
    /// Why the window opened with no terminal in it. Shown on the home screen,
    /// which is otherwise indistinguishable from having closed everything.
    pub(crate) startup_error: Option<gpui::SharedString>,
}

/// What a raised close question is about. Tabs are named by their id, not their
/// index: a tab that exits on its own while the question is on screen shifts
/// every index after it, and answering "Close" must not then end a bystander.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseTarget {
    Tab(tty7_core::core::machine::TabId),
    Pane {
        tab: tty7_core::core::machine::TabId,
        leaf: gpui::EntityId,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SidebarCloseConfirm {
    pub(crate) tab: tty7_core::core::machine::TabId,
    pub(crate) leaf: Option<gpui::EntityId>,
    pub(crate) reason: Option<CloseReason>,
    pub(crate) hint: String,
}

pub(crate) struct SidebarGroupRename {
    pub(crate) key: std::path::PathBuf,
    pub(crate) input: Entity<InputState>,
    _subs: Vec<Subscription>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SidebarGroupCloseConfirm {
    pub(crate) key: Option<std::path::PathBuf>,
    pub(crate) hint: String,
}

/// Why closing needs a question first. Closing a tab is the highest-frequency
/// destructive key in any terminal, and the product's headline claim is that
/// shells outlive the app — so the one action that permanently ends one has to
/// name what it is about to end.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum CloseReason {
    LiveSsh,
    PiSession,
    Busy(crate::terminal::view::PaneBusy),
}

fn close_hint(reason: &CloseReason) -> String {
    use crate::terminal::view::PaneBusy;
    match reason {
        CloseReason::LiveSsh => t(L10nKey::CloseSshConnectionBody).to_string(),
        CloseReason::PiSession => t(L10nKey::ClosePiSessionBody).to_string(),
        CloseReason::Busy(busy) => match busy {
            PaneBusy::Command(what) => t_fmt(L10nKey::CloseBusyCommandBody, &[("what", what)]),
            PaneBusy::Agent(name) => t_fmt(L10nKey::CloseBusyAgentBody, &[("agent", name)]),
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ForkPlacement {
    NewTab,
    Split { axis: Axis, before: bool },
}

pub(crate) struct TabAgentSession {
    pub(crate) fork_label: Option<&'static str>,
    pub(crate) session_id: Option<String>,
    pub(crate) remote: bool,
}

impl TabAgentSession {
    pub(crate) fn forkable(&self) -> bool {
        self.fork_label.is_some() && self.session_id.is_some() && !self.remote
    }
}

/// Maps a backdrop onto the settings dropdown. The dropdown lists the
/// presets the current Windows build supports, plus the stored value even
/// when unsupported here (see `theme::backdrop_options`), so the label
/// always matches what the window actually resolves to.
#[cfg(target_os = "windows")]
fn window_backdrop_index(backdrop: WindowBackdrop) -> usize {
    crate::ui::theme::backdrop_options(backdrop)
        .iter()
        .position(|candidate| *candidate == backdrop)
        .unwrap_or(0)
}

#[cfg(target_os = "windows")]
fn window_backdrop_from_index(idx: usize, current: WindowBackdrop) -> WindowBackdrop {
    crate::ui::theme::backdrop_options(current)
        .get(idx)
        .copied()
        .unwrap_or(WindowBackdrop::Auto)
}

#[cfg(target_os = "windows")]
fn window_backdrop_label_key(backdrop: WindowBackdrop) -> L10nKey {
    match backdrop {
        WindowBackdrop::Auto => L10nKey::SettingsBackdropAuto,
        WindowBackdrop::Blur => L10nKey::SettingsBackdropBlur,
        WindowBackdrop::Mica => L10nKey::SettingsBackdropMica,
        WindowBackdrop::MicaAlt => L10nKey::SettingsBackdropMicaAlt,
        WindowBackdrop::Acrylic => L10nKey::SettingsBackdropAcrylic,
        WindowBackdrop::Off => L10nKey::SettingsBackdropOff,
    }
}

#[cfg(target_os = "windows")]
fn window_backdrop_labels(backdrop: WindowBackdrop) -> Vec<String> {
    crate::ui::theme::backdrop_options(backdrop)
        .iter()
        .map(|backdrop| t(window_backdrop_label_key(*backdrop)).to_string())
        .collect()
}

/// What a full-window overlay (settings, the opened file, the diff view)
/// paints between its own fill and its content.
///
/// Those overlays fill opaquely on purpose, so the OS backdrop cannot show
/// through their text — but that fill also sits on top of the background
/// image the workspace root paints, and would erase it for as long as an
/// overlay is open. So each one repaints the image, then the workspace's own
/// translucent fill over it. That second layer is what keeps the overlay
/// readable: it dims the image to exactly the strength it had when these
/// overlays were themselves translucent, before they were made opaque.
///
/// Empty when the theme has no image — then the opaque fill alone is already
/// what the overlay wants, and a second pass of the same paint buys nothing.
pub(crate) fn overlay_surface_layers(cx: &App) -> Vec<gpui::Div> {
    match window_background_image_layer(cx) {
        Some(image) => vec![
            image,
            div()
                .absolute()
                .inset_0()
                .bg(crate::ui::theme::workspace_background(cx)),
        ],
        None => Vec::new(),
    }
}

/// The theme's background image as a full-bleed layer.
pub(crate) fn window_background_image_layer(cx: &App) -> Option<gpui::Div> {
    let image = cx
        .try_global::<crate::ui::presets::ActiveBackground>()?
        .image
        .clone()?;
    Some(
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .opacity(image.opacity)
            .child(
                img(image.path)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            ),
    )
}

/// Clears the window overrides that are effective on the current platform.
/// `backdrop_is_local` models whether the Windows-only backdrop participates
/// in this platform's rendering and therefore belongs to its reset operation.
fn clear_window_override_values(config: &mut Config, backdrop_is_local: bool) {
    config.window_opacity = None;
    config.window_blur = None;
    if backdrop_is_local {
        config.window_backdrop = WindowBackdrop::Auto;
    }
}

/// The id the fullscreen hint is pushed under, so that entering again replaces
/// it and leaving takes it away.
struct FullscreenHint;

/// Whether the title bar carries minimize, maximize and close right now.
///
/// Not in fullscreen. A fullscreen window has no caption: Windows clears
/// `WS_CAPTION` and answers `HTCLIENT` along the whole top edge, so the three
/// buttons would draw, light up under the pointer and do nothing when clicked.
/// The row they sit at the end of stays, because it is also the tab strip.
///
/// Never on macOS, which draws no buttons of its own: those are the system's
/// traffic lights, and the system hides them itself.
pub(crate) fn window_controls_drawn(fullscreen: bool) -> bool {
    !cfg!(target_os = "macos") && !fullscreen
}

/// How much of the title bar's trailing end the window buttons take.
pub(crate) fn window_controls_w(fullscreen: bool) -> f32 {
    match window_controls_drawn(fullscreen) {
        true => WINDOW_CONTROLS_W,
        false => 0.,
    }
}

impl Tty7App {
    pub fn for_workspace(
        id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::for_workspace_at(id, None, window, cx)
    }

    pub fn for_workspace_at(
        id: Option<WorkspaceId>,
        mut initial_cwd: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let restore = cx.global::<Config>().restore_session;
        let known = id.is_some_and(|id| WorkspaceStore::all(cx).get(id).is_some());
        let workspace = WorkspaceStore::claim(cx, id);
        let is_remote = WorkspaceStore::all(cx)
            .get(workspace)
            .is_some_and(|w| w.is_remote());
        // Tabs that exist on the machine are shown whatever the restore
        // setting says: that setting decides whether a window comes back at
        // launch, not whether an open one shows what is really in it. The
        // `else` arm below saves this window's session, and saving an empty
        // one over a live tree would erase it.
        let on_machine = id.is_some_and(|id| crate::ui::machine_mirror::machine_holds_tabs(cx, id));
        let hydrate = on_machine || (known && (restore || is_remote));
        let session = hydrate.then(Session::default);
        // A window that is about to pull its layout cannot also open the folder
        // the launch asked for as its first terminal — the pull would find a
        // window that already has a tab, decline to adopt into it, and push
        // that one tab back as the whole workspace. So the folder travels with
        // the hydration and becomes a tab once the layout is up.
        let open_after_hydrate = hydrate.then(|| initial_cwd.take()).flatten();
        let app = Self::with_session_at(Some(workspace), session, initial_cwd, window, cx);
        if hydrate {
            match open_after_hydrate {
                Some(cwd) => {
                    crate::ui::tree_sync::hydrate_window_then_open(cx, workspace, cwd);
                }
                None => crate::ui::tree_sync::hydrate_window_from_tree(cx, workspace),
            }
        } else {
            if !is_remote {
                crate::ui::tree_sync::mark_window_informed(cx, workspace);
            }
            app.save_session(cx);
        }
        Self::prompt_daemon_version_mismatch(window, cx);
        crate::ui::remote_connect::register(cx);
        crate::ui::remote_connect::sweep_wsl(cx);
        Self::prompt_remote_daemon_mismatch(window, cx);
        app.reopen_remote_at_startup(cx);
        app
    }

    /// Builds a new window holding an already-live tab (and any subagent child
    /// tabs belonging to it) detached from another window. No shell is spawned.
    pub(crate) fn for_detached_tab(
        workspace: WorkspaceId,
        tab: Tab,
        children: Vec<Tab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_remote = WorkspaceStore::all(cx)
            .get(workspace)
            .is_some_and(|w| w.is_remote());
        let mut app = Self::with_session_at(
            Some(workspace),
            Some(Session::default()),
            None,
            window,
            cx,
        );
        app.detached_from_tab = true;
        if !is_remote {
            crate::ui::tree_sync::mark_window_informed(cx, workspace);
        }
        app.seat_transferred_tabs(vec![(tab, children)], 0, 0, window, cx);
        app
    }

    /// Put a version-mismatched local server to the user, with no third way out.
    ///
    /// Both handshakes compare their version for equality and hang up on
    /// anything else — the pane protocol in `daemon::spawn::ensure_running`, the
    /// control dialect in `host::server`'s hello. So a server whose number
    /// disagrees cannot be talked round, and carrying on beside it is not a
    /// degraded mode but a broken one: panes still spawn while every
    /// machine-tree call is refused, which is how a window comes to open with no
    /// tabs and save none of the ones you make. This used to be offered as "Keep
    /// Shells", and taking it was indistinguishable from the bug.
    ///
    /// Restart or quit, then. Quitting is the half that destroys nothing: the
    /// server and every shell under it keep running, which is what makes it a
    /// real answer for someone who would rather go install the matching build
    /// than lose a session mid-flight.
    fn prompt_daemon_version_mismatch(window: &mut Window, cx: &mut Context<Self>) {
        let Some(mismatch) = crate::daemon::spawn::take_mismatched_daemon() else {
            return;
        };
        let ours = crate::daemon::protocol::PROTOCOL_VERSION;
        let detail = match &mismatch {
            DaemonMismatch::Protocol(Some(v)) => t_fmt(
                L10nKey::AppRestartServerMismatchDetail,
                &[
                    ("build", &v.build.to_string()),
                    ("protocol", &v.protocol.to_string()),
                    ("ours", &ours.to_string()),
                ],
            ),
            DaemonMismatch::Protocol(None) => t(L10nKey::AppRestartServerOldDetail).to_string(),
            // The handshake only reports disagreement, not direction, and a
            // daemon left behind by a newer build is as much a mismatch as one
            // left behind by an older. Calling that one "older" would be the
            // same wrong guess the remote path stopped making.
            DaemonMismatch::Dialect(refusal) => t_fmt(
                if refusal.peer < refusal.ours {
                    L10nKey::AppRestartServerDialectDetail
                } else {
                    L10nKey::AppRestartServerDialectNewerDetail
                },
                &[
                    ("build", &refusal.peer_build),
                    ("dialect", &refusal.peer.to_string()),
                    ("ours", &refusal.ours.to_string()),
                ],
            ),
        };
        // The one prompt here that does not use `confirm_answers`, because
        // neither answer is "leave it alone" — the app cannot carry on beside a
        // server it cannot speak to. With nothing safe to give Escape, this
        // keeps Quit at index 0 where Return lands: it arrives unasked at
        // launch, the moment a stray Return is most likely, and quitting loses
        // no sessions while restarting the server ends every one of them.
        let answer = window.prompt(
            PromptLevel::Warning,
            t(L10nKey::AppRestartServerTitle),
            Some(&detail),
            &[t(L10nKey::CmdQuitTty7), t(L10nKey::RestartServer)],
            cx,
        );
        cx.spawn(async move |this, cx| match answer.await {
            Ok(1) => {
                let _ = this.update_in(cx, |this, _window, cx| this.restart_daemon_confirmed(cx));
            }
            Ok(_) => {
                let _ = cx.update(|cx| cx.quit());
            }
            // Dismissed without an answer: the window went away before the
            // question was settled. Arm it again so the next window asks, rather
            // than letting the state this prompt exists to prevent slip through
            // the gap.
            Err(_) => crate::daemon::spawn::note_daemon_mismatch(mismatch),
        })
        .detach();
    }

    pub(crate) fn with_session(
        workspace: Option<WorkspaceId>,
        session: Option<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_session_at(workspace, session, None, window, cx)
    }

    fn with_session_at(
        workspace: Option<WorkspaceId>,
        session: Option<Session>,
        initial_cwd: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace = workspace.unwrap_or_default();
        let pane_ws = crate::ui::remote_workspace::pane_workspace_for(cx, workspace);
        let (
            font_size,
            line_height,
            font_family,
            font_family_bold,
            font_family_italic,
            font_fallbacks,
            font_features,
            terminal_cursor_style,
            terminal_scrollback_limit,
        ) = {
            let cfg = cx.global::<Config>();
            (
                cfg.font_size,
                cfg.line_height,
                cfg.font_family.clone(),
                cfg.font_family_bold.clone(),
                cfg.font_family_italic.clone(),
                cfg.font_fallbacks.clone(),
                cfg.font_features
                    .as_ref()
                    .map(crate::core::config::gpui_font_features),
                cfg.cursor_style,
                cfg.scrollback_limit,
            )
        };
        let sftp_panel = crate::ui::sftp::SftpPanelState::new(window, cx);
        let file_tree = crate::ui::file_tree::FileTreeState::new(window, cx);
        let editor = crate::ui::code_editor::EditorPanelState::new(window, cx);
        let mf_bind_host = cx.new(|cx| InputState::new(window, cx).default_value("127.0.0.1"));
        let mf_bind_port = cx.new(|cx| InputState::new(window, cx).placeholder("8080"));
        let mf_target_host = cx.new(|cx| InputState::new(window, cx).placeholder("127.0.0.1"));
        let mf_target_port = cx.new(|cx| InputState::new(window, cx).placeholder("80"));
        let mf_description = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::AppPlaceholderDescription))
        });
        let sidebar_width = cx.global::<Config>().sidebar_width;
        let right_panel_width = cx.global::<Config>().right_panel_width;
        let document_ratio = cx.global::<Config>().document_ratio;
        let right_panel_visible = cx.global::<Config>().right_panel_visible;
        let right_panel_tab = cx.global::<Config>().right_panel_tab;
        let scm_graph_expanded = cx.global::<Config>().scm_graph_expanded;
        let sidebar_collapsed = cx.global::<Config>().sidebar_collapsed;
        let config_watch = cx.observe_global_in::<Config>(window, |this, window, cx| {
            this.reload_from_config(window, cx)
        });
        cx.default_global::<crate::terminal::git_status::GitStatusCache>();
        let git_status_watch =
            cx.observe_global::<crate::terminal::git_status::GitStatusCache>(|this, cx| {
                this.maybe_refresh_diff_overlay(cx);
                this.right_panel_refresh_changes(cx);
                cx.notify();
            });
        let this = cx.weak_entity();
        let keystroke_watch = cx.intercept_keystrokes(move |_ev, _window, cx| {
            let _ = this.update(cx, |this, cx| this.dismiss_mod_hint(cx));
        });
        let activation_watch = cx.observe_window_activation(window, |this, window, cx| {
            this.dismiss_mod_hint(cx);
            this.set_link_modifier(false, cx);
            if window.is_window_active() {
                WorkspaceStore::focus(cx, this.workspace);
                this.refresh_git_status_all(cx);
            } else if this.sidebar_preview.cancel() {
                cx.notify();
            }
        });
        let this = cx.weak_entity();
        let appearance_watch = window.observe_window_appearance(move |window, cx| {
            crate::ui::theme::note_system_appearance(window, cx);
            if !cx.global::<Config>().theme_follow_system {
                return;
            }
            apply_theme(Some(window), cx);
            let _ = this.update(cx, |this, cx| {
                this.report_color_scheme_all(cx);
                this.rebuild_theme_editor(window, cx);
                this.sync_window_opacity_slider(window, cx);
                cx.notify();
            });
        });
        apply_theme(Some(window), cx);
        let reported_terminal_generation = cx
            .try_global::<crate::terminal::palette::ActivePalette>()
            .map_or(0, |palette| palette.generation);
        set_menus(cx);
        let mut startup_error: Option<gpui::SharedString> = None;
        let (tabs, active) = match session {
            None => match new_terminal(
                pane_ws.clone(),
                Some(workspace),
                font_size,
                initial_cwd,
                None,
                None,
                window,
                cx,
            ) {
                Ok(first) => (vec![Tab::new(Pane::leaf(first))], 0),
                Err(e) => {
                    log::error!("first terminal failed to start: {e}");
                    // The home screen is what a user sees when they have closed
                    // everything, and it used to be what they saw when tty7
                    // could not open anything — silently, on the very first
                    // launch, with the cause only in a log file.
                    startup_error = Some(gpui::SharedString::from(t_fmt(
                        L10nKey::AppOpenTerminalFailed,
                        &[("error", &e.to_string())],
                    )));
                    (Vec::new(), 0)
                }
            },
            some => {
                let (tabs, active, dropped) =
                    tabs_from_session(pane_ws.as_ref(), workspace, some, font_size, window, cx);
                if dropped > 0 {
                    startup_error = Some(gpui::SharedString::from(t_plural(
                        L10nKey::AppTabsNotRestored,
                        dropped,
                        &[],
                    )));
                }
                (tabs, active)
            }
        };
        let sidebar_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(crate::ui::i18n::L10nKey::SearchTabs))
        });
        let sidebar_search_sub =
            cx.subscribe_in(&sidebar_search, window, |_this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
        let todo_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索任务、编号…"));
        let todo_search_sub = cx.subscribe_in(&todo_search, window, |_this, _i, ev, _w, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let todo_compose = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .submit_on_enter(true)
                .placeholder("写下你的想法或问题…")
        });
        let todo_compose_sub =
            cx.subscribe_in(&todo_compose, window, |this, _i, ev, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.submit_todo_compose(window, cx),
                InputEvent::Change => {
                    this.todo_compose_error = None;
                    let value = this.todo_compose.read(cx).value().trim().to_string();
                    if value.is_empty() {
                        this.todo_compose_title = None;
                        if !this.todo_compose_kind_manual {
                            this.todo_compose_kind = None;
                        }
                    } else if !this.todo_compose_kind_manual && value.chars().count() >= 2 {
                        this.todo_compose_kind = Some(crate::ui::todo::infer_idea_kind(&value));
                    }
                    cx.notify();
                }
                _ => {}
            });
        let todo_compose_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("优化后的标题…"));
        let todo_compose_title_sub = cx.subscribe_in(
            &todo_compose_title_input,
            window,
            |this, _i, ev, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.submit_todo_compose(window, cx),
                InputEvent::Change => {
                    this.todo_compose_error = None;
                    let val = this.todo_compose_title_input.read(cx).value().to_string();
                    if this.todo_compose_title.is_some() {
                        this.todo_compose_title = Some(val.into());
                    }
                    cx.notify();
                }
                _ => {}
            },
        );
        let file_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(crate::ui::i18n::L10nKey::SearchFiles))
        });
        let file_search_sub = cx.subscribe_in(&file_search, window, |_this, _i, ev, _w, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut app = Self {
            terminal_tab: tabs.get(active).map(|tab| tab.tree_id.get()),
            tabs,
            active,
            font_size,
            line_height,
            font_family,
            font_family_bold,
            font_family_italic,
            font_fallbacks,
            font_features,
            terminal_cursor_style,
            terminal_scrollback_limit,
            _config_watch: config_watch,
            _keystroke_watch: keystroke_watch,
            _activation_watch: activation_watch,
            _git_status_watch: git_status_watch,
            _appearance_watch: appearance_watch,
            reported_terminal_generation,
            palette: None,
            palette_exit: None,
            palette_motion_gen: 0,
            palette_sub: None,
            theme_preview_restore: None,
            closed: Vec::new(),
            dismissed_subagent_runs: Default::default(),
            recent_sessions: Vec::new(),
            recent_selected: None,
            recent_project_filter: None,
            recent_cache: None,
            recent_refresh_inflight: false,
            recent_refresh_dirty: false,
            sidebar_usage: Default::default(),
            sidebar_recent_scroll: gpui::ScrollHandle::new(),
            sidebar_group_fold: std::collections::HashMap::new(),
            renaming: None,
            worktree_prompt: None,
            maximized: None,
            zoom_motion: None,
            theme_reveal: None,
            theme_reveal_gen: 0,
            reveal_origin: None,
            pane_layout_motion: None,
            pane_layout_gen: 0,
            pane_focus_motion: None,
            mod_hint_badges: false,
            mod_hint_gen: 0,
            activate_tail_pending: false,
            activate_tail_generation: 0,
            activate_refresh_roots: false,
            terminal_activation_frames_left: None,
            terminal_focus_leaf: None,
            terminal_focus_from: None,
            activate_after_wake: None,
            close_after_wake: None,
            record_gen: 0,
            home_focus: cx.focus_handle(),
            todo_open: false,
            recent_open: false,
            todo_focus: cx.focus_handle(),
            todo_search,
            _todo_search_sub: todo_search_sub,
            todo_compose_open: false,
            todo_compose,
            _todo_compose_sub: todo_compose_sub,
            todo_compose_title_input,
            _todo_compose_title_sub: todo_compose_title_sub,
            todo_compose_kind: None,
            todo_compose_kind_manual: false,
            todo_compose_priority: None,
            todo_compose_error: None,
            todo_compose_title: None,
            todo_compose_busy: false,
            todo_compose_polishing: false,
            todo_compose_polish_gen: 0,
            todo_compose_polish_cancel: None,
            todo_project: None,
            todo_ideas: Vec::new(),
            todo_ui: Default::default(),
            pane_picker: None,
            home_cursor_on: true,
            activity_clock: cx.new(|_| Default::default()),
            render_sequence: 0,
            #[cfg(test)]
            sidebar_motion_for_test: Cell::new(None),
            sidebar_row_motion: Rc::new(Default::default()),
            shells: ShellInventory::default(),
            shells_host: HostId::LOCAL,
            loopback_panel: LoopbackForwardPanelState {
                form_pane_id: None,
                managed: Vec::new(),
                mf_kind: crate::daemon::protocol::SshForwardKind::Local,
                mf_bind_host,
                mf_bind_port,
                mf_target_host,
                mf_target_port,
                mf_description,
                mf_editing: None,
                mf_error: None,
                mf_subs: Vec::new(),
                mf_advanced: false,
            },
            sftp_panel,
            right_panel: Default::default(),
            github: Default::default(),
            scm: crate::ui::scm::ScmPanelState {
                graph: crate::ui::scm::GraphState {
                    expanded: scm_graph_expanded,
                    ..Default::default()
                },
                ..Default::default()
            },
            diff_probes_inflight: Default::default(),
            diff_probes_restale: Default::default(),
            file_tree,
            editor,
            sidebar_width: Rc::new(Cell::new(sidebar_width)),
            sidebar_dragging: Rc::new(Cell::new(false)),
            sidebar_width_drag: Rc::new(Cell::new(None)),
            sidebar_width_follow: Rc::new(RefCell::new(None)),
            sidebar_ideal: Rc::new(Cell::new(sidebar_width)),
            sidebar_width_spring: Rc::new(RefCell::new(None)),
            sidebar_width_hover: Rc::new(Cell::new(false)),
            sidebar_width_fit: Rc::new(RefCell::new(None)),
            subagent_view_pos: Rc::new(Cell::new(None)),
            subagent_view_drag: Rc::new(Cell::new(None)),
            subagent_view_esc: None,
            subagent_side_esc: None,
            subagent_side_window: Rc::new(Cell::new(None)),
            subagent_view_window: Rc::new(Cell::new(None)),
            settings_row_width: Cell::new(f32::MAX),
            settings_viewport_w: Cell::new(f32::MAX),
            settings_hit_anchored: Cell::new(false),
            last_settings_location: (SettingsSection::General, gpui::point(px(0.), px(0.))),
            right_panel_width: Rc::new(Cell::new(right_panel_width)),
            right_panel_dragging: Rc::new(Cell::new(false)),
            document_ratio: Rc::new(Cell::new(document_ratio)),
            document_dragging: Rc::new(Cell::new(false)),
            right_panel_visible,
            right_panel_tab,
            sidebar_collapsed,
            sidebar_scroll: gpui::ScrollHandle::new(),
            reorder: Rc::new(RefCell::new(None)),
            pane_drag: Rc::new(RefCell::new(None)),
            tab_merge: Cell::new(None),
            pane_detach: Cell::new(None),
            cross_window_drop: Cell::new(None),
            live_bounds: window.bounds(),
            live_scale_factor: window.scale_factor(),
            detached_from_tab: false,
            window_drag_watching: Rc::new(Cell::new(false)),
            strip_slots: Rc::new(RefCell::new(Vec::new())),
            strip_selection: Cell::new(Default::default()),
            strip_tab_rects: Rc::new(RefCell::new(std::collections::HashMap::new())),
            strip_chips_origin_x: Rc::new(Cell::new(None)),
            chip_exit: None,
            chip_exit_generation: 0,
            #[cfg(test)]
            chip_motion_for_test: Cell::new(None),
            sidebar_slots: Rc::new(RefCell::new(Vec::new())),
            sidebar_release: Cell::new(None),
            sidebar_stable_tops: Rc::new(RefCell::new(std::collections::HashMap::new())),
            sidebar_group_slots: Rc::new(RefCell::new(Vec::new())),
            sidebar_divider: Rc::new(Cell::new(None)),
            sidebar_preview: Default::default(),
            sidebar_groups: Default::default(),
            pane_area: Rc::new(Cell::new(None)),
            pane_edges: Rc::new(Cell::new(None)),
            pane_viewport: Rc::new(Cell::new(None)),
            model_menu_open: false,
            model_route_states: Default::default(),
            model_selection_intent: Default::default(),
            model_route_epoch: 0,
            pending_pane_commands: Default::default(),
            think_menu_open: false,
            menu_anim_gen: 0,
            model_menu_gen: 0,
            think_menu_gen: 0,
            model_menu_at: None,
            think_menu_at: None,
            menu_fades: Vec::new(),
            model_trigger_bounds: Rc::new(Cell::new(None)),
            think_trigger_bounds: Rc::new(Cell::new(None)),
            model_menu_scroll: gpui::ScrollHandle::new(),
            model_menu_search: None,
            _model_menu_search_sub: None,
            model_menu_active_index: 0,
            model_collapsed_providers: RefCell::new(std::collections::HashSet::new()),
            model_collapsed_gens: RefCell::new(std::collections::HashMap::new()),
            sidebar_motion: None,
            sidebar_selection: Cell::new(Default::default()),
            sidebar_motion_gen: 0,
            panel_anim_gen: 0,
            right_panel_motion: None,
            right_panel_motion_gen: 0,
            subagent_sides: RefCell::new(std::collections::HashMap::new()),
            subagent_page: None,
            #[cfg(test)]
            aside_motion_for_test: Cell::new(false),
            split_confirmation: None,
            split_confirmation_gen: 0,
            sidebar_reveal: Rc::new(Cell::new(None)),
            sidebar_chrome_hover: Rc::new(Cell::new(false)),
            sidebar_search,
            _sidebar_search_sub: sidebar_search_sub,
            file_search,
            _file_search_sub: file_search_sub,
            settings: None,
            settings_window: None,
            ssh_prompt: crate::ui::ssh_prompt::SshPromptState::new(cx),
            sidebar_close_confirm: None,
            top_tab_close_confirm: None,
            close_prompt_open: false,
            group_rename: None,
            window_bounds: window_bounds_to_remember(window),
            workspace,
            window_title: std::cell::RefCell::new(String::new()),
            connect: None,
            pending_create: None,
            parked_create: None,
            startup_error,
        };
        if !cfg!(test) && crate::ui::windows::WindowRegistry::count(cx) == 0 {
            #[cfg(target_os = "windows")]
            {
                crate::ui::agent_ask_notification::init(cx);
                crate::ui::agent_ask_center::init(cx);
            }
            crate::ui::tray::init(cx);
        }
        app.refresh_shells(cx);
        if !cfg!(test) {
            crate::ui::model_bar::watch_model_routes(cx);
        }
        cx.on_app_quit(|app, cx| {
            app.save_session(cx);
            crate::core::window_state::WindowState::from_bounds(app.window_bounds).save();
            async move {}
        })
        .detach();

        cx.observe_window_bounds(window, |this, window, cx| {
            let previous = this.live_bounds;
            this.window_bounds = window_bounds_to_remember(window);
            this.on_window_bounds_moved(previous, window, cx);
        })
        .detach();

        // The home page's cursor, on the terminal's own schedule. It ticks
        // whether or not the page is up — a timer that wakes twice a second to
        // compare a `Vec`'s length against zero costs nothing — but only asks
        // for a frame when the page is the thing on screen. A working tab's
        // badge needs none of this: it spins on the frame clock now, so nothing
        // outside this loop has to wake to make it move.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(HOME_CURSOR_BLINK_MS))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        if this.tabs.is_empty() {
                            this.home_cursor_on = !this.home_cursor_on;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let weak_app = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            if let Some(app) = weak_app.upgrade() {
                app.update(cx, |app, cx| app.prepare_window_close(cx));
            }
            true
        });

        app.focus_active(window, cx);
        app.refresh_recent_sessions(cx);
        app.refresh_recent_ideas(cx);
        app.start_usage_poller(cx);
        app
    }

    pub(crate) fn recent_workspace_key(&self, cx: &gpui::App) -> Option<std::path::PathBuf> {
        if !matches!(
            crate::terminal::PaneRoute::for_workspace(self.window_workspace(cx).as_ref()),
            crate::terminal::PaneRoute::Local
        ) {
            return None;
        }
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.pane.terminals().into_iter().next())
            .and_then(|leaf| leaf.read(cx).effective_cwd())
            .map(|cwd| cwd.to_path_buf())
    }

    pub(crate) fn show_recent_conversations(
        &mut self,
        rows: Vec<crate::ui::recent_sessions::RecentConversation>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = self.recent_sessions != rows;
        self.recent_sessions = rows;
        // A selection is only meaningful while its row is on the list.
        if self
            .recent_selected
            .as_deref()
            .is_some_and(|key| !self.recent_sessions.iter().any(|row| row.key() == key))
        {
            self.recent_selected = None;
            changed = true;
        }
        // So is a project filter: once the last conversation in that project
        // is gone, the pill goes with it and the list goes back to every
        // project rather than showing nothing.
        if self
            .recent_project_filter
            .as_deref()
            .is_some_and(|project| {
                !self
                    .recent_sessions
                    .iter()
                    .any(|row| row.project_name().as_deref() == Some(project))
            })
        {
            self.recent_project_filter = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn invalidate_recent_sessions(&mut self, cx: &mut Context<Self>) {
        self.recent_cache = None;
        self.refresh_recent_sessions(cx);
        self.refresh_usage_summary(cx);
    }

    /// Scans both agent stores and shows the result.
    ///
    /// The list has one scope — the whole machine — so there is one cache entry
    /// and one scan in flight at a time. While a scan is running the rows
    /// already on screen stay put instead of blanking: the previous list is
    /// closer to the truth than an empty one.
    pub(crate) fn refresh_recent_sessions(&mut self, cx: &mut Context<Self>) {
        // Tests build the list through `show_recent_conversations`. Scanning
        // the developer's real history there would make every row assertion
        // depend on the machine that runs it; the scanner itself is covered by
        // its own tests in `recent_sessions`.
        if cfg!(test) {
            return;
        }
        let now = std::time::Instant::now();
        if let Some((cached_at, rows)) = &self.recent_cache
            && crate::ui::recent_sessions::cache_is_fresh(*cached_at, now)
        {
            let rows = rows.clone();
            self.show_recent_conversations(rows, cx);
            return;
        }
        if self.recent_refresh_inflight {
            self.recent_refresh_dirty = true;
            return;
        }
        self.recent_refresh_inflight = true;
        cx.spawn(async move |this, cx| {
            let rows = cx
                .background_spawn(async move { crate::ui::recent_sessions::scan_history() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.recent_refresh_inflight = false;
                let dirty = std::mem::take(&mut app.recent_refresh_dirty);
                if dirty {
                    // Something changed under the scan; the rows it read are
                    // already stale, so they are dropped rather than shown.
                    app.refresh_recent_sessions(cx);
                    return;
                }
                app.recent_cache = Some((std::time::Instant::now(), rows.clone()));
                app.show_recent_conversations(rows, cx);
            });
        })
        .detach();
    }

    /// Reads `~/.emma/ideas` into the Inbox. The store is user-level, so it is
    /// not cached per workspace: the scan is cheap (a handful of small
    /// Markdown files) and always reads what the runtime last wrote.
    pub(crate) fn refresh_recent_ideas(&mut self, cx: &mut Context<Self>) {
        // The Inbox reads the same store; its tasks feed the sidebar badge,
        // so they are kept current even while the workbench is closed.
        self.todo_refresh(cx);
        cx.spawn(async move |this, cx| {
            let ideas = cx
                .background_spawn(async move { crate::ui::ideas::scan_ideas(None) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.todo_ideas = ideas;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn select_recent_session(&mut self, key: String, cx: &mut Context<Self>) {
        self.recent_selected = Some(key);
        cx.notify();
    }

    /// Narrows the list to one project's conversations, or to every project
    /// when `None`; the filter row's "全部项目" pill and the project pills all
    /// come through here.
    pub(crate) fn select_recent_project(
        &mut self,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.recent_project_filter == project {
            return;
        }
        self.recent_project_filter = project;
        cx.notify();
    }

    fn recent_conversation(
        &self,
        key: &str,
    ) -> Option<crate::ui::recent_sessions::RecentConversation> {
        self.recent_sessions
            .iter()
            .find(|row| row.key() == key)
            .cloned()
    }

    // The conversation's own workspace, plus where in the tab strip the new
    // tab belongs. Resolved before `active` changes, so the reused group is
    // the one the reader was looking at.
    fn recent_spawn_context(
        &self,
        cwd: std::path::PathBuf,
    ) -> (std::path::PathBuf, Option<GroupId>, Option<AutoKey>) {
        match self.tabs.get(self.active) {
            Some(tab) => (cwd, tab.group.get(), tab.auto_group.borrow().clone()),
            None => (cwd, None, None),
        }
    }

    /// The tab holding this conversation right now, and what its agent is
    /// doing, when a past conversation is also one of the tabs on screen.
    ///
    /// A rescan cannot tell a resumed session from one still running, so the
    /// page asks the tabs: only a pane whose agent names this exact session
    /// counts, and only the agent that owns the row. Returns `None` for the
    /// overwhelming majority of rows, which are history and nothing more.
    pub(crate) fn live_session(
        &self,
        agent: crate::core::cli_agent::CLIAgent,
        session: &str,
        cx: &App,
    ) -> Option<(usize, crate::core::cli_agent::AgentStatus)> {
        self.tabs.iter().enumerate().find_map(|(index, tab)| {
            tab.pane.terminals().into_iter().find_map(|leaf| {
                let view = leaf.read(cx);
                if view.status_agent() != Some(agent) {
                    return None;
                }
                let state = view.agent_session()?;
                (state.session_id.as_deref() == Some(session)).then_some((index, state.status))
            })
        })
    }

    /// What the 继续 button does: a conversation that is still being worked on
    /// is already on screen, so it goes to that tab; anything else is history,
    /// and continuing it means resuming it in a new one.
    pub(crate) fn continue_recent_session(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self.recent_conversation(&key).and_then(|conversation| {
            self.live_session(conversation.agent, &conversation.session_id, cx)
        });
        match live {
            Some((index, status)) if continue_jumps(status) => {
                self.select_recent_session(key, cx);
                self.activate(index, window, cx);
            }
            _ => self.open_recent_session(key, window, cx),
        }
    }

    /// Resumes a past conversation in a new tab, in the workspace it was held
    /// in. Pi continues from tty7's own bundled runtime; Claude Code continues
    /// from the `claude` on the pane's PATH.
    pub(crate) fn open_recent_session(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation) = self.recent_conversation(&key) else {
            return;
        };
        let Some(args) = crate::ui::recent_sessions::resume_arguments(&conversation) else {
            window.push_notification(t(L10nKey::AppReopenTabFailed), cx);
            return;
        };
        let Some(cwd) = conversation.cwd.clone().filter(|_| conversation.can_open()) else {
            window.push_notification(t(L10nKey::AppReopenTabFailed), cx);
            return;
        };
        if !matches!(
            crate::terminal::PaneRoute::for_workspace(self.window_workspace(cx).as_ref()),
            crate::terminal::PaneRoute::Local
        ) {
            window.push_notification(t(L10nKey::AppReopenTabFailed), cx);
            return;
        }
        if !self.guard_local_spawn(window, cx) {
            return;
        }
        let launch = match conversation.agent {
            crate::core::cli_agent::CLIAgent::Pi => {
                let Some(launch) = ManagedPiLaunch::bundled(args, window, cx) else {
                    return;
                };
                launch
            }
            crate::core::cli_agent::CLIAgent::Claude => ManagedPiLaunch::external("claude", args),
            // `resume_arguments` has already refused anything else.
            _ => return,
        };
        let (cwd, group, auto) = self.recent_spawn_context(cwd);
        let pane = match new_terminal(
            self.window_workspace(cx),
            Some(self.workspace),
            self.font_size,
            Some(cwd),
            None,
            Some(managed_pi_default_shell(cx)),
            window,
            cx,
        ) {
            Ok(pane) => pane,
            Err(error) => {
                window.push_notification(
                    t_fmt(
                        L10nKey::AppOpenTerminalFailed,
                        &[("error", &error.to_string())],
                    ),
                    cx,
                );
                return;
            }
        };
        self.startup_error = None;
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        let new_tab = Tab::new(Pane::leaf(pane));
        new_tab.group.set(group);
        *new_tab.auto_group.borrow_mut() = auto;
        self.tabs.insert(insert_at, new_tab);
        self.active = insert_at;
        self.todo_open = false;
        let slot = self.tabs[insert_at]
            .pane
            .leaves()
            .into_iter()
            .next()
            .unwrap();
        self.run_when_pane_lands(&slot, launch, window, cx);
        self.focus_active(window, cx);
        self.refresh_recent_sessions(cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn save_session(&self, cx: &mut App) {
        for view in self.tabs.iter().flat_map(|tab| tab.pane.terminals()) {
            let Some(owner) = view.read(cx).owner_workspace() else {
                continue;
            };
            if owner != self.workspace {
                log::error!(
                    "save_session: window of workspace {} is recording pane {} \
                     that was created for workspace {owner} — cross-workspace \
                     write detected, please report this",
                    self.workspace,
                    view.read(cx).pane_id,
                );
            }
        }
        WorkspaceStore::record_geometry(
            cx,
            self.workspace,
            WindowState::from_bounds(self.window_bounds),
        );
        crate::ui::tree_sync::sync_window(self, cx);
    }

    pub(crate) fn detach_workspace(&self, cx: &mut App) {
        // A subagent child is not in the machine tree, so nothing else will
        // ever reclaim its PTY once this window is gone. Kill them here.
        for tab in self.tabs.iter().filter(|tab| tab.subagent_of.is_some()) {
            for leaf in tab.pane.terminals() {
                kill_pane_off_thread(leaf.read(cx).pane_route(), leaf.read(cx).pane_id, cx);
            }
        }
        self.save_session(cx);
        let answered = WorkspaceStore::machine_is_connected(cx, self.workspace);
        if self.tabs.is_empty()
            && answered
            && crate::ui::tree_sync::workspace_is_disposable(cx, self.workspace)
        {
            crate::ui::tree_sync::fire_workspace_op(cx, self.workspace, |ws| {
                tty7_core::daemon::control::ControlRequest::WorkspaceRemove { workspace: ws }
            });
            WorkspaceStore::remove(cx, self.workspace);
        } else {
            WorkspaceStore::close_window(cx, self.workspace);
        }
        crate::ui::windows::WindowRegistry::unregister(cx, self.workspace);
        crate::ui::tree_sync::forget(cx, self.workspace);
        crate::ui::windows::refresh_menu(cx);
    }

    fn prepare_window_close(&self, cx: &mut App) {
        let last_window = crate::ui::windows::WindowRegistry::count(cx) <= 1;
        self.detach_workspace(cx);
        if last_window {
            // With a tray icon, closing the last window retires to the
            // tray: the daemon stays reachable (show / quit-and-stop)
            // instead of being orphaned behind a dead icon. Without one
            // the app quits — the only way it stays visible at all.
            //
            // The icon has to actually be up, not merely asked for: the
            // backend can fail for the whole run (a Linux session with no
            // StatusNotifier host), and retiring into an icon that never
            // appeared leaves a process with no window and no tray — no
            // way back in, and the daemon still held.
            let retire_to_tray =
                cx.global::<Config>().show_tray_icon && crate::ui::tray::icon_is_up();
            if !retire_to_tray {
                cx.spawn(async move |cx| {
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
        }
    }

    pub(crate) fn close_window(&self, window: &mut Window, cx: &mut App) {
        self.prepare_window_close(cx);
        window.remove_window();
    }

    /// Trades this window's workspace for another one. `None` starts a fresh
    /// workspace here rather than opening one in a new window.
    pub(crate) fn switch_workspace(
        &mut self,
        id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.workspace;
        if id == Some(previous) {
            return;
        }
        if self.tabs.is_empty() && crate::ui::tree_sync::workspace_is_disposable(cx, previous) {
            crate::ui::tree_sync::fire_workspace_op(cx, previous, |ws| {
                tty7_core::daemon::control::ControlRequest::WorkspaceRemove { workspace: ws }
            });
            WorkspaceStore::remove(cx, previous);
        } else if self.tabs.is_empty() {
            WorkspaceStore::close_window(cx, previous);
        } else {
            self.save_session(cx);
            WorkspaceStore::close_window(cx, previous);
        }
        crate::ui::tree_sync::forget(cx, previous);

        let claimed = WorkspaceStore::claim(cx, id);
        crate::ui::windows::WindowRegistry::rebind(cx, previous, claimed);
        crate::ui::remote_workspace::RemoteLinks::supervise(cx, claimed);
        // Forgotten on the way in as well as on the way out. `adopt_workspace`
        // puts the empty session up before the pull below orders the real one,
        // and it saves what it put up: a window showing nothing, syncing
        // against whatever this workspace was left Primed and informed with
        // the last time it was visited, which is a Full diff that closes every
        // tab on the machine (#716). Arriving speaks for nothing until a pull
        // says otherwise.
        crate::ui::tree_sync::forget(cx, claimed);
        self.adopt_workspace(claimed, Session::default(), window, cx);
        // This method runs under the app's own update lease, so the tabs the
        // pull must see are the ones just adopted here — reading the app back
        // out of `cx` (as `tabs_on_screen` would) is an abort in gpui.
        let showing = self.tabs.iter().map(|t| t.tree_id.get()).collect();
        crate::ui::tree_sync::hydrate_window_with_tabs(cx, claimed, showing);
    }

    pub(crate) fn adopt_workspace(
        &mut self,
        id: WorkspaceId,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rebuild_workspace(id, session, None, window, cx);
    }

    pub(crate) fn adopt_sleep_recovery(
        &mut self,
        id: WorkspaceId,
        host: HostId,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rebuild_workspace(id, session, Some(host), window, cx);
    }

    fn rebuild_workspace(
        &mut self,
        id: WorkspaceId,
        session: Session,
        recovery_host: Option<HostId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_host = self.spawn_host(cx);
        let preserve_editors = self.workspace == id && recovery_host == Some(previous_host);
        let focused_editor = preserve_editors
            .then(|| self.tab_code())
            .flatten()
            .filter(|code| code.visible)
            .and_then(|code| code.active_file())
            .map(|file| file.input.focus_handle(cx))
            .filter(|focus| focus.is_focused(window));
        if preserve_editors {
            // A definition request belongs to the old view, even if its
            // editor entity survives and is focused again below.
            self.cancel_editor_definition();
        }
        self.workspace = id;
        self.rebind_host(previous_host, cx);
        self.refresh_shells(cx);
        let font_size = self.font_size;
        let pane_ws = self.window_workspace(cx);
        let (mut tabs, active, dropped) = tabs_from_session(
            pane_ws.as_ref(),
            self.workspace,
            Some(session),
            font_size,
            window,
            cx,
        );
        if dropped > 0 {
            window.push_notification(t_plural(L10nKey::AppTabsNotRestored, dropped, &[]), cx);
        }
        // A subagent child is not in the machine tree, so it cannot be rebuilt
        // by the new session: carrying the old tabs over would leave its PTY
        // running with no row, and the fresh session would open another Pi on
        // the same file. Kill the children before the list is replaced.
        let orphaned: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, tab)| tab.subagent_of.is_some().then_some(i))
            .rev()
            .collect();
        for child in orphaned {
            self.discard_subagent_child(child, cx);
        }
        if preserve_editors {
            // The tree owns the tab list. Only move editor state onto tabs
            // that actually rebuilt; don't carry over old Tab or pane state.
            let mut editors: std::collections::HashMap<_, _> = self
                .tabs
                .iter_mut()
                .filter_map(|tab| tab.code.take().map(|code| (tab.tree_id.get(), code)))
                .collect();
            for tab in &mut tabs {
                tab.code = editors.remove(&tab.tree_id.get());
            }
            if tabs.iter().any(|tab| tab.code.is_some()) {
                for leaf in tabs.iter().flat_map(|tab| tab.pane.leaves()) {
                    if let PaneSlot::Connecting(pending) = leaf {
                        pending.update(cx, |pane, _| pane.preserve_editor_focus_on_land = true);
                    }
                }
            }
        }
        self.tabs = tabs;
        self.active = active;
        self.maximized = None;
        self.cancel_wake_activation();
        self.close_after_wake = None;
        if preserve_editors {
            self.editor_rebuild_watcher(cx);
        }
        self.save_session(cx);
        crate::ui::windows::refresh_menu(cx);
        if let Some(focus) = focused_editor
            && self.settings.is_none()
            && !self.todo_open
            && self
                .tabs
                .get(self.active)
                .is_some_and(|tab| !tab.is_asleep())
            && let Some(file) = self.tab_code().and_then(|code| code.active_file())
            && file.input.focus_handle(cx) == focus
        {
            self.sync_window_title(window, cx);
            window.focus(&focus, cx);
        } else {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(st) = self.closed.pop() else {
            return;
        };
        let pane_ws = self.window_workspace(cx);
        let alive = alive_panes_on(&crate::terminal::PaneRoute::for_workspace(pane_ws.as_ref()));
        let Some(pane) = session_to_pane(
            pane_ws.as_ref(),
            self.workspace,
            &st.pane,
            alive.as_ref(),
            self.font_size,
            window,
            cx,
        ) else {
            window.push_notification(t(L10nKey::AppReopenTabFailed), cx);
            self.closed.push(st);
            return;
        };
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        self.tabs.insert(
            insert_at,
            Tab {
                pane,
                born: next_tab_born(),
                name: st.name,
                last_focused: None,
                zoomed: None,
                diff_overlay: None,
                code: None,
                overlay_top: OverlayTop::default(),
                document_layout: None,
                group: std::cell::Cell::new(st.group),
                auto_group: std::cell::RefCell::new(st.last_auto),
                // Reopened here, so it is this window's new tab: walking into
                // a pinned folder files it there like any other.
                folder_watch: std::cell::Cell::new(crate::core::group_key::EntryWatch::fresh()),
                subagent_view: None,
                subagent_of: None,
                tree_id: std::cell::Cell::new(tty7_core::core::machine::TabId::new()),
                focus_origin: Default::default(),
                asleep: None,
            },
        );
        self.active = insert_at;
        self.todo_open = false;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn owns_leaf(&self, leaf_id: u64) -> bool {
        self.tabs.iter().any(|t| {
            t.pane
                .leaves()
                .iter()
                .any(|l| l.entity_id().as_u64() == leaf_id)
        })
    }

    pub(crate) fn agent_rows(&self, cx: &App) -> Vec<crate::ui::tray::AgentRow> {
        use crate::core::cli_agent::AgentStatus;
        let now_ms = crate::core::config::unix_now().saturating_mul(1000);
        let mut agents = Vec::new();
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                let view = leaf.read(cx);
                let Some(agent) = view.status_agent() else {
                    continue;
                };
                let session = view.agent_session();
                let status = session.as_ref().map_or(AgentStatus::Idle, |s| s.status);
                let since_ms = session.as_ref().and_then(|s| s.since_ms);
                let waited = session
                    .as_ref()
                    .filter(|s| s.status == AgentStatus::Waiting)
                    .and_then(|s| s.status_age_secs(now_ms))
                    .map(crate::ui::home::waiting_for);
                let dir = view
                    .cwd()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
                let branch = view.git_status(cx).map(|g| g.branch);
                let detail = match (dir, branch) {
                    (Some(dir), Some(branch)) => format!("{dir} @ {branch}"),
                    (Some(dir), None) => dir,
                    (None, _) => String::new(),
                };
                agents.push(crate::ui::tray::AgentRow {
                    leaf_id: leaf.entity_id().as_u64(),
                    agent,
                    status,
                    detail,
                    since_ms,
                    unread: view.agent_result_unread(),
                    waited,
                });
            }
        }
        agents
    }

    /// Reveal the agent pane that has been waiting on the user longest, or
    /// the next one after the focused pane on a repeated press
    /// ([`crate::ui::tray::next_needing_attention`]). Every open window's
    /// agents count, the same set the tray menu lists, and one in another
    /// window is revealed there the way a tray pick would.
    pub(crate) fn focus_next_agent_needing_attention(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // In window order, so ties break the same way whichever window the
        // press lands in. This window's own rows are read from `self`: its
        // entity is mid-update and cannot be read through the registry.
        let me = cx.entity_id();
        let mut rows = Vec::new();
        let mut seen_self = false;
        for (_, weak) in crate::ui::windows::WindowRegistry::open_windows(cx) {
            let Some(app) = weak.upgrade() else { continue };
            if app.entity_id() == me {
                seen_self = true;
                rows.extend(self.agent_rows(cx));
            } else {
                rows.extend(app.read(cx).agent_rows(cx));
            }
        }
        if !seen_self {
            rows.extend(self.agent_rows(cx));
        }
        let current = self
            .focused_leaf(window, cx)
            .map(|leaf| leaf.entity_id().as_u64());
        let Some(leaf_id) = crate::ui::tray::next_needing_attention(&rows, current) else {
            window.push_notification(t(L10nKey::AppNoAgentNeedsAttention), cx);
            return;
        };
        if self.owns_leaf(leaf_id) {
            self.handle_tray_action(
                crate::ui::tray::TrayAction::RevealPane { leaf_id },
                window,
                cx,
            );
        } else {
            cx.defer(move |cx| crate::ui::tray::reveal_pane(leaf_id, cx));
        }
    }

    pub(crate) fn handle_tray_action(
        &mut self,
        action: crate::ui::tray::TrayAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::tray::TrayAction;
        fn surface_window(window: &mut Window, cx: &mut App) {
            cx.activate(true);
            window.activate_window();
        }
        match action {
            TrayAction::ShowWindow => surface_window(window, cx),
            TrayAction::RevealPane { leaf_id } => {
                self.reveal_pane(leaf_id, window, cx);
                surface_window(window, cx);
            }
            TrayAction::SetNotifyMode(mode) => self.set_notify_mode(mode, cx),
            TrayAction::OpenSettings => {
                surface_window(window, cx);
                // Opens it, or brings its window forward — never shuts it.
                if self.settings.is_none() || self.settings_window.is_some() {
                    self.toggle_settings(window, cx);
                }
            }
            TrayAction::CheckForUpdates => {
                surface_window(window, cx);
                self.check_for_updates_now(window, cx);
            }
            // One exit path with one meaning: quit the app and stop the server
            // (after the confirmation that protects running shells). Closing
            // the window is the keep-everything exit — it retires to the tray.
            TrayAction::Quit => self.quit_stop_sessions(window, cx),
        }
    }

    fn quit_stop_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.activate(true);
        window.activate_window();
        let answer = window.prompt(
            PromptLevel::Warning,
            t(crate::ui::i18n::L10nKey::QuitStopServerTitle),
            Some(t(crate::ui::i18n::L10nKey::QuitStopServerBody)),
            &crate::ui::confirm_answers(
                t(crate::ui::i18n::L10nKey::QuitAndStop),
                t(crate::ui::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn(async move |_this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            cx.background_spawn(async { crate::daemon::spawn::stop() })
                .await;
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    pub(crate) fn restart_window_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = WorkspaceStore::remote_ref(cx, self.workspace) else {
            self.restart_daemon(window, cx);
            return;
        };
        let target = remote.target.clone();
        let label = crate::ui::remote_connect::route_label(cx, &remote);
        if !target.hosts_our_server() {
            window.push_notification(
                t_fmt(L10nKey::AppRestartServerNoServer, &[("label", &label)]),
                cx,
            );
            return;
        }
        // A server the other side of a dialect bump has nothing to restart
        // *into*: the binary this build launches was never installed over
        // there, and the installer now refuses rather than killing the one
        // that is running. Updating is the move that works, so offer that,
        // under its own name and with its own warning about ending sessions.
        if let Some(crate::ui::remote_workspace::RemoteStatus::ServerMismatch(refusal)) =
            self.remote_status(cx)
        {
            let action = crate::ui::remote_workspace::mismatch_action_key(&refusal);
            self.confirm_replace_remote_server(target, label, action, window, cx);
            return;
        }
        self.confirm_restart_remote_server(target, label, window, cx);
    }

    /// The palette's "Update tty7 server" for this computer. The app bundle
    /// already carries the new server, so updating it is restarting onto this
    /// build — the same restart, with the same confirmation, as everywhere
    /// else. Only when the running server is already this build is there
    /// nothing to do, and then the user is told so rather than asked to end
    /// their shells for no change.
    fn update_local_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::daemon::spawn::local_daemon_is_this_build() {
            window.push_notification(
                t_fmt(
                    L10nKey::AppLocalServerAlreadyCurrent,
                    &[("build", env!("CARGO_PKG_VERSION"))],
                ),
                cx,
            );
            return;
        }
        self.restart_daemon(window, cx);
    }

    /// The same for the machine this window's workspace lives on. The palette
    /// only offers it there, but the row can outlive a workspace switch, so the
    /// checks are made again rather than trusted.
    fn update_window_remote_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = WorkspaceStore::remote_ref(cx, self.workspace) else {
            self.update_local_server(window, cx);
            return;
        };
        let target = remote.target.clone();
        let label = crate::ui::remote_connect::route_label(cx, &remote);
        if !target.hosts_our_server() {
            window.push_notification(
                t_fmt(L10nKey::AppRestartServerNoServer, &[("label", &label)]),
                cx,
            );
            return;
        }
        self.confirm_update_remote_server(target, label, window, cx);
    }

    pub(crate) fn restart_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Two different actions wearing one name. Where the service can rewrite
        // itself in place, nothing in a pane is interrupted and promising the
        // user a bloodbath would be a lie that costs them the feature; where it
        // cannot, every running command really does end, and that is the one
        // thing they need to be told before they agree.
        let in_place =
            crate::daemon::spawn::local_daemon_supports(crate::daemon::protocol::FEATURE_HANDOFF);
        let answer = window.prompt(
            PromptLevel::Warning,
            t(L10nKey::AppRestartServerTitle),
            Some(t(if in_place {
                L10nKey::AppRestartServerBodyInPlace
            } else {
                L10nKey::AppRestartServerBody
            })),
            &crate::ui::confirm_answers(
                t(L10nKey::AppRestart),
                t(crate::ui::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let _ = this.update_in(cx, |this, _window, cx| this.restart_daemon_confirmed(cx));
        })
        .detach();
    }

    fn restart_daemon_confirmed(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if this
                .update_in(cx, |this, _window, cx| {
                    this.save_session(cx);
                    this.maximized = None;
                    this.tabs.clear();
                    this.active = 0;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            let restarted = cx
                .background_spawn(async move {
                    // The same test that chose the dialog's copy chooses the
                    // action, because the copy is a promise. A daemon that
                    // advertises the handoff was described as replacing itself
                    // with nothing interrupted — if that fails, the failure is
                    // shown, not silently traded for the restart that kills
                    // every pane the user was just told would live. The
                    // stop-and-start path is only taken where its bloodbath is
                    // what the dialog actually said.
                    if crate::daemon::spawn::local_daemon_supports(
                        crate::daemon::protocol::FEATURE_HANDOFF,
                    ) {
                        crate::daemon::spawn::hand_off()
                    } else {
                        crate::daemon::spawn::restart()
                    }
                })
                .await;
            Self::settle_after_restart(this, restarted, cx).await;
        })
        .detach();
    }

    /// Put the window back together once the restart has been attempted, either
    /// way it went.
    ///
    /// Split into three steps because the middle one must not run with this
    /// window's entity leased. `resync_after_local_daemon_change` takes the
    /// whole `App` and rebuilds *every* local window from the tree, and the
    /// first thing it asks each one is which tabs it is showing — which it gets
    /// by reading that window's `Tty7App` back out of the registry. Called from
    /// inside `update_in`, the window it reaches for first is the one already
    /// leased to the closure, and gpui's answer to a double lease is a panic
    /// that takes the process with it: clicking Restart Server made the whole
    /// app vanish.
    async fn settle_after_restart(
        this: gpui::WeakEntity<Self>,
        restarted: anyhow::Result<()>,
        cx: &mut gpui::AsyncApp,
    ) {
        // A refused handoff leaves the daemon exactly as it was, still serving
        // the panes this window just dropped. Leaving it at the error here
        // strands them: every restore path is tree-driven, and the next sync of
        // this emptied window would diff into "close every tab" against the
        // mirror — deleting the pane records under the still-running shells, or
        // the whole workspace if the user simply closes the window first (#554).
        // So the resync below runs either way; this step only says so on screen.
        if this
            .update_in(cx, |this, window, cx| {
                if let Err(e) = &restarted {
                    log::error!("restart background service failed, resyncing from the tree: {e}");
                    let text = t_fmt(
                        L10nKey::AppRestartServerFailed,
                        &[("error", &e.to_string())],
                    );
                    this.startup_error = Some(gpui::SharedString::from(text.clone()));
                    window.push_notification(text, cx);
                }
            })
            .is_err()
        {
            return;
        }

        // The link we held pointed at the server we just killed; the reconnect
        // finds a new process whose registry knows nothing about these panes.
        // The helper drops the dead link first — a pull sent down it dies on a
        // dead socket before the reader notices — and rebuilds every local
        // window from the tree. Where the restart failed and the daemon is
        // really gone, the pull misses and the rehydration debt keeps the empty
        // window from being pushed back up.
        //
        // The invalidating helper, not the one the reconnect uses: nothing here
        // handshaked a link. Half of `hand_off`'s failures happen *after* the
        // exec — a daemon that never started listening again is gone, and the
        // client we still hold points at its socket, which `is_connected` keeps
        // calling good until its reader sees the EOF.
        let _ = cx.update(crate::ui::tree_sync::resync_after_local_daemon_change);

        let _ = this.update_in(cx, |this, window, cx| {
            this.focus_active(window, cx);
            cx.notify();
        });
    }

    fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        self.font_size = size;
        let px_size = px(size);
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    v.font_size = px_size;
                    cx.notify();
                });
            }
        }
        let cfg = cx.global_mut::<Config>();
        cfg.font_size = size;
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn change_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_font_size(self.font_size + delta, cx);
    }

    pub(crate) fn reset_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_font_size(Config::default().font_size, cx);
    }

    fn set_ui_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        use crate::core::config::{UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN};
        let size = size.clamp(UI_FONT_SIZE_MIN, UI_FONT_SIZE_MAX);
        let cfg = cx.global_mut::<Config>();
        if cfg.ui_font_size == size {
            return;
        }
        cfg.ui_font_size = size;
        self.persist_settings_config(cx);
        // Unlike the settings that only redraw the window they were changed
        // in, this one re-lays-out every open window, and each reads the new
        // rem from the global on its own next frame.
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn ui_font_size(&self, cx: &gpui::App) -> f32 {
        cx.global::<Config>().ui_font_size
    }

    pub(crate) fn change_ui_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_ui_font_size(self.ui_font_size(cx) + delta, cx);
    }

    fn set_sidebar_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        use crate::core::config::{SIDEBAR_FONT_SIZE_MAX, SIDEBAR_FONT_SIZE_MIN};
        let size = size.clamp(SIDEBAR_FONT_SIZE_MIN, SIDEBAR_FONT_SIZE_MAX);
        let cfg = cx.global_mut::<Config>();
        if cfg.sidebar_font_size == size {
            return;
        }
        cfg.sidebar_font_size = size;
        self.persist_settings_config(cx);
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn sidebar_font_size(&self, cx: &gpui::App) -> f32 {
        cx.global::<Config>().sidebar_font_size
    }

    pub(crate) fn change_sidebar_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_sidebar_font_size(self.sidebar_font_size(cx) + delta, cx);
    }

    pub(crate) fn reset_sidebar_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_sidebar_font_size(Config::default().sidebar_font_size, cx);
    }

    pub(crate) fn reset_ui_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_ui_font_size(Config::default().ui_font_size, cx);
    }

    fn set_line_height(&mut self, mul: f32, cx: &mut Context<Self>) {
        let mul = mul.clamp(LINE_HEIGHT_MIN, LINE_HEIGHT_MAX);
        self.line_height = mul;
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    v.line_height_mul = mul;
                    cx.notify();
                });
            }
        }
        let cfg = cx.global_mut::<Config>();
        cfg.line_height = mul;
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn change_line_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_line_height(self.line_height + delta, cx);
    }

    pub(crate) fn reset_line_height(&mut self, cx: &mut Context<Self>) {
        self.set_line_height(Config::default().line_height, cx);
    }

    pub(crate) fn set_preset(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_draft_dirty() {
            let id = id.to_string();
            self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
                this.set_preset(&id, window, cx)
            });
            return;
        }
        // A confirmed pick ends any preview: there is nothing left to roll back.
        self.theme_preview_restore = None;
        self.write_preset(id, cx);
        self.after_theme_change(window, cx);
    }

    /// Points whichever preset slot is live at `id`, in memory only.
    fn write_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        let dark_now = crate::ui::theme::system_dark(cx);
        let cfg = cx.global_mut::<Config>();
        if !cfg.theme_follow_system {
            cfg.theme_preset = id.to_string();
        } else if dark_now {
            cfg.theme_preset_dark = id.to_string();
        } else {
            cfg.theme_preset_light = id.to_string();
        }
    }

    /// Shows a preset for as long as the palette's theme picker is open, so
    /// arrowing through the list is how you find out what a theme looks like.
    /// Nothing is written to `config.json` until the pick is confirmed.
    pub(crate) fn preview_preset(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_preview_restore.is_none() {
            self.theme_preview_restore = Some(crate::ui::theme::effective_preset_id(cx));
        }
        self.write_preset(id, cx);
        self.apply_theme_change(false, window, cx);
    }

    /// Puts back the preset that was live before the preview started. A no-op
    /// when nothing is being previewed.
    pub(crate) fn cancel_preset_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.theme_preview_restore.take() else {
            return;
        };
        self.write_preset(&id, cx);
        self.apply_theme_change(false, window, cx);
    }

    pub(crate) fn set_slot_preset(
        &mut self,
        dark_slot: bool,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme_draft_dirty() {
            let id = id.to_string();
            self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
                this.set_slot_preset(dark_slot, &id, window, cx)
            });
            return;
        }
        let currently_dark = crate::ui::theme::theme_dark(cx);
        let cfg = cx.global_mut::<Config>();
        if dark_slot {
            cfg.theme_preset_dark = id.to_string();
        } else {
            cfg.theme_preset_light = id.to_string();
        }
        // When in manual Light/Dark mode, picking a card in the active mode's
        // row applies it immediately while also storing it as that mode's
        // default for future mode switches.
        if !cfg.theme_follow_system && currently_dark == dark_slot {
            cfg.theme_preset = id.to_string();
        }
        self.after_theme_change(window, cx);
    }

    pub(crate) fn set_theme_follow_system(
        &mut self,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme_draft_dirty() {
            self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
                this.set_theme_follow_system(on, window, cx)
            });
            return;
        }
        if on {
            let manual = cx.global::<Config>().theme_preset.clone();
            let manual_dark = crate::ui::presets::by_id(cx, &manual).dark;
            let cfg = cx.global_mut::<Config>();
            cfg.theme_follow_system = true;
            if manual_dark {
                cfg.theme_preset_dark = manual;
            } else {
                cfg.theme_preset_light = manual;
            }
        } else {
            let effective = crate::ui::theme::effective_preset_id(cx);
            let cfg = cx.global_mut::<Config>();
            cfg.theme_follow_system = false;
            cfg.theme_preset = effective;
        }
        self.after_theme_change(window, cx);
        let slot = if on {
            if crate::ui::theme::system_dark(cx) {
                crate::ui::settings::ThemeSlot::Dark
            } else {
                crate::ui::settings::ThemeSlot::Light
            }
        } else {
            crate::ui::settings::ThemeSlot::Manual
        };
        if let Some(s) = self.active_settings_mut() {
            s.theme_panel_slot = slot;
        }
    }

    pub(crate) fn set_appearance_mode(
        &mut self,
        mode: AppearanceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reveal_origin = self
            .reveal_origin
            .take()
            .unwrap_or_else(|| window.mouse_position());
        self.set_appearance_mode_with_reveal(mode, reveal_origin, window, cx);
    }

    fn set_appearance_mode_with_reveal(
        &mut self,
        mode: AppearanceMode,
        reveal_origin: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The veil must be captured before the theme globals are replaced.
        let old_veil = theme_reveal_veil(cx);
        if self.theme_draft_dirty() {
            self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
                this.set_appearance_mode_with_reveal(mode, reveal_origin, window, cx)
            });
            return;
        }
        // This is a confirmed choice, not a picker preview to roll back later.
        self.theme_preview_restore = None;
        match mode {
            AppearanceMode::Light | AppearanceMode::Dark => {
                let cfg = cx.global_mut::<Config>();
                cfg.theme_follow_system = false;
                cfg.theme_preset = match mode {
                    AppearanceMode::Light => cfg.theme_preset_light.clone(),
                    _ => cfg.theme_preset_dark.clone(),
                };
                self.after_theme_change(window, cx);
            }
            AppearanceMode::System => self.set_theme_follow_system(true, window, cx),
        }
        self.start_theme_reveal(Some(reveal_origin), old_veil, cx);
    }

    fn start_theme_reveal(
        &mut self,
        origin: Option<gpui::Point<Pixels>>,
        veil: Hsla,
        cx: &mut Context<Self>,
    ) {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            self.theme_reveal = None;
            return;
        }
        let generation = self.theme_reveal_gen.wrapping_add(1);
        self.theme_reveal_gen = generation;
        self.theme_reveal = Some(ThemeRevealMotion {
            generation,
            origin: origin.unwrap_or(point(px(0.), px(0.))),
            veil,
            progress: Rc::new(Cell::new(0.)),
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::ui::motion::duration(THEME_REVEAL_CLEANUP_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .theme_reveal
                    .as_ref()
                    .is_some_and(|motion| motion.generation == generation)
                {
                    this.theme_reveal = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn set_theme_legible_palette(
        &mut self,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.global_mut::<Config>().theme_legible_palette = on;
        self.after_theme_change(window, cx);
    }

    fn after_theme_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_theme_change(true, window, cx);
    }

    /// Repaints everything a theme change touches. `persist` is false for a
    /// palette preview, which repaints on every arrow key and must not turn
    /// each of those keystrokes into a `config.json` write.
    fn apply_theme_change(&mut self, persist: bool, window: &mut Window, cx: &mut Context<Self>) {
        apply_theme(Some(window), cx);
        set_menus(cx);
        if persist {
            self.persist_settings_config(cx);
            self.report_color_scheme_all(cx);
        }
        self.rebuild_theme_editor(window, cx);
        self.sync_window_opacity_slider(window, cx);
        cx.notify();
    }

    /// Opens or closes the theme picker, and moves the caret with it.
    ///
    /// The panel leads with a search box, and it opened unfocused — so the
    /// first thing typed at a panel whose whole job is picking one of nine
    /// themes went nowhere. Closing hands the caret back to the settings
    /// search rather than leaving it on a box that is no longer drawn.
    pub(crate) fn toggle_theme_panel(
        &mut self,
        slot: crate::ui::settings::ThemeSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = match self.active_settings_mut() {
            Some(s) if s.theme_panel_open && s.theme_panel_slot == slot => {
                s.theme_panel_open = false;
                false
            }
            Some(s) => {
                s.theme_panel_open = true;
                s.theme_panel_slot = slot;
                true
            }
            None => return,
        };
        self.focus_theme_panel(opened, window, cx);
        cx.notify();
    }

    pub(crate) fn close_theme_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_settings_mut().is_none() {
            return;
        }
        if let Some(s) = self.active_settings_mut() {
            s.theme_panel_open = false;
        }
        self.focus_theme_panel(false, window, cx);
        cx.notify();
    }

    fn focus_theme_panel(&mut self, opened: bool, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.settings.as_ref().map(|s| match opened {
            true => s.theme_search.read(cx).focus_handle(cx),
            false => s.search.read(cx).focus_handle(cx),
        });
        if let Some(handle) = handle {
            window.focus(&handle, cx);
        }
    }

    pub(crate) fn open_themes_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = crate::ui::presets::themes_dir() else {
            log::warn!("no config directory, so no themes folder to open");
            return;
        };
        // The folder is created on demand, so the first click on a fresh
        // install is also the one that can fail. Handing an absent path to the
        // file manager just opens nothing.
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log::warn!("could not create {}: {e}", dir.display());
            crate::ui::host_ops::HostOps::notify_err(
                window,
                cx,
                &t_fmt(
                    L10nKey::OpenInFileManagerFailed,
                    &[("path", &dir.display().to_string())],
                ),
                &e,
            );
            return;
        }
        cx.open_with_system(&dir);
    }

    pub(crate) fn fork_active_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = crate::ui::theme::effective_preset_id(cx);
        let theme = crate::ui::presets::by_id(cx, &id);
        match crate::ui::presets::fork_to_file(&theme) {
            Ok(new_id) => {
                crate::ui::presets::load_registry(cx);
                self.set_preset(&new_id, window, cx);
            }
            // A button that does nothing is the worst kind of failure: there
            // is no way to tell it from "I clicked the wrong thing".
            Err(e) => {
                log::warn!("failed to duplicate theme: {e}");
                crate::ui::host_ops::HostOps::notify_err(
                    window,
                    cx,
                    t(L10nKey::ThemeDuplicateFailed),
                    &e,
                );
            }
        }
    }

    pub(crate) fn theme_draft_dirty(&self) -> bool {
        self.active_settings()
            .is_some_and(|s| s.theme_draft.is_some())
    }

    pub(crate) fn save_theme_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((_, draft)) = self.active_settings().and_then(|s| s.theme_draft.clone()) else {
            return true;
        };
        if let Err(error) = crate::ui::presets::write_theme_file(&draft) {
            if let Some(s) = self.active_settings_mut() {
                s.theme_draft_error = Some(error.to_string());
            }
            crate::ui::host_ops::HostOps::notify_err(
                window,
                cx,
                t(L10nKey::ThemeSaveFailed),
                &error,
            );
            return false;
        }
        if let Some(s) = self.active_settings_mut() {
            s.theme_draft = None;
            s.theme_draft_error = None;
        }
        cx.notify();
        true
    }

    pub(crate) fn cancel_theme_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.active_settings_mut() {
            s.theme_draft_error = None;
        }
        if let Some((original, _)) = self
            .active_settings_mut()
            .and_then(|s| s.theme_draft.take())
        {
            let mut themes = crate::ui::presets::all(cx);
            if let Some(slot) = themes.iter_mut().find(|t| t.id == original.id) {
                *slot = original;
            }
            cx.set_global(crate::ui::presets::Themes(themes));
            apply_theme(Some(window), cx);
            self.rebuild_theme_editor(window, cx);
            cx.notify();
        }
    }

    fn mutate_active_theme(
        &mut self,
        mutate: impl FnOnce(&mut crate::ui::presets::Theme),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = crate::ui::theme::effective_preset_id(cx);
        let mut theme = crate::ui::presets::by_id(cx, &id);
        if !theme.editable() {
            return;
        }
        mutate(&mut theme);
        if let Some(state) = self.active_settings_mut() {
            let original = state
                .theme_draft
                .as_ref()
                .filter(|(original, _)| original.id == id)
                .map(|(original, _)| original.clone())
                .unwrap_or_else(|| crate::ui::presets::by_id(cx, &id));
            if crate::ui::presets::to_yaml(&original) == crate::ui::presets::to_yaml(&theme) {
                state.theme_draft = None;
            } else {
                state.theme_draft = Some((original, theme.clone()));
            }
            let mut themes = crate::ui::presets::all(cx);
            if let Some(slot) = themes.iter_mut().find(|t| t.id == id) {
                *slot = theme;
            }
            cx.set_global(crate::ui::presets::Themes(themes));
        } else {
            if let Err(error) = crate::ui::presets::write_theme_file(&theme) {
                crate::ui::host_ops::HostOps::notify_err(
                    window,
                    cx,
                    t(L10nKey::ThemeSaveFailed),
                    &error,
                );
                return;
            }
            crate::ui::presets::load_registry(cx);
        }
        apply_theme(Some(window), cx);
        cx.notify();
    }

    pub(crate) fn edit_active_theme(
        &mut self,
        edit: ThemeEdit,
        value: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let c = hsla_to_u32(value);
        self.mutate_active_theme(
            |theme| match edit {
                ThemeEdit::Background => theme.background = Fill::Solid(c),
                ThemeEdit::Foreground => theme.foreground = c,
                ThemeEdit::Accent => theme.accent = c,
                ThemeEdit::Cursor => theme.caret = Some(c),
                ThemeEdit::Selection => theme.selection = Some(c),
                ThemeEdit::Ansi(i) => theme.ansi16[i] = ((c >> 16) as u8, (c >> 8) as u8, c as u8),
            },
            window,
            cx,
        );
    }

    pub(crate) fn effective_window_opacity(cx: &App) -> f32 {
        let config = cx.global::<Config>();
        let theme = crate::ui::presets::by_id(cx, &crate::ui::theme::effective_preset_id(cx));
        let blur = config.window_blur.unwrap_or(theme.blur);
        config.window_opacity.or(theme.opacity).unwrap_or_else(|| {
            crate::ui::theme::default_window_opacity(config.window_backdrop, blur)
        })
    }

    pub(crate) fn set_window_opacity(
        &mut self,
        v: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.global_mut::<Config>().window_opacity = Some(v.clamp(0.2, 1.0));
        apply_theme(Some(window), cx);
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn set_window_blur(
        &mut self,
        on: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.global_mut::<Config>().window_blur = Some(on);
        apply_theme(Some(window), cx);
        self.persist_settings_config(cx);
        cx.notify();
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn set_window_backdrop(
        &mut self,
        backdrop: WindowBackdrop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.global_mut::<Config>().window_backdrop = backdrop;
        apply_theme(Some(window), cx);
        self.persist_settings_config(cx);
        // A material changes the default opacity (SYSTEM_MATERIAL_OPACITY
        // vs 1.0), so the slider must track the new effective value.
        self.sync_window_opacity_slider(window, cx);
        // Rebuild the rows as well as the selected index. The previous value
        // may have been an unsupported preset retained only for cross-machine
        // config sync, and must disappear after the user selects a supported
        // preset on this machine.
        self.sync_window_backdrop_select(window, cx);
        cx.notify();
    }

    pub(crate) fn reset_window_overrides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        {
            let config = cx.global_mut::<Config>();
            clear_window_override_values(config, cfg!(target_os = "windows"));
        }
        apply_theme(Some(window), cx);
        self.persist_settings_config(cx);
        self.sync_window_opacity_slider(window, cx);
        #[cfg(target_os = "windows")]
        self.sync_window_backdrop_select(window, cx);
        cx.notify();
    }

    pub(crate) fn sync_window_opacity_slider(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let eff = Self::effective_window_opacity(cx);
        if let Some(slider) = self
            .active_settings()
            .map(|s| s.window_opacity_slider.clone())
        {
            slider.update(cx, |s, cx| s.set_value(eff, window, cx));
        }
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn sync_window_backdrop_select(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(select) = self
            .active_settings()
            .map(|s| s.window_backdrop_select.clone())
        {
            let current = cx.global::<Config>().window_backdrop;
            let rows = window_backdrop_labels(current);
            let selected = window_backdrop_index(current);
            select.update(cx, |state, cx| {
                state.set_items(SearchableVec::new(rows), window, cx);
                // Replacing the delegate clears its selection snapshot, so
                // restore the stored value after installing the new rows.
                state.set_selected_index(Some(IndexPath::default().row(selected)), window, cx);
            });
        }
    }

    pub(crate) fn pick_theme_image(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.mutate_active_theme(
                            |theme| {
                                let opacity =
                                    theme.image.as_ref().map(|i| i.opacity).unwrap_or(0.3);
                                theme.image = Some(crate::ui::presets::Image { path, opacity });
                            },
                            window,
                            cx,
                        );
                        this.rebuild_theme_editor(window, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn remove_theme_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mutate_active_theme(|theme| theme.image = None, window, cx);
        self.rebuild_theme_editor(window, cx);
    }

    pub(crate) fn set_theme_image_opacity(
        &mut self,
        v: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mutate_active_theme(
            |theme| {
                if let Some(img) = theme.image.as_mut() {
                    img.opacity = v.clamp(0.0, 1.0);
                }
            },
            window,
            cx,
        );
    }

    pub(crate) fn rebuild_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_none() {
            return;
        }
        let id = crate::ui::theme::effective_preset_id(cx);
        let theme = crate::ui::presets::by_id(cx, &id);
        if !theme.editable() {
            if let Some(s) = self.settings.as_mut() {
                s.theme_editor = None;
            }
            return;
        }

        let neutrals = theme.neutrals();
        let seed_specs: [(ThemeEdit, u32); 5] = [
            (ThemeEdit::Background, theme.background_color()),
            (ThemeEdit::Foreground, theme.foreground),
            (ThemeEdit::Accent, theme.accent),
            (ThemeEdit::Cursor, theme.caret.unwrap_or(theme.accent)),
            (ThemeEdit::Selection, neutrals.selection),
        ];

        let mut subs = Vec::new();
        let mut make =
            |edit: ThemeEdit, value: u32, subs: &mut Vec<Subscription>, cx: &mut Context<Self>| {
                let eff: gpui::Hsla = gpui::rgb(value).into();
                let state = cx.new(|cx| ColorPickerState::new(window, cx).default_value(eff));
                subs.push(cx.subscribe_in(
                    &state,
                    window,
                    move |this, _picker, ev: &ColorPickerEvent, window, cx| {
                        let ColorPickerEvent::Change(value) = ev;
                        if let Some(v) = value {
                            this.edit_active_theme(edit, *v, window, cx);
                        }
                    },
                ));
                state
            };

        let seed = seed_specs
            .iter()
            .map(|&(edit, value)| (edit, make(edit, value, &mut subs, cx)))
            .collect();
        let ansi = (0..16)
            .map(|i| {
                let (r, g, b) = theme.ansi16[i];
                let value = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                (
                    ThemeEdit::Ansi(i),
                    make(ThemeEdit::Ansi(i), value, &mut subs, cx),
                )
            })
            .collect();

        let image_opacity_slider = theme.image.as_ref().map(|img| {
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(1.0)
                    .step(0.01)
                    .default_value(img.opacity)
            });
            subs.push(cx.subscribe_in(
                &slider,
                window,
                |this, _s, ev: &SliderEvent, window, cx| {
                    if let SliderEvent::Change(v) = ev {
                        this.set_theme_image_opacity(v.start(), window, cx);
                    }
                },
            ));
            slider
        });

        if let Some(s) = self.settings.as_mut() {
            s.theme_editor = Some(ThemeEditor {
                for_id: theme.id.clone(),
                seed,
                ansi,
                image_opacity_slider,
                _subs: subs,
            });
        }
    }

    pub(crate) fn set_font_ligatures(&mut self, on: bool, cx: &mut Context<Self>) {
        let features = on.then(|| {
            crate::core::config::FontFeatures(Arc::new(vec![
                ("calt".to_string(), 1),
                ("liga".to_string(), 1),
            ]))
        });
        let gpui_features = features
            .as_ref()
            .map(crate::core::config::gpui_font_features);
        self.font_features = gpui_features.clone();
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                let features = gpui_features.clone();
                leaf.update(cx, |v, cx| v.set_font_features(features, cx));
            }
        }
        let cfg = cx.global_mut::<Config>();
        cfg.font_features = features;
        self.persist_settings_config(cx);
        cx.notify();
    }

    fn apply_terminal_config_to_panes(&self, config: &Config, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    v.terminal.apply_user_config(config);
                    cx.notify();
                });
            }
        }
    }

    pub(crate) fn set_cursor_style(&mut self, style: ConfigCursorStyle, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.cursor_style = style);
        let cfg = cx.global::<Config>().clone();
        self.terminal_cursor_style = cfg.cursor_style;
        self.terminal_scrollback_limit = cfg.scrollback_limit;
        self.apply_terminal_config_to_panes(&cfg, cx);
    }

    /// Whether the caret slides to its new position.
    ///
    /// Drawing only: nothing downstream of the grid can tell which answer is
    /// set, so the panes are asked for a frame to draw the change in rather
    /// than handed new terminal options.
    pub(crate) fn set_cursor_motion(&mut self, motion: ConfigCursorMotion, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.cursor_motion = motion);
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |_, cx| cx.notify());
            }
        }
    }

    pub(crate) fn persist_settings_config(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<Config>().clone();
        let error = config.try_save().err().map(|error| error.to_string());
        if let Some(message) = &error {
            log::warn!("failed to save settings: {message}");
        }
        if let Some(s) = self.active_settings_mut() {
            if error.is_none() {
                s.saved_config = config;
            }
            s.save_error = error;
        }
        cx.notify();
    }

    pub(crate) fn discard_unsaved_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self
            .active_settings()
            .filter(|s| s.save_error.is_some())
            .map(|s| s.saved_config.clone());
        if let Some(snapshot) = snapshot {
            cx.set_global(snapshot);
            crate::ui::motion::sync(cx);
            if let Some(s) = self.active_settings_mut() {
                s.save_error = None;
            }
            self.reload_from_config(window, cx);
        }
    }

    pub(crate) fn update_config(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut Config),
    ) {
        mutate(cx.global_mut::<Config>());
        // Every settings write lands here, so the presentation clock the
        // animation samplers read is refreshed in one place instead of at each
        // call site that happens to change a duration.
        crate::ui::motion::sync(cx);
        self.persist_settings_config(cx);
    }

    pub(crate) fn set_link_url(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.link_url = on);
    }

    pub(crate) fn set_link_file_open(
        &mut self,
        mode: crate::core::config::LinkFileOpen,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.link_file_open = Some(mode));
    }

    pub(crate) fn set_ssh_loopback_forward(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.ssh_loopback_forward = on);
    }

    pub(crate) fn set_verify_host_keys(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.verify_host_keys = on);
    }

    pub(crate) fn set_ssh_warn_on_close(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.ssh_warn_on_close = on);
    }

    pub(crate) fn forward_route(&self, pane_id: u64, cx: &gpui::App) -> ForwardRoute {
        let workspace = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find_map(|leaf| {
                let view = leaf.read(cx);
                (view.pane_id == pane_id).then(|| view.workspace().cloned())?
            });
        ForwardRoute { pane_id, workspace }
    }

    pub(crate) fn refresh_managed_forwards(&mut self, pane_id: u64, cx: &mut Context<Self>) {
        self.loopback_panel.managed = self.forward_route(pane_id, cx).list();
        cx.notify();
    }

    pub(crate) fn set_managed_forward_kind(
        &mut self,
        kind: crate::daemon::protocol::SshForwardKind,
        cx: &mut Context<Self>,
    ) {
        self.loopback_panel.mf_kind = kind;
        cx.notify();
    }

    /// The managed-forward form's fields as plain text, for the two callers
    /// that have to agree on what they add up to.
    pub(crate) fn managed_forward_fields(&self, cx: &gpui::App) -> ForwardFields {
        let val = |input: &Entity<InputState>| input.read(cx).value().to_string();
        ForwardFields {
            advanced: self.loopback_panel.mf_advanced,
            kind: self.loopback_panel.mf_kind,
            bind_host: val(&self.loopback_panel.mf_bind_host),
            bind_port: val(&self.loopback_panel.mf_bind_port),
            target_host: val(&self.loopback_panel.mf_target_host),
            target_port: val(&self.loopback_panel.mf_target_port),
            description: val(&self.loopback_panel.mf_description),
        }
    }

    pub(crate) fn add_managed_forward(
        &mut self,
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fields = self.managed_forward_fields(cx);
        let Some(rule) = fields.collect() else {
            // Add is disabled while the fields do not make a rule and the form
            // already says what is missing, so there is nothing to do here and
            // nothing left to explain.
            return;
        };
        let route = self.forward_route(pane_id, cx);
        let previous = self.loopback_panel.mf_editing.clone();
        // A saved edit is a replace, and the rule being replaced has to come
        // out first: the ordinary edit keeps the bind port, and the far side
        // really does bind it, so adding first would collide with the very
        // rule it is replacing and fail every edit that only renames a rule or
        // moves its target.
        if let Some(old) = &previous {
            let Some(list) = route.remove(old.id) else {
                // Nothing came back, so what the far side still has is
                // unknown — most likely the old rule, still listening. Adding
                // on top of that would collide with it, and putting it back
                // afterwards would leave two of it. Stop while nothing has
                // changed.
                self.loopback_panel.mf_error = Some(t(L10nKey::ForwardRequestFailed).to_string());
                cx.notify();
                return;
            };
            self.loopback_panel.managed = list;
        }

        // The short form aims at the same number on both ends because that is
        // the address people can predict. When it is already taken here, the
        // useful answer is another port rather than a complaint: somebody who
        // typed one number to forward one port has not been asked to care
        // which local port it lands on, and the row says where it came out.
        let retry_free_port = !fields.advanced && rule.bind_port != 0;
        let mut failure = match self.place_forward(&route, rule.clone()) {
            PlaceOutcome::Placed => None,
            // Nobody answered, so nothing was bound and nothing would be bound
            // by asking again — a second round trip would only spend another
            // timeout on the way to the same sentence.
            PlaceOutcome::Unreachable(msg) => Some(msg),
            PlaceOutcome::Rejected(msg) if !retry_free_port => Some(msg),
            PlaceOutcome::Rejected(_) => {
                match self.place_forward(
                    &route,
                    crate::daemon::protocol::SshForwardRule {
                        bind_port: 0,
                        ..rule.clone()
                    },
                ) {
                    PlaceOutcome::Placed => None,
                    PlaceOutcome::Rejected(msg) | PlaceOutcome::Unreachable(msg) => Some(msg),
                }
            }
        };

        if let Some(msg) = failure {
            // Put back what the edit took out, so the worst a failed Save can
            // do is leave everything exactly as it was — with the form still
            // open on the rule and the reason underneath it.
            if let Some(old) = &previous {
                let before: Vec<u64> = self.loopback_panel.managed.iter().map(|m| m.id).collect();
                if let Some(list) = route.add(rule_of(old)) {
                    // The rule comes back under a new id and the form is still
                    // editing it, so the form has to be pointed at the entry
                    // that now exists — otherwise the next Save would remove
                    // an id nobody has and add a second copy of the rule.
                    if let Some(restored) = added_forward(&before, &list) {
                        self.loopback_panel.mf_editing = Some(restored.clone());
                    }
                    self.loopback_panel.managed = list;
                }
            }
            self.loopback_panel.mf_error = Some(msg);
            cx.notify();
            return;
        }

        self.loopback_panel.mf_editing = None;
        self.loopback_panel.mf_error = None;
        self.loopback_panel.form_pane_id = None;
        for input in [
            &self.loopback_panel.mf_bind_port,
            &self.loopback_panel.mf_target_host,
            &self.loopback_panel.mf_target_port,
            &self.loopback_panel.mf_description,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Ask the far side for one rule, and say what became of it.
    ///
    /// A rule that could not be started is registered all the same, with the
    /// reason in its status, so whether the add worked is a question about the
    /// entry it appended rather than about whether the call returned. The dead
    /// entry is taken back out — a forward listed as listening on nothing is
    /// worse than no forward.
    fn place_forward(
        &mut self,
        route: &ForwardRoute,
        rule: crate::daemon::protocol::SshForwardRule,
    ) -> PlaceOutcome {
        use crate::daemon::protocol::ForwardStatus;

        let before: Vec<u64> = self.loopback_panel.managed.iter().map(|m| m.id).collect();
        // The request never got an answer. An empty list here is not "this
        // pane has no forwards", it is "nobody said" — assigning it is what
        // used to blank the panel on a dropped connection.
        let Some(list) = route.add(rule) else {
            return PlaceOutcome::Unreachable(t(L10nKey::ForwardRequestFailed).to_string());
        };
        let broken = added_forward(&before, &list).and_then(|added| match &added.status {
            ForwardStatus::Error(msg) => Some((added.id, msg.clone())),
            ForwardStatus::Listening => None,
        });
        self.loopback_panel.managed = list;
        let Some((id, msg)) = broken else {
            return PlaceOutcome::Placed;
        };
        if let Some(list) = route.remove(id) {
            self.loopback_panel.managed = list;
        }
        PlaceOutcome::Rejected(msg)
    }

    pub(crate) fn edit_managed_forward(
        &mut self,
        forward: crate::daemon::protocol::ManagedForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loopback_panel.mf_kind = forward.kind;
        self.loopback_panel.form_pane_id = Some(forward.pane_id);
        self.loopback_panel.mf_error = None;
        // A rule that already exists is shown whole: the short form cannot
        // spell a bind host or a remote forward, so editing one through it
        // would silently rewrite the parts it cannot see.
        self.loopback_panel.mf_advanced = true;
        let target_port = if forward.target_port == 0 {
            String::new()
        } else {
            forward.target_port.to_string()
        };
        let fields: [(&Entity<InputState>, String); 5] = [
            (&self.loopback_panel.mf_bind_host, forward.bind_host.clone()),
            (
                &self.loopback_panel.mf_bind_port,
                forward.bind_port.to_string(),
            ),
            (
                &self.loopback_panel.mf_target_host,
                forward.target_host.clone(),
            ),
            (&self.loopback_panel.mf_target_port, target_port),
            (
                &self.loopback_panel.mf_description,
                forward.description.clone().unwrap_or_default(),
            ),
        ];
        for (input, value) in fields {
            input.update(cx, |input, cx| input.set_value(&value, window, cx));
        }
        self.loopback_panel.mf_editing = Some(forward);
        cx.notify();
    }

    pub(crate) fn cancel_managed_forward_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loopback_panel.mf_editing = None;
        self.loopback_panel.mf_error = None;
        for input in [
            &self.loopback_panel.mf_bind_port,
            &self.loopback_panel.mf_target_host,
            &self.loopback_panel.mf_target_port,
            &self.loopback_panel.mf_description,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.loopback_panel
            .mf_bind_host
            .update(cx, |input, cx| input.set_value("127.0.0.1", window, cx));
        cx.notify();
    }

    pub(crate) fn remove_managed_forward(
        &mut self,
        pane_id: u64,
        forward_id: u64,
        cx: &mut Context<Self>,
    ) {
        // Only what the far side actually answered with. A request that never
        // got a reply knows nothing about the remaining forwards, and writing
        // its empty list into the panel would blank a list that is still there.
        if let Some(list) = self.forward_route(pane_id, cx).remove(forward_id) {
            self.loopback_panel.managed = list;
        }
        cx.notify();
    }

    pub(crate) fn show_ssh_forwards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Whatever the panel would let this pane forward, which is a wider set
        // than "a connected native-ssh pane": a pane in a remote workspace
        // forwards over the workspace's own connection, and the command used
        // to do nothing at all there while the panel beside it worked.
        let Some(ctx) = self.pane_forward_ctx(window, cx) else {
            return;
        };
        if ctx.route.is_none() {
            return;
        }
        self.set_right_panel_tab(crate::core::config::RightPanelTab::Info, cx);
        if self.loopback_panel.form_pane_id != Some(ctx.pane_id) {
            self.toggle_managed_forward_form(ctx.pane_id, window, cx);
        }
    }

    pub(crate) fn toggle_managed_forward_form(
        &mut self,
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loopback_panel.form_pane_id == Some(pane_id) {
            self.close_managed_forward_form(window, cx);
            return;
        }
        self.loopback_panel.form_pane_id = Some(pane_id);
        self.loopback_panel.mf_advanced = false;
        self.loopback_panel.mf_kind = crate::daemon::protocol::SshForwardKind::Local;
        self.cancel_managed_forward_edit(window, cx);
        self.refresh_managed_forwards(pane_id, cx);
        self.arm_managed_forward_form(pane_id, window, cx);
    }

    /// Opens the form focused and listening for Return.
    ///
    /// It had neither. Every other form in the app opens with the caret in the
    /// first field and answers Return — this one opened cold, so adding a rule
    /// meant clicking into Bind first, and once you were there the only way to
    /// commit was the mouse again. Escape did nothing either, which is handled
    /// on the form itself in `forwards.rs`; a key event only reaches it while
    /// something inside it holds focus, so the focus below is what makes that
    /// work too.
    fn arm_managed_forward_form(
        &mut self,
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inputs = [
            self.loopback_panel.mf_bind_host.clone(),
            self.loopback_panel.mf_bind_port.clone(),
            self.loopback_panel.mf_target_host.clone(),
            self.loopback_panel.mf_target_port.clone(),
            self.loopback_panel.mf_description.clone(),
        ];
        self.loopback_panel.mf_subs = inputs
            .iter()
            .map(|input| {
                cx.subscribe_in(
                    input,
                    window,
                    move |this, _input, ev: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter { .. } = ev {
                            // A no-op when the fields do not make a rule yet:
                            // `add_managed_forward` already guards on that and
                            // the form already says what is missing.
                            this.add_managed_forward(pane_id, window, cx);
                        }
                    },
                )
            })
            .collect();
        inputs[0].update(cx, |s, cx| s.focus(window, cx));
    }

    pub(crate) fn toggle_managed_forward_advanced(&mut self, cx: &mut Context<Self>) {
        self.loopback_panel.mf_advanced = !self.loopback_panel.mf_advanced;
        self.loopback_panel.mf_error = None;
        cx.notify();
    }

    pub(crate) fn close_managed_forward_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.loopback_panel.form_pane_id.take().is_some();
        self.loopback_panel.mf_subs.clear();
        self.cancel_managed_forward_edit(window, cx);
        if was_open {
            // The form held the focus, so taking it down has to hand it back —
            // otherwise the next keystroke goes nowhere until the user clicks.
            self.focus_active(window, cx);
        }
    }

    fn open_typed_ssh_connect(&mut self, input: &str, window: &mut Window, cx: &mut Context<Self>) {
        match parse_ssh_connect_input(input) {
            Ok(parsed) => {
                let (profile, proxy_jump) =
                    match ssh_config::resolve_alias_to_profile(&parsed.profile.host) {
                        Some(resolved) => {
                            let mut p = resolved.profile;
                            if !parsed.profile.user.is_empty() {
                                p.user = parsed.profile.user;
                            }
                            if parsed.profile.port != 22 {
                                p.port = parsed.profile.port;
                            }
                            if !parsed.profile.identity_files.is_empty() {
                                p.identity_files = parsed.profile.identity_files;
                            }
                            (p, parsed.proxy_jump.or(resolved.proxy_jump))
                        }
                        None => (parsed.profile, parsed.proxy_jump),
                    };
                let verify = cx.global::<Config>().verify_host_keys;
                let spec = crate::ui::ssh_connect::native_spec_from_transient_profile(
                    &profile,
                    proxy_jump,
                    &crate::core::keychain::OsCredentialStore,
                    verify,
                    &crate::ui::ssh_connect::config_alias_resolver,
                );
                self.open_native_ssh_tab(Box::new(spec), window, cx);
            }
            Err(reason) => self.push_ssh_connect_error(reason, cx),
        }
    }

    pub(crate) fn set_check_for_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.check_for_updates = on);
    }

    pub(crate) fn set_auto_download_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.auto_download_updates = on);
    }

    /// Moves this installation to another release feed. See
    /// `update::switch_channel` for what a switch invalidates, and why moving
    /// back to Stable does not roll the running build back.
    pub(crate) fn set_update_channel(
        &mut self,
        channel: crate::core::config::UpdateChannel,
        cx: &mut Context<Self>,
    ) {
        if cx.global::<Config>().update_channel == channel {
            return;
        }
        self.update_config(cx, |cfg| cfg.update_channel = channel);
        crate::core::update::switch_channel(cx);
    }

    /// Takes effect at next launch: `core::cli_install` runs once from `main`,
    /// before there is a window to flip this in. Turning it off does not remove
    /// a symlink already placed — the install is idempotent, not reversible.
    pub(crate) fn set_install_cli_on_path(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.install_cli_on_path = on);
    }

    pub(crate) fn set_dim_inactive_panes(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.dim_inactive_panes = on);
    }

    pub(crate) fn set_pane_shadow(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.pane_shadow = on);
        cx.notify();
    }

    pub(crate) fn set_cursor_blink(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.cursor_blink = on);
        if !on {
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.cursor_visible = true;
                        cx.notify();
                    });
                }
            }
        }
    }

    pub(crate) fn set_scrollback_limit(&mut self, lines: usize, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.scrollback_limit = lines.clamp(100, crate::core::config::MAX_SCROLLBACK)
        });
        let cfg = cx.global::<Config>().clone();
        self.terminal_cursor_style = cfg.cursor_style;
        self.terminal_scrollback_limit = cfg.scrollback_limit;
        self.apply_terminal_config_to_panes(&cfg, cx);
    }

    pub(crate) fn set_new_tab_position(&mut self, pos: NewTabPosition, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.new_tab_position = pos);
    }

    pub(crate) fn set_tab_bar_position(&mut self, pos: TabBarPosition, cx: &mut Context<Self>) {
        let was_open = self.left_panel_open(cx);
        self.update_config(cx, |cfg| cfg.tab_bar_position = pos);
        self.strip_selection.set(Default::default());
        self.strip_tab_rects.borrow_mut().clear();
        self.strip_chips_origin_x.set(None);
        // The rail comes back on screen here too, so it has to come back on
        // its magnet rather than on the width it held out of view.
        if !was_open && self.left_panel_open(cx) {
            // The rail was not drawn while it was off screen, so its ideal may
            // still be the empty cell; the comfortable floor is the least it
            // should come back at.
            let ideal = self
                .sidebar_ideal
                .get()
                .max(crate::ui::sidebar_width::COMFY);
            self.open_at_magnet(ideal, cx);
        }
        if was_open && !self.left_panel_open(cx) {
            self.sidebar_close_confirm = None;
        }
        if was_open != self.left_panel_open(cx) {
            self.start_sidebar_motion(!self.left_panel_open(cx), cx);
        }
    }

    pub(crate) fn set_sidebar_auto_grouping(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.sidebar_auto_grouping = on);
    }

    pub(crate) fn set_sidebar_diff_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.sidebar_diff_preview = on);
    }

    pub(crate) fn toggle_tab_sidebar(&mut self, cx: &mut Context<Self>) {
        let next = match cx.global::<Config>().tab_bar_position {
            TabBarPosition::Top => TabBarPosition::Left,
            TabBarPosition::Left => TabBarPosition::Top,
        };
        self.set_tab_bar_position(next, cx);
    }

    pub(crate) fn toggle_left_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.left_panel_open(cx);
        let (pos, collapsed) = match cx.global::<Config>().tab_bar_position {
            TabBarPosition::Top => (TabBarPosition::Left, false),
            TabBarPosition::Left => (TabBarPosition::Left, !self.sidebar_collapsed),
        };
        self.sidebar_collapsed = collapsed;
        // Only a rail that is actually coming back on screen is refitted.
        // Entering Left from Top keeps the width the user saved there, and a
        // rail with no sessions has no titles to measure and draws nothing.
        if !was_open && matches!(pos, TabBarPosition::Left) && !self.tabs.is_empty() {
            let ideal = self.sidebar_ideal_px(window, cx);
            self.open_at_magnet(ideal, cx);
        }
        self.update_config(cx, |cfg| {
            cfg.tab_bar_position = pos;
            cfg.sidebar_collapsed = collapsed;
        });
        if was_open && !self.left_panel_open(cx) {
            self.sidebar_close_confirm = None;
        }
        if was_open != self.left_panel_open(cx) {
            self.start_sidebar_motion(!self.left_panel_open(cx), cx);
        }
        cx.notify();
    }

    /// Open the rail on its magnet rather than on whatever width it happened
    /// to hold out of view: a rail left icon-only comes back at the ideal,
    /// while a width the user dragged wider than the magnet is theirs to keep.
    fn open_at_magnet(&mut self, ideal: f32, cx: &mut Context<Self>) {
        self.sidebar_ideal.set(ideal);
        if self.sidebar_width.get() + 0.5 >= ideal {
            return;
        }
        self.sidebar_width.set(ideal);
        self.update_config(cx, |cfg| cfg.sidebar_width = ideal);
    }

    /// Whether the rail may animate. Tests can force it through the same
    /// cell-based switch the asides use; outside tests it follows the OS
    /// animation setting.
    pub(crate) fn sidebar_motion_enabled(&self) -> bool {
        #[cfg(test)]
        if let Some(on) = self.sidebar_motion_for_test.get() {
            return on;
        }
        crate::ui::tab_strip::badge_motion_enabled()
    }

    fn start_sidebar_motion(&mut self, closing: bool, cx: &mut Context<Self>) {
        self.sidebar_selection.set(Default::default());
        // A rail that is leaving the screen will not hear the mouse-up on the
        // row it was pressed on, so nothing may stay squished for next time.
        self.sidebar_row_motion.release_pressed();
        self.sidebar_row_motion.clear_keyed_hover();
        // Where the rows were drawn is about to stop meaning anything: the
        // next render must not place the pill from a layout that is gone.
        self.sidebar_stable_tops.borrow_mut().clear();
        if !self.sidebar_motion_enabled() {
            self.sidebar_motion = None;
            return;
        }
        self.sidebar_motion_gen = self.sidebar_motion_gen.wrapping_add(1);
        let generation = self.sidebar_motion_gen;
        // A reversal starts from the share already on screen, so the rail
        // does not flash back to nothing before it turns around.
        let from = self
            .sidebar_motion
            .map(|motion| motion.visible())
            .unwrap_or(if closing { 1. } else { 0. });
        self.sidebar_motion = Some(crate::ui::tab_strip::PanelMotion::new(
            closing, generation, from,
        ));
        // The rail opens on MOVE and leaves on STATE: the timer must outlive
        // the animation it is clearing, or the last frames paint nothing.
        let duration = if closing {
            crate::ui::sidebar_motion::STATE_MS
        } else {
            crate::ui::sidebar_motion::MOVE_MS
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::ui::motion::duration(duration))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .sidebar_motion
                    .is_some_and(|motion| motion.generation == generation)
                {
                    this.sidebar_motion = None;
                    // Only a closing rail loses its interaction state. An
                    // opening one may have been clicked while it slid in:
                    // that press and the pill's crossing are still on
                    // screen, and wiping them here kills both mid-click.
                    if closing {
                        this.sidebar_selection
                            .set(crate::ui::tab_sidebar::PillTravel::default());
                        this.sidebar_row_motion.release_pressed();
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the right panel may animate. Tests opt in through the same
    /// cell-based switch the sidebar uses, because `cfg!(test)` otherwise
    /// turns OS motion off.
    pub(crate) fn aside_motion_enabled(&self) -> bool {
        #[cfg(test)]
        if self.aside_motion_for_test.get() {
            return true;
        }
        crate::ui::tab_strip::badge_motion_enabled()
    }

    /// Opens the right panel on MOVE and closes it on STATE, the same beats
    /// the left rail uses, so the two asides leave and arrive together.
    pub(crate) fn start_right_panel_motion(&mut self, closing: bool, cx: &mut Context<Self>) {
        if !self.aside_motion_enabled() {
            self.right_panel_motion = None;
            return;
        }
        self.right_panel_motion_gen = self.right_panel_motion_gen.wrapping_add(1);
        let generation = self.right_panel_motion_gen;
        let from = self
            .right_panel_motion
            .map(|motion| motion.visible())
            .unwrap_or(if closing { 1. } else { 0. });
        self.right_panel_motion = Some(crate::ui::tab_strip::PanelMotion::new(
            closing, generation, from,
        ));
        let duration = if closing {
            crate::ui::sidebar_motion::STATE_MS
        } else {
            crate::ui::sidebar_motion::MOVE_MS
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::ui::motion::duration(duration))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .right_panel_motion
                    .is_some_and(|motion| motion.generation == generation)
                {
                    this.right_panel_motion = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn left_panel_open(&self, cx: &gpui::App) -> bool {
        matches!(cx.global::<Config>().tab_bar_position, TabBarPosition::Left)
            && !self.sidebar_collapsed
            && !self.tabs.is_empty()
    }

    pub(crate) fn set_notify_mode(
        &mut self,
        mode: crate::core::config::NotifyMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.notify_on_command_finish = mode);
    }

    pub(crate) fn set_notify_threshold(&mut self, secs: u64, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.notify_threshold_secs = secs.clamp(1, 3600));
    }

    pub(crate) fn set_bell_mode(
        &mut self,
        mode: crate::core::config::BellMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.bell = mode);
    }

    pub(crate) fn set_restore_session(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.restore_session = on);
    }

    /// Takes effect on the next pane: a shell is told where its history lives
    /// when it starts, and nothing can move it afterwards.
    pub(crate) fn set_per_pane_history(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.per_pane_history = on);
    }

    pub(crate) fn set_show_tray_icon(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.show_tray_icon = on);
    }

    /// Saved only: gpui reads the preference this drives once per process, so
    /// it takes hold at the next launch (see `apply_font_thicken` in main.rs).
    pub(crate) fn set_font_thicken(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.font_thicken = on);
    }

    pub(crate) fn set_macos_option_as_alt(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.macos_option_as_alt = on);
    }

    pub(crate) fn set_mouse_hide_while_typing(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.mouse_hide_while_typing = on);
        crate::ui::theme::apply_cursor_hide_mode(cx);
    }

    pub(crate) fn set_focus_follows_mouse(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.focus_follows_mouse = on);
    }

    pub(crate) fn set_mouse_reporting(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.mouse_reporting = on);
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    v.report_mouse = on;
                    cx.notify();
                });
            }
        }
    }

    pub(crate) fn set_mouse_scroll_multiplier(&mut self, mult: f32, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.mouse_scroll_multiplier = mult.clamp(0.1, 10.0)
        });
    }

    pub(crate) fn set_smooth_scroll(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.smooth_scroll = on);
    }

    /// Panes read the modifier off the global config as each wheel event
    /// arrives, so there is nothing to push at them here.
    pub(crate) fn set_mouse_zoom_modifier(
        &mut self,
        modifier: MouseZoomModifier,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.mouse_zoom_modifier = modifier);
    }

    /// Panes read the behavior off the global config as each right mouse-down
    /// arrives, so there is nothing to push at them here.
    pub(crate) fn set_terminal_right_click(
        &mut self,
        behavior: RightClickBehavior,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.terminal_right_click = behavior);
    }

    pub(crate) fn set_clipboard_trim(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.clipboard_trim_trailing_spaces = on);
    }

    pub(crate) fn set_copy_on_select(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.copy_on_select = on);
    }

    pub(crate) fn set_smart_select(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.smart_select = on);
    }

    /// Hands the prompt to the shell's own line editor, or takes it back.
    ///
    /// Live panes carry a cached copy of the flag (see
    /// [`crate::terminal::view::TerminalView::prompt_editor`]), so the switch
    /// has to reach them: without this, only panes opened afterwards would
    /// change hands.
    pub(crate) fn set_prompt_editor(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.prompt_editor = on);
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| v.set_prompt_editor(on, cx));
            }
        }
    }

    pub(crate) fn set_tab_completion(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.tab_completion = on);
    }

    pub(crate) fn set_history_search(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.history_search = on);
    }

    pub(crate) fn set_startup_mode(
        &mut self,
        mode: crate::core::config::StartupMode,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| cfg.startup_mode = mode);
    }

    pub(crate) fn set_remember_window_size(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.remember_window_size = on);
    }

    pub(crate) fn sync_window_title(&self, window: &mut Window, cx: &App) {
        let title = WorkspaceStore::all(cx)
            .get(self.workspace)
            .filter(|w| crate::ui::machine_mirror::pane_count(cx, w).unwrap_or(0) > 0)
            .and_then(|w| crate::ui::machine_mirror::display_name(cx, w))
            .unwrap_or_else(|| "tty7".to_string());
        if *self.window_title.borrow() == title {
            return;
        }
        window.set_window_title(&title);
        *self.window_title.borrow_mut() = title;
    }

    pub(crate) fn focus_active(&self, window: &mut Window, cx: &mut App) {
        self.sync_window_title(window, cx);
        if let Some(settings) = self.settings.as_ref() {
            window.focus(&settings.focus_handle, cx);
            return;
        }
        if self.todo_open {
            let focus = if self.recent_open {
                &self.home_focus
            } else {
                &self.todo_focus
            };
            window.focus(focus, cx);
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            window.focus(&self.home_focus, cx);
            return;
        };
        if let Some(overlay) = tab.diff_overlay.as_ref() {
            window.focus(&overlay.focus_handle, cx);
            return;
        }
        if let Some(leaf) = tab.focus_target() {
            let handle = leaf.focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// Sample which pane holds focus right now and record it against the
    /// active tab.
    ///
    /// A sample only ever writes the truth, but it can only write it when
    /// there is one to read: with focus one handle off the panes it finds no
    /// leaf and leaves the field alone. That is why it is no longer the only
    /// writer (see [`Tty7App::remember_focused_leaf`]) — it stays because the
    /// callers below want the answer settled at a named moment, before a pane
    /// is detached or a tab is torn down and the layout stops being able to
    /// answer at all.
    pub(crate) fn remember_active_pane(&mut self, window: &Window, cx: &App) {
        let active = self.active;
        if let Some(tab) = self.tabs.get_mut(active) {
            if let Some(leaf) = tab.pane.focused_leaf(window, cx) {
                tab.last_focused = Some(leaf.entity_id());
            }
        }
    }

    /// Record `leaf` as the pane its tab comes back to, as focus arrives in it.
    ///
    /// Sampling at switch time asks which leaf holds focus *at that instant*,
    /// and by then focus is routinely somewhere else: the switcher's own
    /// search input, a palette that just closed, the tab strip, a pane
    /// restored and never clicked. The sample then wrote nothing and the tab
    /// kept a stale pane — or the `None` it was born with — and came back to
    /// its first leaf instead of the one the reader was working in (#843).
    ///
    /// Focus-in is the one moment that knows the answer without having to
    /// guess when to look, so it is the primary writer now. The tab is found
    /// by the leaf rather than assumed to be the active one: a pane dragged
    /// into another tab is focused after the move, and it is the tab holding
    /// it now that has to remember it.
    pub(crate) fn remember_focused_leaf(&mut self, leaf: gpui::EntityId) {
        remember_leaf_in(&mut self.tabs, leaf);
    }

    /// Toggle fullscreen, and say how to leave it on the way in.
    ///
    /// Only on the way in, and only from the action: entering is an instant in
    /// which the window buttons disappear, and a window that starts fullscreen
    /// because the setting says so is not a surprise anybody needs explaining.
    /// The chord comes from the keymap rather than from a string, because it is
    /// `F11` on Windows and Linux, `Cmd+Enter` on macOS, and either of them may
    /// have been rebound.
    ///
    /// The hint carries an id of its own, which is what keeps a held-down
    /// `F11` to one notice rather than a column of identical ones: pushing
    /// under an id already on screen replaces that one. Leaving through the
    /// action takes it back too, so a quick in-and-out does not leave the way
    /// out on screen after it has been taken. Leaving some other way — a
    /// window manager with a chord of its own — just lets it time out, which
    /// is a second or two of a stale notice and not worth watching every
    /// frame for.
    fn toggle_fullscreen(&self, window: &mut Window, cx: &mut App) {
        let entering = !window.is_fullscreen();
        window.toggle_fullscreen();
        window.remove_notification::<FullscreenHint>(cx);
        // Nothing disappeared where there were no buttons to begin with, so
        // there is nothing to explain.
        if !entering || !window_controls_drawn(false) {
            return;
        }
        let hint = match crate::ui::home::key_hint("ToggleFullscreen", cx) {
            Some(chord) => t_fmt(L10nKey::AppFullscreenEntered, &[("key", &chord)]),
            // Rebound to nothing at all: still worth saying the buttons are gone,
            // just without naming a key that would not work.
            None => t(L10nKey::AppFullscreenEnteredNoKey).to_string(),
        };
        window.push_notification(
            gpui_component::notification::Notification::new()
                .id::<FullscreenHint>()
                .message(hint),
            cx,
        );
    }

    /// Hand the keyboard to one pane.
    ///
    /// A switch in flight changes which pane is drawn, and gpui resolves a
    /// focused handle against the frame that was drawn — so during a handover
    /// the request is held and honoured by the commit, on the frame that
    /// actually contains the pane. Focusing it now would leave the keyboard
    /// pointing at nothing and drop the next action.
    fn focus_leaf(&mut self, leaf: &PaneSlot, window: &mut Window, cx: &mut App) {
        if self.terminal_activation_frames_left.is_some() {
            self.terminal_focus_leaf = Some(leaf.clone());
            return;
        }
        let handle = leaf.focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn land_pane(
        &mut self,
        slot_id: gpui::EntityId,
        pending: &Entity<crate::ui::pending_pane::PendingPane>,
        parts: Result<crate::terminal::view::ShellParts, String>,
        font_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let staged = self.tabs.iter().enumerate().find_map(|(i, tab)| {
            tab.asleep
                .as_ref()?
                .candidates
                .iter()
                .position(|candidate| {
                    candidate
                        .as_ref()
                        .is_some_and(|slot| slot.entity_id() == slot_id)
                })
                .map(|j| (i, j))
        });
        let wake = staged.is_some() || pending.read(cx).staged_wake;
        if wake
            && (staged.is_none()
                || crate::ui::remote_workspace::workspace_is_preempted(cx, self.workspace))
        {
            // A connecting wake slot has never been published to the tree.
            // Only its new spawn belongs to this attempt, not an attached PTY.
            if let Ok(parts) = parts
                && !parts.restored
            {
                let route = crate::terminal::PaneRoute::for_workspace(parts.workspace.as_ref());
                let host = parts
                    .workspace
                    .as_ref()
                    .map_or(HostId::LOCAL, |ws| ws.target.host_id());
                crate::ui::tree_sync::dispose_unpublished_wake_pane(cx, host, route, parts.pane_id);
            }
            return;
        }
        let parts = match parts {
            Ok(parts) => parts,
            Err(reason) => {
                pending.update(cx, |p, cx| p.fail(reason, cx));
                if let Some((i, _)) = staged {
                    let id = self.tabs[i].tree_id.get();
                    if self
                        .activate_after_wake
                        .is_some_and(|(target, _)| target == id)
                    {
                        self.activate_after_wake = None;
                    }
                    if self
                        .close_after_wake
                        .is_some_and(|(target, _)| target == id)
                    {
                        self.close_after_wake = None;
                        window.push_notification(t(L10nKey::TabCloseWakeRetry), cx);
                    }
                }
                return;
            }
        };
        let still_there = self
            .tabs
            .iter()
            .any(|tab| tab.pane.leaves().iter().any(|l| l.entity_id() == slot_id));
        if !still_there && staged.is_none() {
            self.pending_pane_commands.remove(&slot_id);
            log::info!(
                "pane {} arrived after its slot closed; killing it",
                parts.pane_id
            );
            let route = crate::terminal::PaneRoute::for_workspace(parts.workspace.as_ref());
            kill_pane_off_thread(route, parts.pane_id, cx);
            return;
        }
        let was_focused = pending.read(cx).focus_handle.contains_focused(window, cx);
        let restored = parts.restored;
        let keep_editor_focus =
            pending.read(cx).preserve_editor_focus_on_land && self.editor_has_focus(window, cx);
        let previous_focus = (staged.is_some() || keep_editor_focus).then(|| window.focused(cx));
        let view = build_terminal_view(parts, font_size, window, cx);
        // Constructing a terminal focuses it. A staged candidate is not on
        // screen, and a restored pane must not take focus from the editor
        // that survived the rebuild.
        if let Some(previous_focus) = previous_focus {
            match previous_focus {
                Some(handle) => window.focus(&handle, cx),
                None => window.blur(),
            }
        }
        if !restored {
            let spawn = pending.read(cx).spawn.clone();
            if let Some(command) = agent_resume_command(
                &spawn.agent,
                spawn.agent_session_id.as_deref(),
                spawn.agent_launch_argv.as_deref(),
                cx,
            ) {
                view.read(cx).run_command_line(&command);
            }
        }
        if let Some((i, j)) = staged {
            let asleep = self.tabs[i].asleep.as_mut().unwrap();
            asleep.candidates[j] = Some(PaneSlot::Ready(view));
            if asleep
                .candidates
                .iter()
                .all(|c| matches!(c, Some(PaneSlot::Ready(_))))
            {
                let id = self.tabs[i].tree_id.get();
                if self.wake_tab(i, window, cx) {
                    self.finish_wake_interaction(id, window, cx);
                }
            }
            cx.notify();
            return;
        }
        self.complete_pane_landing(slot_id, view, was_focused, window, cx);
    }

    /// Consume a slot-bound command only after its terminal exists. A retry or
    /// late completion cannot send it twice or type into the newly focused pane.
    fn complete_pane_landing(
        &mut self,
        slot_id: gpui::EntityId,
        view: Entity<TerminalView>,
        was_focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let still_there = self.tabs.iter().any(|tab| {
            tab.pane
                .leaves()
                .iter()
                .any(|leaf| leaf.entity_id() == slot_id)
        });
        let command = self.pending_pane_commands.remove(&slot_id);
        if !still_there {
            return;
        }
        // A pane that finished connecting takes (or clears) the name stored
        // for its id, exactly as one restored synchronously at startup does.
        let owner = view.read(cx).owner_workspace().unwrap_or(self.workspace);
        restore_pane_title(cx, owner, &view);
        let slot = PaneSlot::Ready(view.clone());
        replace_leaf_in(&mut self.tabs, slot_id, slot.clone());
        if let Some(launch) = command {
            launch.run(&view, window, cx);
        }
        if was_focused {
            self.focus_leaf(&slot, window, cx);
        }
        self.refresh_recent_sessions(cx);
        self.save_session(cx);
        cx.notify();
    }

    fn refresh_git_status_all(&mut self, cx: &mut Context<Self>) {
        for leaf in self.tabs.iter().flat_map(|tab| tab.pane.terminals()) {
            leaf.update(cx, |view, cx| view.refresh_git_status_now(cx));
        }
    }

    /// Pushes the committed light/dark answer to the panes whose program asked
    /// for it. A preview is deliberately not pushed: it repaints the picker,
    /// not the theme the user chose.
    fn report_color_scheme_all(&mut self, cx: &mut Context<Self>) {
        let generation = cx
            .try_global::<crate::terminal::palette::ActivePalette>()
            .map_or(0, |palette| palette.generation);
        self.reported_terminal_generation = generation;
        for leaf in self.tabs.iter().flat_map(|tab| tab.pane.terminals()) {
            leaf.update(cx, |view, cx| view.report_color_scheme(cx));
        }
    }

    /// Reports a committed terminal palette revision, including a palette
    /// change that stays within the same light/dark class.
    pub(crate) fn report_color_scheme_if_changed(&mut self, cx: &mut Context<Self>) {
        let generation = cx
            .try_global::<crate::terminal::palette::ActivePalette>()
            .map_or(0, |palette| palette.generation);
        if generation != self.reported_terminal_generation {
            self.report_color_scheme_all(cx);
        }
    }

    fn new_tab_insert_at(&self, cx: &App) -> usize {
        // A child terminal has no row, so a tab opened while it is on screen
        // lands beside the parent row the user can see, not after the hidden
        // child at the end of the list.
        let here = self
            .active_session_row()
            .map(|(index, _)| index)
            .unwrap_or(self.active);
        match cx.global::<Config>().new_tab_position {
            NewTabPosition::AfterCurrent => (here + 1).min(self.tabs.len()),
            NewTabPosition::End => self.tabs.len(),
        }
    }

    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab_with_shell(None, window, cx);
    }

    pub(crate) fn new_tab_at(
        &mut self,
        cwd: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_with_cwd(Some(cwd), None, window, cx);
    }

    /// The existing new-tab menu can offer Pi without changing the user's shell
    /// or global pi executable. Remote panes deliberately do not use this entry.
    pub(crate) fn new_managed_pi_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            crate::terminal::PaneRoute::for_workspace(self.window_workspace(cx).as_ref()),
            crate::terminal::PaneRoute::Local
        ) {
            window.push_notification(t(L10nKey::ModelRouteUnmanaged), cx);
            return;
        }
        let Some(launch) = ManagedPiLaunch::bundled(Vec::new(), window, cx) else {
            return;
        };
        let before = self.tabs.len();
        self.new_tab_with_shell(Some(managed_pi_default_shell(cx)), window, cx);
        if self.tabs.len() > before {
            let slot = self
                .tabs
                .get(self.active)
                .and_then(|tab| tab.pane.leaves().into_iter().next());
            if let Some(slot) = slot {
                self.run_when_pane_lands(&slot, launch, window, cx);
            }
        }
    }

    /// Opens a tab in `cwd` and starts an agent on a one-line prompt. Returns
    /// the new pane's id so the Inbox can jump back to it; `None` when no tab
    /// opened (the reason has already been shown).
    pub(crate) fn launch_inbox_agent(
        &mut self,
        cwd: std::path::PathBuf,
        agent: crate::ui::inbox_tasks::InboxAgent,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::EntityId> {
        let launch = match agent {
            crate::ui::inbox_tasks::InboxAgent::Pi => ManagedPiLaunch::bundled(args, window, cx)?,
            crate::ui::inbox_tasks::InboxAgent::Claude => ManagedPiLaunch::external("claude", args),
        };
        let before = self.tabs.len();
        self.new_tab_with_cwd(Some(cwd), Some(managed_pi_default_shell(cx)), window, cx);
        if self.tabs.len() == before {
            return None;
        }
        let slot = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.pane.leaves().into_iter().next())?;
        let id = slot.entity_id();
        self.run_when_pane_lands(&slot, launch, window, cx);
        Some(id)
    }

    /// Brings the tab holding `pane` forward and focuses that pane.
    pub(crate) fn jump_to_pane(
        &mut self,
        pane: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let found = self.tabs.iter().enumerate().find_map(|(index, tab)| {
            tab.pane
                .leaves()
                .into_iter()
                .find(|leaf| leaf.entity_id() == pane)
                .map(|leaf| (index, leaf))
        });
        let Some((index, leaf)) = found else {
            return false;
        };
        self.activate(index, window, cx);
        self.focus_leaf(&leaf, window, cx);
        true
    }

    /// The pane whose agent session carries `session_id`, if one is open.
    pub(crate) fn pane_for_agent_session(
        &self,
        session_id: &str,
        cx: &App,
    ) -> Option<gpui::EntityId> {
        self.tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find(|view| {
                view.read(cx)
                    .agent_session()
                    .is_some_and(|session| session.session_id.as_deref() == Some(session_id))
            })
            .map(|view| view.entity_id())
    }

    /// Whether `pane` is still one of this window's panes.
    pub(crate) fn has_pane(&self, pane: gpui::EntityId) -> bool {
        self.tabs.iter().any(|tab| {
            tab.pane
                .leaves()
                .iter()
                .any(|leaf| leaf.entity_id() == pane)
        })
    }

    /// Live model and thinking effort reported by `pane`'s agent session, if any.
    pub(crate) fn pane_agent_model_thinking(
        &self,
        pane: gpui::EntityId,
        cx: &App,
    ) -> (Option<String>, Option<String>) {
        let Some(view) = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find(|view| view.entity_id() == pane)
        else {
            return (None, None);
        };
        let Some(session) = view.read(cx).agent_session() else {
            return (None, None);
        };
        (session.model.clone(), session.thinking_level.clone())
    }

    fn run_when_pane_lands(
        &mut self,
        slot: &PaneSlot,
        launch: ManagedPiLaunch,
        window: &mut Window,
        cx: &mut App,
    ) {
        match slot {
            PaneSlot::Ready(view) => launch.run(view, window, cx),
            PaneSlot::Connecting(_) => {
                // Commands for closed slots are discarded, not reassigned.
                self.pending_pane_commands.retain(|id, _| {
                    self.tabs
                        .iter()
                        .any(|tab| tab.pane.leaves().iter().any(|leaf| leaf.entity_id() == *id))
                });
                self.pending_pane_commands.insert(slot.entity_id(), launch);
            }
        }
    }

    /// Opens a new local shell in `cwd`, then types a command only after the
    /// pane exists. LaunchServices uses this for a script/executable selected
    /// in Finder and for `x-man-page:` requests.
    ///
    /// A tab that did not open takes the command with it. `new_tab_with_cwd`
    /// returns early when the spawn fails or the workspace cannot host a local
    /// shell, and writing anyway would type the command into whatever pane was
    /// focused before — a shell the user is mid-line in, or an agent.
    pub(crate) fn new_tab_running(
        &mut self,
        cwd: std::path::PathBuf,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.tabs.len();
        self.new_tab_with_cwd(Some(cwd), None, window, cx);
        if self.tabs.len() == before {
            log::warn!("no tab opened for requested command; not writing it to another pane");
            return;
        }
        if let Some(terminal) = self.focused_leaf(window, cx) {
            terminal.read(cx).run_command_line(&command);
        }
    }

    /// Opens the real terminal for one subagent run as a child tab. The tab is
    /// marked with its parent so the sidebar draws it as a sub-row instead of
    /// a session row, and the tab the user was looking at keeps focus.
    pub(crate) fn open_subagent_terminal(
        &mut self,
        parent: SubagentParent,
        run_id: &str,
        run_name: &str,
        session: &str,
        cwd: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One terminal per run: a later batch carrying the same run must not
        // open a second Pi against the same session file.
        if self.tabs.iter().any(|tab| {
            tab.subagent_of
                .as_ref()
                .is_some_and(|(known, run)| *known == parent && run == run_id)
        }) {
            return;
        }
        // Only a local spawn lands as a ready shell immediately. A remote
        // pane would come back `Connecting`, and the command typed into it
        // would be lost; a subagent on a remote machine keeps the feed page
        // instead of a silently-empty terminal. A pane that ssh'd out of a
        // local window is remote too — its `cwd` names another machine, so
        // checking the workspace alone is not enough.
        if !self.can_spawn_locally(cx) {
            return;
        }
        // The shell is pinned, the way managed Pi pins one: a default-shell
        // spawn reports no `ShellSpec` back, so the session path could only be
        // quoted from a platform guess. Naming the shell is what tells
        // `quote_for_shell` which dialect this pane really speaks.
        let shell = managed_pi_default_shell(cx);
        let slot = match new_terminal(
            self.window_workspace(cx),
            Some(self.workspace),
            self.font_size,
            cwd,
            None,
            Some(shell),
            window,
            cx,
        ) {
            Ok(slot) => slot,
            Err(error) => {
                log::warn!("subagent terminal spawn failed: {error}");
                return;
            }
        };
        if let PaneSlot::Ready(view) = &slot {
            // The session file is a path the shell must read as one argument.
            // Quoted by the pane's own shell rules, not wrapped in bare double
            // quotes, which a `$` or a backtick would escape out of.
            let shell = view.read(cx).shell_spec().map(|spec| spec.program);
            let command = format!(
                "pi --session {}",
                crate::core::shell_quote::quote_for_shell(session, shell.as_deref())
            );
            view.read(cx).run_command_line(&command);
            view.update(cx, |view, cx| {
                view.set_custom_title(Some(run_name.to_string()), cx)
            });
        }
        let mut tab = Tab::new(Pane::leaf(slot));
        tab.subagent_of = Some((parent, run_id.to_string()));
        self.insert_subagent_child_tab(tab, parent.tab);
        cx.notify();
    }

    /// Puts a subagent child right after its parent so the session rows' order
    /// is unchanged; the child draws no row, so it needs no group of its own.
    ///
    /// The tab on screen keeps the selection — a delegation opens this in the
    /// background — but an insert at or before the active index shifts it, so
    /// the active index moves up with the list. Two concurrent delegations
    /// from earlier tabs are what this guards: without it the app silently
    /// looked at a background terminal and the next `activate` recorded the
    /// zoom against the wrong tab.
    pub(crate) fn insert_subagent_child_tab(&mut self, tab: Tab, parent_tab: u64) {
        let index = self.new_tab_insert_at_after_parent(parent_tab);
        self.tabs.insert(index, tab);
        if index <= self.active {
            self.active += 1;
        }
    }

    /// Where a subagent child tab goes: right after its parent, so the order
    /// of the session rows is unaffected and a child never pads the list's
    /// tail. Falls back to the end when the parent is not on screen.
    fn new_tab_insert_at_after_parent(&self, parent_born: u64) -> usize {
        self.tabs
            .iter()
            .position(|tab| tab.born == parent_born)
            .map(|at| at + 1)
            .unwrap_or(self.tabs.len())
    }

    /// The subagent runs of `source`'s snapshot that have no child terminal
    /// yet get one, as soon as their session file is known. Called after the
    /// snapshot changes, deferred out of the terminal's render path.
    pub(crate) fn auto_open_subagent_terminals(
        &mut self,
        source: &gpui::Entity<crate::terminal::view::TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source_id = source.entity_id();
        let Some(parent) = self.tabs.iter().find(|tab| {
            tab.pane
                .leaves()
                .iter()
                .any(|leaf| leaf.terminal().is_some_and(|t| t.entity_id() == source_id))
        }) else {
            return;
        };
        // A child terminal replaying a Pi session can carry its own subagent
        // snapshots. Those are grandchildren, not sessions to open again.
        if parent.subagent_of.is_some() {
            return;
        }
        let parent = SubagentParent {
            tab: parent.born,
            pane: source_id,
        };
        let snapshot = source.read(cx).subagents();
        let Some(snapshot) = snapshot else {
            return;
        };
        // The sidebar draws only the newest `SUB_ROWS_MAX` runs. A child for a
        // run outside that window has no row, so it is unreachable and its PTY
        // is pure waste. Read the same window here so opening, reclaiming and
        // the budget all agree on what is on screen.
        let skip = snapshot
            .runs
            .len()
            .saturating_sub(crate::ui::sidebar_panes::SUB_ROWS_MAX);
        let visible = &snapshot.runs[skip..];
        let in_window = |run_id: &str| visible.iter().any(|run| run.id == run_id);
        // A child whose run a fresh snapshot no longer carries, or which has
        // fallen out of the visible window, has nothing to hang under. Close
        // it rather than unmark it: an unmarked tab becomes an ordinary
        // session, is written into the machine tree, and comes back as an
        // orphan `pi --session` after a restart.
        let orphans: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                let (owner, run_id) = tab.subagent_of.as_ref()?;
                (*owner == parent && !in_window(run_id)).then_some(i)
            })
            .rev()
            .collect();
        let before_active = self.active;
        for index in orphans {
            self.discard_subagent_child(index, cx);
        }
        if self.active != before_active {
            // The tab that was on screen is gone; move the keyboard with the
            // picture rather than leaving focus on a dropped view.
            self.focus_active(window, cx);
            cx.notify();
        }
        // Dismissals for a tab that no longer exists can never match again.
        self.dismissed_subagent_runs
            .retain(|(owner, _)| self.tabs.iter().any(|tab| tab.born == owner.tab));
        // A lost channel still claims its runs are running; the rows are drawn
        // interrupted for exactly this reason. Opening a terminal for one of
        // those would launch a Pi against a session nothing is writing.
        if source
            .read(cx)
            .subagents_stale_cutoff_for(&snapshot)
            .is_some()
        {
            return;
        }
        // A pane that ssh'd out of a local window is remote: its cwd names
        // another machine, so opening a local terminal here would either fail
        // or run a remote path locally. Such a pane keeps the feed page.
        {
            let view = source.read(cx);
            if view.remote_context().is_some() || view.ssh_spec().is_some() {
                return;
            }
        }
        // A cwd the pane cannot name is not the workspace root: passing an
        // empty path would make every spawn fail and retry on the next batch.
        let cwd = source.read(cx).spawnable_cwd();
        // Only runs that are *running now*, still on screen, and do not yet
        // have a child get one. A window opening onto a session with a long
        // history of finished runs must not launch a Pi for each of them.
        let already = self
            .tabs
            .iter()
            .filter(|tab| {
                tab.subagent_of
                    .as_ref()
                    .is_some_and(|(owner, _)| *owner == parent)
            })
            .count();
        let mut budget = crate::ui::sidebar_panes::SUB_ROWS_MAX.saturating_sub(already);
        // Newest first: with more running runs than rows, the ones the sidebar
        // actually shows are the ones that get a terminal.
        let pending: Vec<_> = snapshot
            .runs
            .iter()
            .rev()
            .filter(|run| run.status.running())
            .filter(|run| in_window(&run.id))
            .filter(|run| {
                // A run the user closed by hand stays closed for that run id.
                if self
                    .dismissed_subagent_runs
                    .contains(&(parent, run.id.clone()))
                {
                    return false;
                }
                !self.tabs.iter().any(|tab| {
                    tab.subagent_of
                        .as_ref()
                        .is_some_and(|(owner, known)| *owner == parent && known == &run.id)
                })
            })
            .cloned()
            .collect();
        for run in pending {
            if budget == 0 {
                break;
            }
            let Some(session) = run.session.clone() else {
                // No session file yet. The next snapshot that carries one
                // will try again; opening a shell with no command would only
                // leave a stray tab behind.
                continue;
            };
            self.open_subagent_terminal(
                parent,
                &run.id,
                &run.name,
                &session,
                cwd.clone(),
                window,
                cx,
            );
            budget = budget.saturating_sub(1);
        }
    }

    /// Closes one subagent child tab: kills its PTY, forgets its title and
    /// removes the row without the ordinary close path's confirm, undo entry
    /// or machine-tree close intent — a child was never in the tree. `active`
    /// falls back to the parent when the child was on screen.
    fn discard_subagent_child(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let parent = tab.subagent_of.as_ref().map(|(parent, _)| *parent);
        let terminals = tab.pane.terminals();
        for leaf in &terminals {
            kill_pane_off_thread(leaf.read(cx).pane_route(), leaf.read(cx).pane_id, cx);
        }
        // A zoom parked on a pane of this child must not follow its leaf into
        // whatever tab becomes active next.
        if self.maximized.as_ref().is_some_and(|zoom| {
            terminals
                .iter()
                .any(|leaf| leaf.entity_id() == zoom.entity_id())
        }) {
            self.maximized = None;
        }
        self.forget_pane_titles(cx, &terminals);
        self.tabs.remove(index);
        if self.active == index {
            self.active = parent
                .and_then(|parent| self.tabs.iter().position(|t| t.born == parent.tab))
                .unwrap_or_else(|| self.active.min(self.tabs.len().saturating_sub(1)));
        } else if index < self.active {
            self.active -= 1;
        }
        self.drop_dead_rename();
    }

    /// Uses the terminal that a newly-created window already opened. This keeps
    /// a cold LaunchServices request to one tab rather than creating the
    /// window's default shell and then a second shell for the requested item.
    pub(crate) fn run_in_active_terminal(&self, command: &str, window: &Window, cx: &App) {
        if let Some(terminal) = self.focused_leaf(window, cx) {
            terminal.read(cx).run_command_line(command);
        }
    }

    pub(crate) fn new_tab_with_shell(
        &mut self,
        shell: Option<ShellSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self.tabs.get(self.active).and_then(|t| {
            t.pane
                .focused_or_first(window, cx)
                .and_then(|leaf| leaf.read(cx).spawnable_cwd())
        });
        self.new_tab_with_cwd(cwd, shell, window, cx);
    }

    /// A shell taken out of the new-tab menu, wherever the ⌥ key said to put
    /// it.
    pub(crate) fn open_shell(
        &mut self,
        shell: Option<ShellSpec>,
        at: SpawnWhere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match at {
            SpawnWhere::NewTab => self.new_tab_with_shell(shell, window, cx),
            SpawnWhere::Split => {
                self.split_into(Axis::Horizontal, Some(SpawnAs::Shell(shell)), window, cx)
            }
        }
    }

    fn new_tab_with_cwd(
        &mut self,
        cwd: Option<std::path::PathBuf>,
        shell: Option<ShellSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.guard_local_spawn(window, cx) {
            return;
        }
        let group = self.spawn_group(cwd.as_deref(), cx);
        let tab = match new_terminal(
            self.window_workspace(cx),
            Some(self.workspace),
            self.font_size,
            cwd,
            None,
            shell,
            window,
            cx,
        ) {
            Ok(view) => view,
            Err(e) => {
                log::error!("new tab spawn failed: {e}");
                let text = t_fmt(L10nKey::AppOpenTerminalFailed, &[("error", &e.to_string())]);
                // A retry from the home screen fails the same way; keep the
                // reason on screen rather than only in a toast that leaves.
                self.startup_error = Some(gpui::SharedString::from(text.clone()));
                window.push_notification(text, cx);
                cx.notify();
                return;
            }
        };
        let new_tab = Tab::new(Pane::leaf(tab));
        group.seat(&new_tab);
        self.show_new_tab(new_tab, window, cx);
    }

    fn show_new_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        // Something opened, so whatever the last failure was is stale.
        self.startup_error = None;
        self.cancel_wake_activation();
        self.close_after_wake = None;
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        self.tabs.insert(insert_at, tab);
        self.active = insert_at;
        self.todo_open = false;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn open_native_ssh_tab(
        &mut self,
        spec: Box<crate::daemon::protocol::NativeSshSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self.tabs.get(self.active).and_then(|t| {
            t.pane
                .focused_or_first(window, cx)
                .and_then(|leaf| leaf.read(cx).cwd())
        });
        let view = match new_terminal_native(self.font_size, cwd, spec, window, cx) {
            Ok(view) => view,
            Err(e) => {
                log::error!("native SSH spawn failed: {e}");
                window.push_notification(
                    t_fmt(
                        L10nKey::AppSshConnectionFailed,
                        &[("error", &e.to_string())],
                    ),
                    cx,
                );
                return;
            }
        };
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        self.tabs
            .insert(insert_at, Tab::new(Pane::leaf(PaneSlot::Ready(view))));
        self.active = insert_at;
        self.todo_open = false;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn respawn_native_ssh_in_place(
        &mut self,
        dead: &Entity<TerminalView>,
        spec: Box<crate::daemon::protocol::NativeSshSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = dead.read(cx).cwd();
        // A respawn dials a new process, which is issued a new pane id: the
        // user's name for the pane has to follow it to the id it now has.
        let (title, owner, old_host, old_pane) = {
            let view = dead.read(cx);
            (
                view.custom_title().map(str::to_string),
                view.owner_workspace().unwrap_or(self.workspace),
                view.host_id(),
                view.pane_id,
            )
        };
        let fresh = match new_terminal_native(self.font_size, cwd, spec, window, cx) {
            Ok(view) => view,
            Err(e) => {
                log::error!("native SSH respawn failed: {e}");
                window.push_notification(
                    t_fmt(L10nKey::AppSshReconnectFailed, &[("error", &e.to_string())]),
                    cx,
                );
                return;
            }
        };
        let (new_host, new_pane) = {
            let view = fresh.read(cx);
            (view.host_id(), view.pane_id)
        };
        // A reused pane id must not inherit a dead pane's name.
        restore_pane_title(cx, owner, &fresh);
        if (old_host, old_pane) != (new_host, new_pane) {
            crate::core::session::WorkspaceStore::remember_pane_title(
                cx, owner, old_host, old_pane, None,
            );
        }
        if let Some(title) = title {
            fresh.update(cx, |view, cx| {
                view.set_custom_title(Some(title.clone()), cx)
            });
            crate::core::session::WorkspaceStore::remember_pane_title(
                cx,
                owner,
                new_host,
                new_pane,
                Some(title),
            );
        }
        replace_leaf_in(
            &mut self.tabs,
            dead.entity_id(),
            PaneSlot::Ready(fresh.clone()),
        );
        self.maximized = None;
        self.focus_leaf(&PaneSlot::Ready(fresh), window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        self.split_into(axis, None, window, cx);
    }

    /// `spawn` of `None` is what ⌘D has always done: copy the pane being split
    /// — same shell, or the same host dialled again. A `Some` names the new
    /// pane outright, which is how a row taken out of the new-tab menu with ⌥
    /// held lands beside the current pane instead of in a tab of its own.
    pub(crate) fn split_into(
        &mut self,
        axis: Axis,
        spawn: Option<SpawnAs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.todo_open {
            return;
        }
        self.settle_running_pane_motion(window, cx);
        let Some(target) = self
            .tabs
            .get(self.active)
            .and_then(|t| t.pane.focused_or_first(window, cx))
        else {
            return;
        };
        if !self.guard_local_spawn(window, cx) {
            return;
        }
        let cwd = target.read(cx).spawnable_cwd();
        let spawn = match spawn {
            Some(spawn) => spawn,
            // A stored spec is resolved against the saved host before it is
            // dialled; one handed in by a caller was just built from that host
            // and needs no second pass.
            None => match target.read(cx).ssh_spec() {
                Some(spec) => {
                    SpawnAs::Ssh(crate::ui::ssh_connect::resolve_persisted_ssh_spec(spec, cx))
                }
                None => SpawnAs::Shell(target.read(cx).shell_spec()),
            },
        };
        let new = match spawn {
            SpawnAs::Ssh(spec) => {
                match new_terminal_native(self.font_size, cwd, spec, window, cx) {
                    Ok(view) => PaneSlot::Ready(view),
                    Err(e) => {
                        log::error!("native SSH split spawn failed: {e}");
                        window.push_notification(
                            t_fmt(
                                L10nKey::AppSshConnectionFailed,
                                &[("error", &e.to_string())],
                            ),
                            cx,
                        );
                        return;
                    }
                }
            }
            SpawnAs::Shell(shell) => {
                match new_terminal(
                    self.window_workspace(cx),
                    Some(self.workspace),
                    self.font_size,
                    cwd,
                    None,
                    shell,
                    window,
                    cx,
                ) {
                    Ok(view) => view,
                    Err(e) => {
                        log::error!("split spawn failed: {e}");
                        window.push_notification(
                            t_fmt(L10nKey::AppSplitPaneFailed, &[("error", &e.to_string())]),
                            cx,
                        );
                        return;
                    }
                }
            }
        };
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab
                .pane
                .split_leaf(target.entity_id(), axis, false, new.clone())
            {
                self.invalidate_zoom_motion();
                self.maximized = None;
                self.start_pane_open(new.entity_id(), window, cx);
                self.focus_leaf(&new, window, cx);
                self.save_session(cx);
                self.split_confirmation_gen = self.split_confirmation_gen.wrapping_add(1);
                let generation = self.split_confirmation_gen;
                self.split_confirmation = Some((new.entity_id(), generation));
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1200))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.split_confirmation_gen == generation {
                            this.split_confirmation = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }
        }
    }

    pub(crate) fn reveal_pane(
        &mut self,
        leaf_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, slot)) = self.tabs.iter().enumerate().find_map(|(i, tab)| {
            tab.pane
                .leaves()
                .into_iter()
                .find(|l| l.entity_id().as_u64() == leaf_id)
                .map(|slot| (i, slot))
        }) else {
            return false;
        };
        self.activate(index, window, cx);
        if self
            .maximized
            .as_ref()
            .is_some_and(|m| m.entity_id() != slot.entity_id())
        {
            self.maximized = None;
        }
        self.tabs[index].last_focused = Some(slot.entity_id());
        // A named pane outranks the tab's own focus target; `focus_leaf` holds
        // it until the frame that draws it.
        self.focus_leaf(&slot, window, cx);
        cx.notify();
        true
    }

    pub(crate) fn local_window_chrome(&self, cx: &App) -> bool {
        cfg!(target_os = "windows")
            && !self.tabs.is_empty()
            && cx.global::<Config>().tab_bar_position == TabBarPosition::Left
    }

    /// Header actions always name their pane, never whichever terminal was
    /// focused before the pointer reached the button.
    ///
    /// The close button on a pane's own title bar is the deliberate, named
    /// gesture for that pane, so it closes at once. The inline question
    /// belongs to the sidebar's rows and to its pane picker, where the target
    /// is a hair's width from its neighbours and a second press is cheap.
    pub(crate) fn close_pane_header(
        &mut self,
        id: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        self.close_named_pane_inner(tab.tree_id.get(), id, false, window, cx);
    }

    /// Close a pane named somewhere other than its own header — the sidebar's
    /// pane picker — where closing still asks first.
    pub(crate) fn close_named_pane(
        &mut self,
        tab_id: tty7_core::core::machine::TabId,
        id: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_named_pane_inner(tab_id, id, true, window, cx);
    }

    /// `ask` carries whether a destructive pane still raises the inline
    /// question; the source of the click decides, not the pane.
    fn close_named_pane_inner(
        &mut self,
        tab_id: tty7_core::core::machine::TabId,
        id: gpui::EntityId,
        ask: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.tree_id.get() == tab_id) else {
            return;
        };
        let Some(slot) = self.tabs[index]
            .pane
            .leaves()
            .into_iter()
            .find(|slot| slot.entity_id() == id)
        else {
            return;
        };
        if let Some(terminal) = slot.terminal() {
            if ask && let Some(reason) = self.leaf_close_reason(terminal, cx) {
                self.ask_before_closing(
                    CloseTarget::Pane {
                        tab: tab_id,
                        leaf: id,
                    },
                    reason,
                    window,
                    cx,
                );
            } else {
                self.close_confirmed_pane(tab_id, id, window, cx);
            }
        } else {
            // A connecting pane has no process to kill; removing its slot also
            // makes the async spawn completion discard its eventual result.
            if index == self.active {
                self.maximized = None;
            }
            match self.tabs[index].pane.close_leaf(id) {
                CloseOutcome::RemoveSelf => self.close_tab_inner(index, true, window, cx),
                CloseOutcome::Collapsed => {
                    self.drop_dead_rename();
                    if index == self.active {
                        self.focus_active(window, cx);
                    }
                    self.save_session(cx);
                    cx.notify();
                }
                CloseOutcome::NotFound => {}
            }
        }
    }

    pub(crate) fn zoom_pane_header(
        &mut self,
        id: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(slot) = tab
            .pane
            .leaves()
            .into_iter()
            .find(|slot| slot.entity_id() == id)
        else {
            return;
        };
        let Some(terminal) = slot.terminal().cloned() else {
            return;
        };
        let was_zoomed = self
            .maximized
            .as_ref()
            .is_some_and(|leaf| leaf.entity_id() == id);
        if was_zoomed {
            self.maximized = None;
        } else if tab.pane.leaves().len() > 1 {
            self.maximized = Some(terminal);
        } else {
            return;
        }
        self.start_zoom_motion(id, !was_zoomed, cx);
        remember_leaf_in(&mut self.tabs, id);
        self.focus_leaf(&slot, window, cx);
        cx.notify();
    }

    fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_open {
            return;
        }
        self.close_pane_inner(true, window, cx);
    }

    /// Close one pane by identity. Deferred closes must not resolve the pane
    /// from whichever one happens to be focused when the animation ends.
    fn close_pane_of(
        &mut self,
        tab: tty7_core::core::machine::TabId,
        pane: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The warning belongs to the pane being closed, not to whichever pane
        // happens to hold the focus when the animation ends.
        let reason = self
            .tabs
            .iter()
            .position(|candidate| candidate.tree_id.get() == tab)
            .and_then(|index| {
                self.tabs[index]
                    .pane
                    .leaves()
                    .into_iter()
                    .find(|slot| slot.entity_id() == pane)
                    .and_then(|slot| slot.terminal().cloned())
            })
            .and_then(|leaf| self.leaf_close_reason(&leaf, cx));
        if let Some(reason) = reason {
            self.ask_before_closing(CloseTarget::Pane { tab, leaf: pane }, reason, window, cx);
            return;
        }
        self.close_confirmed_pane(tab, pane, window, cx);
    }

    /// Only unconfirmed closes resolve the current focus. A confirmation
    /// closes the original pane by identity through `close_confirmed_pane`.
    ///
    /// `settle` asks for the collapse to be seen: a split pane hands its share
    /// of the width over before it goes, and only then does the tree change.
    fn close_pane_inner(&mut self, settle: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_running_pane_motion(window, cx);
        if let Some(reason) = self.focused_pane_close_reason(window, cx) {
            if let Some(tab) = self.tabs.get(self.active)
                && let Some(leaf) = tab.pane.focused_or_first(window, cx)
            {
                self.ask_before_closing(
                    CloseTarget::Pane {
                        tab: tab.tree_id.get(),
                        leaf: leaf.entity_id(),
                    },
                    reason,
                    window,
                    cx,
                );
            }
            return;
        }
        if settle && self.start_pane_close(window, cx) {
            return;
        }
        self.invalidate_zoom_motion();
        self.maximized = None;
        let focused = self.tabs.get(self.active).and_then(|tab| {
            tab.pane
                .leaves()
                .into_iter()
                .find(|l| l.contains_focused(window, cx))
                .and_then(|l| l.terminal().cloned())
        });
        let outcome = match self.tabs.get_mut(self.active) {
            Some(tab) => tab.pane.close_focused(window, cx),
            None => return,
        };
        match outcome {
            // A final pane takes its tab with it.
            CloseOutcome::RemoveSelf => {
                self.close_tab_inner(self.active, false, window, cx);
            }
            CloseOutcome::NotFound => {
                let single = self
                    .tabs
                    .get(self.active)
                    .is_some_and(|tab| tab.pane.leaves().len() <= 1);
                if single {
                    self.close_tab_inner(self.active, false, window, cx);
                }
            }
            CloseOutcome::Collapsed => {
                if let Some(leaf) = &focused {
                    kill_pane_off_thread(leaf.read(cx).pane_route(), leaf.read(cx).pane_id, cx);
                    self.forget_pane_titles(cx, std::slice::from_ref(leaf));
                }
                self.drop_dead_rename();
                self.focus_active(window, cx);
                self.save_session(cx);
                cx.notify();
            }
        }
    }

    fn on_child_exited(
        &mut self,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = view.entity_id();
        for asleep in self.tabs.iter_mut().filter_map(|t| t.asleep.as_mut()) {
            if let Some(slot) = asleep
                .candidates
                .iter_mut()
                .find(|s| s.as_ref().is_some_and(|s| s.entity_id() == id))
            {
                *slot = None;
                cx.notify();
                return;
            }
        }
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.pane.leaves().iter().any(|l| l.entity_id() == id))
        else {
            return;
        };
        if view.read(cx).ssh_disconnected() {
            cx.notify();
            return;
        }
        match self.tabs[index].pane.close_leaf(view.entity_id()) {
            CloseOutcome::RemoveSelf => self.close_tab(index, window, cx),
            CloseOutcome::NotFound => {}
            CloseOutcome::Collapsed => {
                kill_pane_off_thread(view.read(cx).pane_route(), view.read(cx).pane_id, cx);
                self.forget_pane_titles(cx, std::slice::from_ref(&view));
                self.drop_dead_rename();
                if index == self.active {
                    self.invalidate_zoom_motion();
                    self.maximized = None;
                    self.focus_active(window, cx);
                }
                self.save_session(cx);
                cx.notify();
            }
        }
    }

    fn cycle_pane(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_open {
            return;
        }
        let leaves = match self.tabs.get(self.active) {
            Some(tab) => tab.pane.leaves(),
            None => return,
        };
        if leaves.len() < 2 {
            return;
        }
        self.invalidate_zoom_motion();
        self.maximized = None;
        let current = leaves
            .iter()
            .position(|l| l.contains_focused(window, cx))
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % leaves.len()
        } else {
            (current + leaves.len() - 1) % leaves.len()
        };
        let leaf = leaves[next].clone();
        self.focus_leaf(&leaf, window, cx);
        cx.notify();
    }

    fn focus_pane_dir(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_open {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(from) = tab.pane.focused_leaf(window, cx) else {
            return;
        };
        let back = tab.focus_origin(from.entity_id(), dir);
        let Some(target) = tab.pane.neighbor_in_dir(dir, back, window, cx) else {
            return;
        };
        let live: Vec<gpui::EntityId> = tab.pane.leaves().iter().map(|l| l.entity_id()).collect();
        let (from, to) = (from.entity_id(), target.entity_id());
        let active = self.active;
        if let Some(tab) = self.tabs.get_mut(active) {
            tab.remember_focus_origin(from, to, dir, &live);
        }
        self.invalidate_zoom_motion();
        self.maximized = None;
        self.focus_leaf(&target, window, cx);
        cx.notify();
    }

    fn resize_pane(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_open {
            return;
        }
        let changed = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.pane.resize_focused_pane(dir, RESIZE_STEP, window, cx));
        if changed {
            self.save_session(cx);
            cx.notify();
        }
    }

    fn swap_pane(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_open {
            return;
        }
        let (from, len) = match self.tabs.get(self.active) {
            Some(tab) => (tab.pane.focused_index(window, cx), tab.pane.leaves().len()),
            None => return,
        };
        if len < 2 {
            return;
        }
        let from = from.unwrap_or(0);
        let to = if forward {
            (from + 1) % len
        } else {
            (from + len - 1) % len
        };
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.pane.swap_leaf_indices(from, to) {
                self.invalidate_zoom_motion();
                self.maximized = None;
                self.save_session(cx);
                cx.notify();
            }
        }
    }

    /// The patch of the layout a pane being dragged would land on, lit up.
    ///
    /// Also records that landing as the one a drop would take, so the drop and
    /// the highlight can never disagree: a zone the tree refuses to carry out
    /// is neither drawn nor remembered, and releasing over it does nothing.
    fn pane_landing(&self, window: &Window, cx: &App) -> Option<gpui::AnyElement> {
        use crate::ui::pane_drag;

        if self.cross_window_drop.get().is_some() {
            return None;
        }
        let from = pane_drag::lifted(&self.pane_drag)?;
        let area = self.pane_area.get()?;
        let tab = self.tabs.get(self.active)?;
        let leaves = tab.pane.leaves();
        let slot = leaves.iter().find(|l| l.entity_id() == from)?;
        let bounds = pane_drag::leaf_bounds(&tab.pane, area, self.pane_edges.get());
        let zone = pane_drag::zone_at(area, &bounds, window.mouse_position())?;
        // The zone comes back naming its target by position, which only means
        // anything against this frame's leaves. Drawn against the panes here,
        // and remembered as the panes so the drop that reads it back a frame
        // later is looking for the same ones.
        let here = zone.map(|i| leaves.get(i).cloned())?;
        let pinned = zone.map(|i| leaves.get(i).map(|l| l.entity_id()))?;
        let rect = pane_drag::landing(
            &tab.pane,
            slot,
            here,
            area,
            self.pane_viewport.get()?,
            self.pane_edges.get(),
        )?;
        pane_drag::set_landing(&self.pane_drag, pinned);

        let accent = cx.theme().drag_border;
        Some(
            div()
                .absolute()
                .left(rect.origin.x - area.origin.x)
                .top(rect.origin.y - area.origin.y)
                .w(rect.size.width)
                .h(rect.size.height)
                .rounded(px(6.))
                .border_2()
                .border_color(accent)
                .bg(accent.opacity(0.15))
                .into_any_element(),
        )
    }

    /// The patch of the layout a tab held over it would be grafted into, lit
    /// up — and, while that is on offer, the strip held still underneath it.
    ///
    /// A tab is dragged with the same grip that reorders it, so the two
    /// readings share one gesture: over the strip or the sidebar it is a
    /// reorder, out over the panes it is a merge. Suspending the reorder is
    /// what keeps the drop from being both.
    fn tab_landing(&self, window: &Window, cx: &App) -> Option<gpui::AnyElement> {
        self.tab_merge.set(None);
        let dragged = crate::ui::reorder::dragged_tab(&self.reorder);
        let offer = dragged.and_then(|id| self.tab_landing_rect(id, window));
        crate::ui::reorder::suspend(&self.reorder, offer.is_some());
        let (zone, rect) = offer?;
        let area = self.pane_area.get()?;
        self.tab_merge.set(Some((dragged?, zone)));

        let accent = cx.theme().drag_border;
        Some(
            div()
                .absolute()
                .left(rect.origin.x - area.origin.x)
                .top(rect.origin.y - area.origin.y)
                .w(rect.size.width)
                .h(rect.size.height)
                .rounded(px(6.))
                .border_2()
                .border_color(accent)
                .bg(accent.opacity(0.15))
                .into_any_element(),
        )
    }

    /// Where the tab `id` would land in the tab on screen, if it can land there
    /// at all — it cannot land in itself, and there is nothing to land in while
    /// a pane is zoomed over the layout.
    fn tab_landing_rect(
        &self,
        id: tty7_core::core::machine::TabId,
        window: &Window,
    ) -> Option<(
        crate::ui::pane_drag::DropZone<gpui::EntityId>,
        Bounds<Pixels>,
    )> {
        use crate::ui::pane_drag;

        if self.maximized.is_some() {
            return None;
        }
        let area = self.pane_area.get()?;
        let host = self.tabs.get(self.active)?;
        if host.tree_id.get() == id {
            return None;
        }
        let sub = &self.tabs.iter().find(|t| t.tree_id.get() == id)?.pane;
        let leaves = host.pane.leaves();
        let bounds = pane_drag::leaf_bounds(&host.pane, area, self.pane_edges.get());
        let zone = pane_drag::tab_zone_at(area, &bounds, window.mouse_position())?;
        // Named by pane rather than by position for the drop a frame later,
        // the same way a pane drag's landing is.
        let here = zone.map(|i| leaves.get(i).cloned())?;
        let pinned = zone.map(|i| leaves.get(i).map(|l| l.entity_id()))?;
        let rect = pane_drag::graft_landing(
            &host.pane,
            sub,
            here,
            area,
            self.pane_viewport.get()?,
            self.pane_edges.get(),
        )?;
        Some((pinned, rect))
    }

    /// Merges a dragged tab into the tab on screen, where the last painted
    /// frame said it would go.
    ///
    /// The panes come across as they were arranged, and the tab they came from
    /// goes away with them — nothing is killed and nothing is respawned, so a
    /// shell mid-command carries on through the move. What the source tab held
    /// besides panes is the tab's own: its name goes, and its overlays come
    /// along only where the tab receiving them has none of its own to lose.
    fn merge_tab(
        &mut self,
        source: tty7_core::core::machine::TabId,
        zone: crate::ui::pane_drag::DropZone<gpui::EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self.tabs.iter().position(|t| t.tree_id.get() == source) else {
            return;
        };
        let Some(host) = self.tabs.get(self.active) else {
            return;
        };
        if host.tree_id.get() == source {
            return;
        }
        let leaves = host.pane.leaves();
        let Some(zone) = zone.map(|id| leaves.iter().find(|l| l.entity_id() == id).cloned()) else {
            return;
        };

        let mut moved = self.tabs.remove(from);
        if from < self.active {
            self.active -= 1;
        }
        // Lifted out rather than cloned: these are the live terminals, and a
        // graft that finds nowhere to put them has to be able to hand them
        // back intact.
        let sub = std::mem::replace(&mut moved.pane, crate::ui::pane::Pane::Empty);
        let first = sub.first_leaf();
        let grafted = match self.tabs.get_mut(self.active) {
            Some(host) => crate::ui::pane_drag::graft(&mut host.pane, sub, zone),
            None => Err(sub),
        };
        if let Err(sub) = grafted {
            moved.pane = sub;
            self.tabs.insert(from, moved);
            if from <= self.active {
                self.active += 1;
            }
            return;
        }
        let host = &mut self.tabs[self.active];
        if host.code.is_none() {
            host.code = moved.code;
        }
        if host.diff_overlay.is_none() {
            host.diff_overlay = moved.diff_overlay;
        }
        self.drop_dead_rename();
        self.maximized = None;
        if let Some(leaf) = first {
            self.focus_leaf(&leaf, window, cx);
        }
        self.save_session(cx);
        cx.notify();
    }

    /// The caret between two tabs where a pane carried up to the strip — or
    /// out to the sidebar — would become a tab of its own.
    ///
    /// The reverse of grafting a tab in, and read the same way: offered only
    /// when the drop would change something, which for a detach means the pane
    /// has somewhere to leave. The last pane in a tab is already a tab, so
    /// nothing lights up for it.
    fn detach_caret(&self, window: &Window, cx: &App) -> Option<gpui::AnyElement> {
        self.pane_detach.set(None);
        let pane = crate::ui::pane_drag::lifted(&self.pane_drag)?;
        let tab = self.tabs.get(self.active)?;
        if tab.pane.leaves().len() < 2 {
            return None;
        }
        if !tab.pane.leaves().iter().any(|l| l.entity_id() == pane) {
            return None;
        }
        // The pane's own landing is read later in the frame and answers nothing
        // while the pointer is up here, so the two are never both on offer;
        // the drop takes this one first regardless.
        let (at, caret) = self.detach_slot(window, cx)?;
        self.pane_detach.set(Some((pane, at)));

        let accent = cx.theme().drag_border;
        Some(
            div()
                .absolute()
                .left(caret.origin.x)
                .top(caret.origin.y)
                .w(caret.size.width)
                .h(caret.size.height)
                .rounded_full()
                .bg(accent)
                .into_any_element(),
        )
    }

    /// Which gap between tabs the pointer is in, as the tab a newcomer would
    /// be inserted before and the caret marking it — on the strip, or on the
    /// sidebar, whichever the pointer is over.
    ///
    /// `viewport` and the pointer are both in the window's outer coordinates.
    fn detach_slot(&self, window: &Window, cx: &App) -> Option<(usize, Bounds<Pixels>)> {
        self.detach_slot_at(window.mouse_position(), window, cx)
    }

    pub(crate) fn detach_slot_at(
        &self,
        pointer: gpui::Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<(usize, Bounds<Pixels>)> {
        /// How far above its first row the sidebar's band starts, so the gap
        /// over that row is inside it.
        const BAND_REACH: f32 = 6.;

        // The two surfaces never share a window: the sidebar *is* the tab bar
        // when it is up, and the strip is what stands in for it when it is not.
        let vertical = matches!(cx.global::<Config>().tab_bar_position, TabBarPosition::Left)
            && !self.tabs.is_empty();
        let viewport = window.viewport_size();
        let pad = gpui_component::window_paddings(window);
        // The band each surface claims, read off the tabs it drew rather than
        // measured as an element of its own: the chips and the rows are the
        // only part of either surface a drop has anything to say about, and a
        // band derived from them cannot disagree with the gaps measured inside
        // it. Stretched past the outermost tab so the empty space beyond —
        // where the strip keeps its New Tab button, where the sidebar keeps
        // nothing at all — still reads as "after everything".
        let band = |axis: Axis, drawn: &[(usize, Bounds<Pixels>)]| {
            let top = drawn.iter().map(|(_, b)| b.origin.y).reduce(Pixels::min)?;
            let left = drawn.iter().map(|(_, b)| b.origin.x).reduce(Pixels::min)?;
            let right = drawn
                .iter()
                .map(|(_, b)| b.origin.x + b.size.width)
                .reduce(Pixels::max)?;
            Some(match axis {
                Axis::Horizontal => strip_band(viewport, pad),
                Axis::Vertical => Bounds {
                    origin: point(left, top - px(BAND_REACH)),
                    size: size(
                        right - left,
                        (viewport.height - top + px(BAND_REACH)).max(px(0.)),
                    ),
                },
            })
        };

        // Sorted by where they were drawn rather than by tab: the sidebar
        // groups its rows, and a strip that has scrolled shows a window of
        // chips. What the pointer is between is a matter of the screen.
        let measured = |slots: &[Bounds<Pixels>]| -> Vec<(usize, Bounds<Pixels>)> {
            slots
                .iter()
                .enumerate()
                .filter(|(_, b)| b.size.width > px(0.) && b.size.height > px(0.))
                .map(|(i, b)| (i, *b))
                .collect()
        };
        let surfaces = [
            (!vertical).then(|| (Axis::Horizontal, measured(&self.strip_slots.borrow()))),
            self.sidebar_open(cx)
                .then(|| (Axis::Vertical, measured(&self.sidebar_slots.borrow()))),
        ];
        let (axis, mut drawn) = surfaces
            .into_iter()
            .flatten()
            .find(|(axis, drawn)| band(*axis, drawn).is_some_and(|b| b.contains(&pointer)))?;
        let lead = |b: &Bounds<Pixels>| match axis {
            Axis::Horizontal => b.origin.x,
            Axis::Vertical => b.origin.y,
        };
        drawn.sort_by(|(_, a), (_, b)| lead(a).as_f32().total_cmp(&lead(b).as_f32()));

        let row: Vec<Bounds<Pixels>> = drawn.iter().map(|(_, b)| *b).collect();
        let (gap, caret) = crate::ui::pane_drag::insertion(&row, axis, pointer)?;
        // The gap counts tabs on screen; what an insert needs is a place in the
        // list. Past the last tab drawn is the end of the list, which is not
        // the same thing as the last tab drawn plus one: a strip too narrow to
        // show every chip has tabs on either side of the ones it drew.
        let at = drawn.get(gap).map(|(i, _)| *i).unwrap_or(self.tabs.len());
        Some((at, caret))
    }

    /// Insertion index in `self.tabs` for an incoming cross-window tab dropped
    /// at target-local `pointer`. Uses the exact sidebar/strip gap when over
    /// the tab bar, and appends to the end otherwise.
    pub(crate) fn dock_insert_index(
        &self,
        pointer: gpui::Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> usize {
        self.detach_slot_at(pointer, window, cx)
            .map(|(at, _)| at)
            .unwrap_or(self.tabs.len())
    }

    /// Removes a user tab (and any subagent child tabs attached to it) from
    /// this window for cross-window transfer without killing any live terminal.
    pub(crate) fn take_tab_for_transfer(
        &mut self,
        tab_id: tty7_core::core::machine::TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Tab, Vec<Tab>)> {
        let index = self
            .tabs
            .iter()
            .position(|t| t.subagent_of.is_none() && t.tree_id.get() == tab_id)?;
        let was_active = index == self.active;
        if was_active {
            self.remember_active_pane(window, cx);
        }
        crate::ui::tree_sync::intend_close(cx, self.workspace, tab_id);
        let mut moved = self.tabs.remove(index);
        if was_active
            && let Some(zoomed) = self.maximized.take()
        {
            let belongs = moved
                .pane
                .leaves()
                .iter()
                .any(|leaf| leaf.entity_id() == zoomed.entity_id());
            if belongs {
                moved.zoomed = Some(zoomed);
            } else {
                self.maximized = Some(zoomed);
            }
        }
        if index < self.active {
            self.active -= 1;
        }
        // Carry any hidden subagent child tabs that belong to `moved.born`.
        let parent_born = moved.born;
        let mut children = Vec::new();
        let mut i = 0;
        while i < self.tabs.len() {
            if self.tabs[i]
                .subagent_of
                .as_ref()
                .is_some_and(|(parent, _)| parent.tab == parent_born)
            {
                children.push(self.tabs.remove(i));
                if i < self.active {
                    self.active -= 1;
                }
            } else {
                i += 1;
            }
        }

        self.sidebar_close_confirm = None;
        self.top_tab_close_confirm = None;
        self.sidebar_preview.cancel();
        self.drop_dead_rename();

        if self.tabs.is_empty() {
            self.active = 0;
            self.maximized = None;
        } else {
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len() - 1;
            }
            // Prefer landing on a user tab rather than a hidden subagent child.
            if self.tabs[self.active].subagent_of.is_some()
                && let Some(next_user) = self.tabs.iter().position(|t| t.subagent_of.is_none())
            {
                self.active = next_user;
            }
            if was_active {
                self.maximized = self.tabs[self.active].zoomed.take();
                self.focus_active(window, cx);
            }
        }
        self.save_session(cx);
        cx.notify();
        Some((moved, children))
    }

    /// Removes `pane_id` from the active tab for cross-window transfer.
    ///
    /// When the active tab is a split, only that pane leaves (wrapped in a
    /// fresh tab). When it is a single-pane tab, the whole tab transfers — if
    /// `require_remaining` is true (tear-off into empty space), refused when
    /// this window only has one user tab.
    pub(crate) fn take_pane_for_transfer(
        &mut self,
        pane_id: gpui::EntityId,
        require_remaining: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Tab, Vec<Tab>)> {
        let active = self.tabs.get(self.active)?;
        let leaves = active.pane.leaves();
        if !leaves.iter().any(|l| l.entity_id() == pane_id) {
            return None;
        }
        if leaves.len() <= 1 {
            if require_remaining && self.user_tab_count() <= 1 {
                return None;
            }
            let tab_id = active.tree_id.get();
            return self.take_tab_for_transfer(tab_id, window, cx);
        }

        self.remember_active_pane(window, cx);
        let tab = self.tabs.get_mut(self.active)?;
        let slot = tab
            .pane
            .leaves()
            .into_iter()
            .find(|l| l.entity_id() == pane_id)?;
        let slot = tab.pane.take_leaf(&slot)?;
        if self
            .maximized
            .as_ref()
            .is_some_and(|m| m.entity_id() == pane_id)
        {
            self.maximized = None;
        }
        self.drop_dead_rename();
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
        Some((Tab::new(crate::ui::pane::Pane::leaf(slot)), Vec::new()))
    }

    /// Drains every user tab (plus attached subagent children) from this window
    /// for whole-window re-docking, returning `(bundles, active_bundle_index)`.
    pub(crate) fn take_all_tabs_for_transfer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<(Tab, Vec<Tab>)>, usize) {
        self.remember_active_pane(window, cx);
        let active_born = self.tabs.get(self.active).map(|t| t.born);
        let zoomed = self.maximized.take();
        let all = std::mem::take(&mut self.tabs);
        self.active = 0;

        let mut users = Vec::new();
        let mut children = Vec::new();
        for mut tab in all {
            if tab.subagent_of.is_some() {
                children.push(tab);
            } else {
                crate::ui::tree_sync::intend_close(cx, self.workspace, tab.tree_id.get());
                if let Some(ref z) = zoomed
                    && tab.pane.leaves().iter().any(|l| l.entity_id() == z.entity_id())
                {
                    tab.zoomed = Some(z.clone());
                }
                users.push(tab);
            }
        }

        let active_offset = active_born
            .and_then(|born| users.iter().position(|t| t.born == born))
            .unwrap_or(0);
        let bundles = users
            .into_iter()
            .map(|tab| {
                let born = tab.born;
                let mut attached = Vec::new();
                let mut i = 0;
                while i < children.len() {
                    if children[i]
                        .subagent_of
                        .as_ref()
                        .is_some_and(|(parent, _)| parent.tab == born)
                    {
                        attached.push(children.remove(i));
                    } else {
                        i += 1;
                    }
                }
                (tab, attached)
            })
            .collect();

        self.sidebar_close_confirm = None;
        self.top_tab_close_confirm = None;
        self.sidebar_preview.cancel();
        self.drop_dead_rename();
        self.save_session(cx);
        cx.notify();
        (bundles, active_offset)
    }

    fn seat_transferred_tabs(
        &mut self,
        bundles: Vec<(Tab, Vec<Tab>)>,
        active_offset: usize,
        insert_at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if bundles.is_empty() {
            return;
        }
        if let Some(prev) = self.tabs.get_mut(self.active) {
            prev.zoomed = self.maximized.take();
        }
        let mut cursor = insert_at.min(self.tabs.len());
        let target_ws = self.workspace;
        let mut new_active = cursor;

        for (offset, (tab, children)) in bundles.into_iter().enumerate() {
            let retarget = |t: &Tab, window: &Window, cx: &mut Context<Self>| {
                t.group.set(None);
                t.tree_id.set(tty7_core::core::machine::TabId::new());
                for view in t.pane.terminals() {
                    view.update(cx, |v, cx| {
                        v.set_owner_workspace(Some(target_ws), window, cx);
                    });
                }
            };
            retarget(&tab, window, cx);
            let at = cursor;
            self.tabs.insert(at, tab);
            if offset == active_offset {
                new_active = at;
            }
            cursor += 1;
            for child in children {
                retarget(&child, window, cx);
                self.tabs.insert(cursor, child);
                cursor += 1;
            }
        }

        self.active = new_active.min(self.tabs.len().saturating_sub(1));
        self.maximized = self.tabs[self.active].zoomed.take();
        self.todo_open = false;
        self.recent_open = false;
        self.subagent_page = None;
        self.focus_active(window, cx);
    }

    /// Inserts transferred tab(s) from `source_ws`, activates them, and syncs
    /// the machine tree once `source_ws` has drained its close ops.
    pub(crate) fn receive_transferred_tabs(
        &mut self,
        bundles: Vec<(Tab, Vec<Tab>)>,
        active_offset: usize,
        insert_at: usize,
        source_ws: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.seat_transferred_tabs(bundles, active_offset, insert_at, window, cx);
        if !crate::ui::tree_sync::defer_until_source_idle(cx, source_ws, self.workspace) {
            self.save_session(cx);
        }
        cx.notify();
    }

    /// Takes a dragged pane out of its tab and gives it one of its own, where
    /// the last painted frame's caret said.
    ///
    /// Nothing is spawned and nothing is killed: the pane that leaves is the
    /// same pane, still running whatever it was running.
    fn detach_pane(
        &mut self,
        pane: gpui::EntityId,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Which pane the tab being left comes back to, settled while the one
        // that is leaving is still in it to be ruled out.
        self.remember_active_pane(window, cx);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(slot) = tab
            .pane
            .leaves()
            .into_iter()
            .find(|l| l.entity_id() == pane)
        else {
            return;
        };
        // Refused for the last pane in a tab, which is what makes a drop that
        // would change nothing do nothing.
        let Some(slot) = tab.pane.take_leaf(&slot) else {
            return;
        };
        let cwd = slot
            .terminal()
            .and_then(|view| view.read(cx).spawnable_cwd());
        let group = self.spawn_group(cwd.as_deref(), cx);
        let fresh = Tab::new(crate::ui::pane::Pane::leaf(slot));
        group.seat(&fresh);
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, fresh);
        self.maximized = None;
        self.active = at;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// Puts a dragged pane down where the last painted frame said it would go.
    ///
    /// Both ends of the drop are named by pane rather than by position, so a
    /// pane that closed between the frame that offered the landing and this one
    /// leaves the drop with nothing to land against, and it is refused.
    fn drop_pane(
        &mut self,
        from: gpui::EntityId,
        zone: crate::ui::pane_drag::DropZone<gpui::EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let leaves = tab.pane.leaves();
        let here = |id| leaves.iter().find(|l| l.entity_id() == id).cloned();
        let (Some(moved), Some(zone)) = (here(from), zone.map(here)) else {
            return;
        };
        if !crate::ui::pane_drag::apply(&mut tab.pane, &moved, zone) {
            return;
        }
        self.maximized = None;
        self.focus_leaf(&moved, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// The tab whose terminal is currently being rendered. During a sidebar
    /// switch this remains the outgoing tab until the selection's frame has
    /// painted, so the two surfaces do not compete in the click's critical
    /// path.
    fn terminal_tab_index(&self) -> usize {
        self.tabs
            .iter()
            .position(|tab| Some(tab.tree_id.get()) == self.terminal_tab)
            .unwrap_or(self.active)
    }

    /// Declare to the pane registry which terminals are on screen this
    /// frame: the terminal tab, nobody else's. Stated per frame rather than
    /// maintained at every tab operation, the way `scm_sync_watchers` is.
    /// Entity ids only — reading the entities here would put them into the
    /// window's tracked set, which is exactly what the registry routes
    /// around.
    fn declare_displayed_panes(&self, cx: &App) {
        let active = self.terminal_tab_index();
        let terminals_visible = !self.todo_open;
        crate::terminal::view::declare_displayed(
            cx,
            self.tabs.iter().enumerate().flat_map(|(i, tab)| {
                tab.pane.leaves().into_iter().filter_map(move |slot| {
                    Some((
                        slot.terminal()?.entity_id(),
                        terminals_visible && i == active,
                    ))
                })
            }),
        );
    }

    pub(crate) fn active_pane_id(&self, cx: &gpui::App) -> Option<u64> {
        let focus = self.tabs.get(self.active)?.focus_target()?;
        let terminal = focus.terminal()?;
        Some(terminal.read(cx).pane_id)
    }

    pub(crate) fn active_agent_session(
        &self,
        cx: &gpui::App,
    ) -> Option<(u64, crate::core::cli_agent::AgentSessionState)> {
        let focus = self.tabs.get(self.active)?.focus_target()?;
        let terminal = focus.terminal()?;
        let terminal = terminal.read(cx);
        Some((terminal.pane_id, terminal.agent_session()?))
    }

    /// The neighbouring tab in the order the strip shows them, wrapping at
    /// the ends — no switcher, no MRU (#867). "Shows" matters with the
    /// sidebar grouping tabs: the next row is not always the next index.
    fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.visual_tab_order(cx);
        // A child terminal is not a row, so cycling from it starts at the
        // parent's place in the list, not at its own index.
        let here = self
            .active_session_row()
            .map(|(index, _)| index)
            .unwrap_or(self.active);
        if let Some(next) = step_in_order(&order, here, forward) {
            self.activate(next, window, cx);
        }
    }

    /// A subagent sub-row was clicked. When the run has a real child terminal
    /// (auto-opened at delegation), activate that tab: it renders with the
    /// terminal's own grid and needs no feed overlay. Until a child exists —
    /// the run has no session file yet — fall back to the feed page.
    pub(crate) fn activate_subagent_run(
        &mut self,
        index: usize,
        leaf: gpui::EntityId,
        run_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent_tab) = self.tabs.get(index).map(|tab| tab.born) else {
            return;
        };
        let parent = SubagentParent {
            tab: parent_tab,
            pane: leaf,
        };
        let child = self.tabs.iter().position(|tab| {
            tab.subagent_of
                .as_ref()
                .is_some_and(|(owner, run)| *owner == parent && run == run_id)
        });
        if let Some(child) = child {
            self.activate(child, window, cx);
        } else {
            self.activate(index, window, cx);
            self.show_subagent_run(leaf, run_id.to_string(), window, cx);
        }
    }

    pub(crate) fn cancel_wake_activation(&mut self) {
        self.activate_after_wake = None;
    }

    pub(crate) fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A tab is woken by being looked at, the way a browser reloads a
        // discarded tab when it is selected: a tab on screen is always a
        // running one, so there is no third state to draw. A wake that fails
        // leaves the tab asleep and the window where it was.
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let asleep = tab.is_asleep();
        let id = tab.tree_id.get();
        self.cancel_wake_activation();
        if asleep {
            if !self.wake_tab(index, window, cx) {
                if self.wake_is_connecting(index, cx)
                    && let Some(active) = self.tabs.get(self.active)
                {
                    self.activate_after_wake = Some((id, active.tree_id.get()));
                }
                return;
            }
            if index == self.active {
                self.focus_active(window, cx);
            }
        }
        // Any tab switch leaves a subagent feed page behind: it covered the
        // outgoing pane, and coming back to a session must show its terminal.
        self.close_subagent_page(cx);
        if self.mark_tab_attention_read(index, true, cx) {
            cx.notify();
        }
        if self.top_tab_close_confirm.take().is_some() {
            cx.notify();
        }
        if index == self.active {
            if std::mem::take(&mut self.todo_open) {
                self.focus_active(window, cx);
                cx.notify();
            }
            return;
        }
        self.cancel_editor_definition();
        let returning_from_todo = std::mem::take(&mut self.todo_open);
        self.remember_active_pane(window, cx);
        self.invalidate_zoom_motion();
        if let Some(outgoing) = self.tabs.get_mut(self.active) {
            outgoing.zoomed = self.maximized.take();
        }
        self.active = index;
        // The sidebar scrolls the row it just activated into view, and the row
        // does it, through this flag: the list's direct children are group
        // blocks rather than rows, so a tab index handed to `scroll_to_item`
        // would name a block and jump the list to it. The flag is cleared by
        // the frame that drew the row.
        self.sidebar_reveal
            .set(Some(self.tabs[index].tree_id.get()));
        self.maximized = self.tabs[index].zoomed.take().filter(|leaf| {
            self.tabs[index]
                .pane
                .leaves()
                .iter()
                .any(|candidate| candidate.entity_id() == leaf.entity_id())
        });
        // The click is owed the highlight, the reveal and the zoom. The
        // terminal grid — the expensive part of a switch — is the next
        // frame's, and the focus follows the grid: gpui builds its focus path
        // from the elements that were actually drawn, so focusing the incoming
        // pane a frame early would leave the keyboard pointing at a handle the
        // frame does not contain.
        self.terminal_activation_frames_left = Some(1);
        self.terminal_focus_leaf = None;
        self.terminal_focus_from = Some(window.focused(cx));
        self.activate_tail_generation += 1;
        self.activate_refresh_roots = self.code_panel_visible() && !returning_from_todo;
        cx.notify();
    }

    /// Advance the sidebar-to-terminal handover by one frame.
    ///
    /// One frame is spent drawing the selection with the outgoing grid still
    /// on screen; the next one hands the body to the tab that was clicked. A
    /// click that arrives while the countdown runs restarts it, and the commit
    /// reads `active` when it finally runs, so a burst of clicks lands on the
    /// tab chosen last instead of building a terminal per click.
    fn settle_terminal_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.terminal_activation_frames_left {
            Some(0) => self.commit_terminal_activation(window, cx),
            Some(frames) => {
                self.terminal_activation_frames_left = Some(frames - 1);
                // This frame is the sidebar's alone; the terminal is owed the
                // next one. Asked for here because with motion off nothing else
                // would ask, and legal only from inside a draw — which is why
                // the countdown is read here and not in `activate`.
                window.request_animation_frame();
            }
            None => {}
        }
    }

    /// Hand the body to the tab the selection is on. The grid, not the state:
    /// the zoom, the focus and the highlight moved with the click.
    fn commit_terminal_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_activation_frames_left = None;
        let Some(target) = self.tabs.get(self.active).map(|tab| tab.tree_id.get()) else {
            return;
        };
        if Some(target) == self.terminal_tab {
            self.terminal_focus_leaf = None;
            self.terminal_focus_from = None;
            // The terminal is already on screen, but this activation still
            // owes the non-visual tail (diff/history/tree/session persistence).
            // Do not let the fast path discard that work.
            self.activate_tail_pending = true;
            window.request_animation_frame();
            cx.notify();
            return;
        }
        self.terminal_tab = Some(target);
        // The keyboard moves with the picture, and only now: the tab being
        // left keeps the focus for the one frame it is still drawn in. It only
        // moves if the switch still owns it — anything that claimed the
        // keyboard in between (a rename box, a palette) keeps it.
        let claimed = self
            .terminal_focus_from
            .take()
            .is_some_and(|was| window.focused(cx) != was);
        if claimed {
            self.terminal_focus_leaf = None;
        } else {
            match self.terminal_focus_leaf.take() {
                Some(slot)
                    if self.tabs[self.active]
                        .pane
                        .leaves()
                        .iter()
                        .any(|candidate| candidate.entity_id() == slot.entity_id()) =>
                {
                    self.focus_leaf(&slot, window, cx)
                }
                Some(_) | None if self.activate_refresh_roots => {
                    self.file_tree.focus_handle.focus(window, cx)
                }
                Some(_) | None => self.focus_active(window, cx),
            }
        }
        // The switch's slow half is owed to the frame after the terminal is
        // on screen, not to the click. Asked for here for the same reason the
        // countdown asks: with motion off nothing else would draw that frame.
        self.activate_tail_pending = true;
        window.request_animation_frame();
        cx.notify();
    }

    /// The half of [`Self::activate`] that answers to no click: what the old
    /// inline tail did, once the handover has painted and the highlight is on
    /// screen.
    fn activate_tail(&mut self, window: &mut Window, cx: &mut Context<Self>, refresh_roots: bool) {
        self.maybe_refresh_diff_overlay(cx);
        self.refresh_recent_sessions(cx);
        if refresh_roots && self.code_panel_visible() && !self.todo_open {
            self.file_tree_refresh_roots(window, cx);
        }
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn hibernate_menu_target(
        &self,
        id: tty7_core::core::machine::TabId,
        asleep: bool,
    ) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.tree_id.get() == id && tab.is_asleep() == asleep)
    }

    /// Whether tab `index` can be put to sleep right now (#762).
    ///
    /// Not while it is connecting: a pane still on its way has no id the
    /// machine knows, so it would be lost rather than stopped. Not with a
    /// native SSH pane in a remote window either — that pane runs on this
    /// computer, beyond the reach of the machine asked to stop the tab. Not on
    /// a machine whose server cannot do it. And not the one tab left awake:
    /// the window has to have something on screen, and looking at a tab is
    /// what wakes it.
    pub(crate) fn can_hibernate_tab(&self, index: usize, cx: &App) -> bool {
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        if self.tabs.iter().any(|child| {
            child
                .subagent_of
                .as_ref()
                .is_some_and(|(parent, _)| parent.tab == tab.born)
        }) || tab.subagent_of.is_some()
            || tab.is_asleep()
            // Attention belongs to the live pane, not the tab. Do not discard
            // an unread result (or its group count) to save memory.
            || tab.agent_unread_count(cx) != 0
            || tab.pane.terminals().iter().any(|v| v.read(cx).has_subagents() || v.read(cx).agent_session().is_some_and(|s| s.status == crate::core::cli_agent::AgentStatus::Waiting))
            || !crate::ui::tree_sync::can_hibernate_on(cx, self.workspace)
        {
            return false;
        }
        let leaves = tab.pane.leaves();
        let all_hibernatable = !leaves.is_empty()
            && leaves.iter().all(|leaf| match leaf {
                PaneSlot::Ready(view) => view.read(cx).ssh_spec().is_none(),
                PaneSlot::Connecting(_) => false,
            });
        all_hibernatable && self.awake_tab_besides(index).is_some()
    }

    /// The tab to show instead of `index` when that one goes to sleep: the
    /// nearest awake workspace tab.
    fn awake_tab_besides(&self, index: usize) -> Option<usize> {
        (0..self.tabs.len())
            .filter(|&i| {
                i != index && self.tabs[i].subagent_of.is_none() && !self.tabs[i].is_asleep()
            })
            .min_by_key(|&i| i.abs_diff(index))
    }

    /// Put tab `index` to sleep: stop its panes, keep its place (#762).
    ///
    /// The window lets go of the panes first and the machine stops them after,
    /// from the sync this ends with. That order is what keeps a stopped pane
    /// from reading as one that died: by the time its shell exits there is no
    /// view left here to take the exit as a reason to close the pane, or the
    /// tab with it. The machine, for its part, marks the tab before it stops
    /// anything, so a restore reading the tree in between never takes the
    /// panes for dead ones and spawns them straight back.
    pub(crate) fn hibernate_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "windows")]
        if crate::ui::agent_ask_center::has_unsettled(window.window_handle(), cx) {
            return;
        }
        if !self.can_hibernate_tab(index, cx) {
            return;
        }
        if index == self.active {
            let Some(next) = self.awake_tab_besides(index) else {
                return;
            };
            self.activate(next, window, cx);
        }
        self.put_to_sleep(index, window, cx);
    }

    /// The part of [`Self::hibernate_tab`] that does not ask whether it may:
    /// the tab lets go of its panes and keeps what a wake needs instead.
    fn put_to_sleep(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index).filter(|t| !t.is_asleep()) else {
            return;
        };
        let (mut view, home) = tab.label_view(Some(window), cx);
        view.live = false;
        view.status = None;
        let mut layout = pane_to_session(&tab.pane, cx);
        // A view attached after a reconnect may never have seen the spawn spec.
        // Fill that hole from the same daemon records a restart would use.
        if let Some(machine) = crate::ui::machine_mirror::MachineMirrors::machine(
            cx,
            WorkspaceStore::host_of(cx, self.workspace),
        ) {
            fill_sleep_shells(&mut layout, &machine.panes);
        }
        let tab = &mut self.tabs[index];
        let panes = std::mem::replace(&mut tab.pane, Pane::Empty);
        tab.zoomed = None;
        tab.last_focused = None;
        tab.focus_origin.clear();
        tab.asleep = Some(Asleep {
            layout,
            view,
            home,
            candidates: Vec::new(),
        });
        drop(panes);
        self.save_session(cx);
        cx.notify();
    }

    /// Bring a sleeping tab back, through the restore every pane takes after a
    /// reboot: each pane is spawned in its old one's place, opens on the screen
    /// that one left behind, and resumes its agent session when it had one.
    /// Returns whether the tab is awake now; a tab none of whose panes could
    /// be started stays asleep, and says so.
    pub(crate) fn wake_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.get(index).is_some_and(|t| {
            t.is_asleep()
                && (crate::ui::remote_workspace::workspace_is_preempted(cx, self.workspace)
                    || !crate::ui::tree_sync::can_hibernate_on(cx, self.workspace)
                    || crate::ui::tree_sync::sleep_pending(cx, self.workspace, t.tree_id.get()))
        }) {
            return false;
        }
        let Some(mut asleep) = self.tabs.get_mut(index).and_then(|t| t.asleep.take()) else {
            return true;
        };
        let pane_ws = self.window_workspace(cx);
        let layout = redial_native_ssh(&asleep.layout);
        let pane = stage_wake(
            &layout,
            &mut asleep.candidates,
            |leaf, previous| match previous {
                Some(PaneSlot::Connecting(p)) => {
                    if matches!(
                        p.read(cx).state,
                        crate::ui::pending_pane::PendingState::Failed(_)
                    ) {
                        p.update(cx, |p, cx| p.retrying(cx));
                        start_pane_spawn(p.clone(), window, cx);
                    }
                    previous.cloned()
                }
                Some(slot) => Some(slot.clone()),
                None => match session_to_pane(
                    pane_ws.as_ref(),
                    self.workspace,
                    leaf,
                    None,
                    self.font_size,
                    window,
                    cx,
                ) {
                    Some(Pane::Leaf(slot)) => {
                        if let PaneSlot::Connecting(pending) = &slot {
                            pending.update(cx, |p, _| p.staged_wake = true);
                        }
                        Some(slot)
                    }
                    _ => None,
                },
            },
        );
        let tab = &mut self.tabs[index];
        let Some(pane) = pane else {
            let failed = asleep.candidates.iter().any(Option::is_none);
            tab.asleep = Some(asleep);
            if failed {
                window.push_notification(t(L10nKey::TabWakeFailed), cx);
            }
            return false;
        };
        tab.pane = pane;
        tab.last_focused = None;
        self.save_session(cx);
        cx.notify();
        true
    }

    pub(crate) fn discard_staged_wakes(&mut self, cx: &mut Context<Self>) {
        self.cancel_wake_activation();
        self.close_after_wake = None;
        for tab in &mut self.tabs {
            let Some(asleep) = &mut tab.asleep else {
                continue;
            };
            for view in std::mem::take(&mut asleep.candidates)
                .into_iter()
                .flatten()
                .filter_map(|slot| slot.terminal().cloned())
            {
                let view = view.read(cx);
                // Ready but still staged: no layout operation has named this
                // candidate. Detach from restored panes, never kill them.
                if !view.restored() {
                    let (host, route, pane) = (view.host_id(), view.pane_route(), view.pane_id);
                    crate::ui::tree_sync::dispose_unpublished_wake_pane(cx, host, route, pane);
                }
            }
        }
        cx.notify();
    }

    fn finish_wake_interaction(
        &mut self,
        id: tty7_core::core::machine::TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((target, origin)) = self.activate_after_wake
            && target == id
        {
            self.activate_after_wake = None;
            if self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.tree_id.get() == origin)
                && let Some(index) = self.tabs.iter().position(|tab| tab.tree_id.get() == target)
            {
                let already_selected = index == self.active;
                self.activate(index, window, cx);
                if already_selected {
                    self.focus_active(window, cx);
                }
            }
        }
        if let Some((target, closing)) = self.close_after_wake
            && target == id
        {
            self.close_after_wake = None;
            if self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.tree_id.get() == closing)
            {
                self.close_tab_inner(self.active, true, window, cx);
            }
        }
    }

    fn wake_is_connecting(&self, index: usize, cx: &App) -> bool {
        // After wake_tab, any missing leaf means this attempt cannot finish
        // just by waiting for the outstanding remote spawns.
        self.tabs[index].asleep.as_ref().is_some_and(|asleep| {
            asleep.candidates.iter().all(Option::is_some)
                && asleep.candidates.iter().flatten().any(|slot| {
                    matches!(slot, PaneSlot::Connecting(p) if matches!(p.read(cx).state, crate::ui::pending_pane::PendingState::Connecting))
                })
        })
    }

    // Layout deltas can select a sleeping tab without going through the sidebar.
    pub(crate) fn wake_active_if_asleep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some_and(Tab::is_asleep) {
            self.activate(self.active, window, cx);
        }
    }

    /// Whether tab `index` has a pane zoomed over hidden siblings — what the
    /// chrome marks so the state is readable without toggling it (#752).
    ///
    /// Zoom rides with its tab (#599): the active tab's lives in
    /// `self.maximized`, every other tab's is parked in `Tab::zoomed`. Either
    /// can name a pane that exited while nobody was looking, which is why the
    /// answer is asked of the layout rather than of the handle alone.
    pub(crate) fn tab_is_zoomed(&self, index: usize) -> bool {
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        let zoom = match index == self.active {
            true => self.maximized.as_ref(),
            false => tab.zoomed.as_ref(),
        };
        zoom.is_some_and(|zoom| {
            tab.pane
                .zoom_hides_siblings(|slot| slot.entity_id() == zoom.entity_id())
        })
    }

    fn invalidate_zoom_motion(&mut self) {
        self.zoom_motion = None;
    }

    /// Grows a pane into the split it was just placed in.
    ///
    /// The tree is already final by the time this runs — what moves is the
    /// width the two panes share, handed over on one clock, so the pane
    /// staying behind stretches exactly as fast as the newcomer takes shape.
    /// With motion off (the OS setting, or a test) the split simply stands at
    /// its resting size, which is what every geometry test measures.
    fn start_pane_open(&mut self, pane: gpui::EntityId, window: &Window, cx: &mut Context<Self>) {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return;
        }
        let Some(split) = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.pane.split_above(pane))
        else {
            return;
        };
        let (from, to) = (split.opened(), split.ratio());
        if (from - to).abs() < 0.01 {
            return;
        }
        split.set_moving(true);
        split.set(from);
        split.freeze_neighbour_grid(pane);
        crate::ui::pane::start_layout_motion(pane, false);
        let generation = self.next_pane_layout_generation();
        self.drive_pane_layout_motion(
            PaneLayoutMotion {
                generation,
                tab: self
                    .tabs
                    .get(self.active)
                    .map(|tab| tab.tree_id.get())
                    .unwrap(),
                pane,
                split,
                from,
                to,
                closing: false,
            },
            window,
            cx,
        );
    }

    /// Starts the collapse a split pane is owed before it closes. Answers
    /// `false` when there is nothing to animate — the last pane in a tab, or a
    /// pane whose split is not on screen.
    fn start_pane_close(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return false;
        }
        // `close_pane_inner` settles whatever beat was running before it
        // arrives here, so there is never one to defer to: a close always
        // collapses what is on screen now.
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        if tab.pane.leaves().len() < 2 {
            return false;
        }
        let Some(pane) = tab
            .pane
            .leaves()
            .into_iter()
            .find(|leaf| leaf.contains_focused(window, cx))
            .map(|leaf| leaf.entity_id())
        else {
            return false;
        };
        let tab_id = self.tabs.get(self.active).map(|tab| tab.tree_id.get());
        tab_id.is_some_and(|tab| self.start_named_pane_close(tab, pane, window, cx))
    }

    fn start_named_pane_close(
        &mut self,
        tab_id: tty7_core::core::machine::TabId,
        pane: gpui::EntityId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return false;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|tab| tab.tree_id.get() == tab_id)
        else {
            return false;
        };
        let Some(split) = tab.pane.split_above(pane) else {
            return false;
        };
        let (from, to) = (split.ratio(), split.collapsed());
        if (from - to).abs() < 0.01 {
            return false;
        }
        split.set_moving(true);
        split.freeze_grids();
        crate::ui::pane::start_layout_motion(pane, true);
        let generation = self.next_pane_layout_generation();
        self.drive_pane_layout_motion(
            PaneLayoutMotion {
                generation,
                tab: self
                    .tabs
                    .get(self.active)
                    .map(|tab| tab.tree_id.get())
                    .unwrap(),
                pane,
                split,
                from,
                to,
                closing: true,
            },
            window,
            cx,
        );
        true
    }

    fn next_pane_layout_generation(&mut self) -> u64 {
        self.pane_layout_gen = self.pane_layout_gen.wrapping_add(1);
        self.pane_layout_gen
    }

    /// Hands the width over frame by frame, then lets go of the pane.
    ///
    /// The clock is the app's own: a `with_animation` element cannot drive a
    /// number that lives in the pane tree, and the tree is where the width has
    /// to move for the layout to actually reflow. Sixteen milliseconds a step
    /// is one frame at the rate the window repaints anyway.
    fn drive_pane_layout_motion(
        &mut self,
        motion: PaneLayoutMotion,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let generation = motion.generation;
        let closing = motion.closing;
        let pane = motion.pane;
        let split = motion.split.clone();
        let (from, to) = (motion.from, motion.to);
        let tab = motion.tab;
        split.set_moving(true);
        self.pane_layout_motion = Some(motion);
        cx.spawn_in(window, async move |this, cx| {
            let started = std::time::Instant::now();
            let authored = crate::ui::pane::LAYOUT_MOTION_MS as f32;
            let total = crate::ui::motion::duration(authored as u64).as_secs_f32() * 1000.;
            let mut landed = false;
            loop {
                // A timer, not `on_next_frame`: a minimized or occluded window
                // presents no frames, and a closing pane must still be removed.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                let t = (started.elapsed().as_secs_f32() * 1000. / total).min(1.);
                // A user on the divider owns the width from then on; the beat
                // stops rather than fight for the number.
                let progress = if t >= 1. {
                    1.
                } else {
                    crate::ui::pane::layout_progress(
                        started.elapsed().as_secs_f32() * authored / total,
                    )
                };
                let keep = this
                    .update_in(cx, |this, _window, cx| {
                        if !this
                            .pane_layout_motion
                            .as_ref()
                            .is_some_and(|running| running.generation == generation)
                        {
                            return false;
                        }
                        if !split.set(from + (to - from) * progress) {
                            return false;
                        }
                        crate::ui::pane::update_layout_progress(pane, progress);
                        landed = t >= 1.;
                        cx.notify();
                        !landed
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if !this
                    .pane_layout_motion
                    .as_ref()
                    .is_some_and(|running| running.generation == generation)
                {
                    return;
                }
                split.set_moving(false);
                crate::terminal::element::clear_frozen_grids();
                this.pane_layout_motion = None;
                crate::ui::pane::clear_layout_motion(pane);
                if closing {
                    this.remove_confirmed_pane(tab, pane, window, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Ends whatever width beat is in flight. An opening pane lands where it
    /// was headed; a collapse finishes its close now, so the pane it was
    /// letting go of is gone by the time the caller changes the tree.
    fn settle_running_pane_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(motion) = self.pane_layout_motion.take() else {
            return;
        };
        motion.split.set(motion.to);
        motion.split.set_moving(false);
        crate::terminal::element::clear_frozen_grids();
        crate::ui::pane::clear_layout_motion(motion.pane);
        if motion.closing {
            self.remove_confirmed_pane(motion.tab, motion.pane, window, cx);
        }
    }

    fn start_zoom_motion(
        &mut self,
        pane: gpui::EntityId,
        zooming_in: bool,
        cx: &mut Context<Self>,
    ) {
        let generation = self
            .zoom_motion
            .map_or(1, |motion| motion.generation.wrapping_add(1));
        if !crate::ui::tab_strip::badge_motion_enabled() {
            self.zoom_motion = None;
            return;
        }
        let motion = ZoomMotion {
            generation,
            tab: self.active,
            pane,
            zooming_in,
        };
        self.zoom_motion = Some(motion);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::ui::motion::duration(PANE_ZOOM_CLEANUP_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .zoom_motion
                    .is_some_and(|motion| motion.generation == generation)
                {
                    this.zoom_motion = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Zoom the pane being worked in over its siblings, or put the layout back.
    ///
    /// Both directions name the pane outright rather than leaving it to
    /// whatever holds focus at the instant the toggle lands (#869). Un-zooming
    /// hands the tab the pane that was zoomed as its answer before focusing it:
    /// that pane was the only one on screen to work in, and the tab's memory is
    /// written by focus-in alone, which nothing promises has caught up. Zooming
    /// with focus off the panes — a palette just closed, the tab strip — takes
    /// the pane the tab remembers, the one switching back to it would focus,
    /// and not whichever leaf the layout happens to list first.
    fn toggle_maximize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_open {
            return;
        }
        if let Some(leaf) = self.maximized.take() {
            let pane_id = leaf.entity_id();
            remember_leaf_in(&mut self.tabs, pane_id);
            self.start_zoom_motion(pane_id, false, cx);
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.pane.leaves().len() < 2 {
            return;
        }
        let leaf = tab
            .pane
            .focused_leaf(window, cx)
            .or_else(|| tab.focus_target())
            .and_then(|slot| slot.terminal().cloned());
        if let Some(leaf) = leaf {
            let handle = leaf.read(cx).focus_handle.clone();
            let pane_id = leaf.entity_id();
            self.maximized = Some(leaf);
            self.start_zoom_motion(pane_id, true, cx);
            window.focus(&handle, cx);
            cx.notify();
        }
    }

    pub(crate) fn ask_before_closing_top_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.top_tab_close_confirm = self.tabs.get(index).map(|tab| tab.tree_id.get());
        cx.notify();
    }

    pub(crate) fn cancel_top_tab_close(&mut self, cx: &mut Context<Self>) {
        self.top_tab_close_confirm = None;
        cx.notify();
    }

    pub(crate) fn confirm_top_tab_close(
        &mut self,
        id: tty7_core::core::machine::TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.top_tab_close_confirm.take() != Some(id) {
            return;
        }
        if let Some(index) = self.tabs.iter().position(|tab| tab.tree_id.get() == id) {
            self.close_tab(index, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_inner(index, false, window, cx);
    }

    pub(crate) fn ask_before_closing_sidebar_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let reason = self.tab_close_reason(index, cx);
        let hint = reason
            .as_ref()
            .map(close_hint)
            .unwrap_or_else(|| t(L10nKey::TabContextCloseTab).to_string());
        self.sidebar_close_confirm = Some(SidebarCloseConfirm {
            tab: tab.tree_id.get(),
            leaf: None,
            reason,
            hint,
        });
        cx.notify();
    }

    pub(crate) fn confirm_sidebar_tab_close(
        &mut self,
        id: tty7_core::core::machine::TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(confirm) = self.sidebar_close_confirm.take() else {
            return;
        };
        if confirm.tab != id {
            self.sidebar_close_confirm = Some(confirm);
            return;
        }
        let Some(index) = self.tabs.iter().position(|tab| tab.tree_id.get() == id) else {
            cx.notify();
            return;
        };
        if let Some(leaf_id) = confirm.leaf {
            self.close_confirmed_pane(id, leaf_id, window, cx);
        } else {
            if let Some(reason) = self.tab_close_reason(index, cx)
                && confirm.reason.as_ref() != Some(&reason)
            {
                self.sidebar_close_confirm = Some(SidebarCloseConfirm {
                    tab: id,
                    leaf: None,
                    hint: close_hint(&reason),
                    reason: Some(reason),
                });
                cx.notify();
                return;
            }
            self.close_tab_inner(index, true, window, cx);
        }
    }

    fn close_confirmed_pane(
        &mut self,
        tab_id: tty7_core::core::machine::TabId,
        leaf_id: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settle_running_pane_motion(window, cx);
        if crate::ui::tab_strip::badge_motion_enabled()
            && self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.tree_id.get() == tab_id)
        {
            if let Some(split) = self.tabs[self.active].pane.split_above(leaf_id) {
                let from = split.ratio();
                let to = split.collapsed();
                crate::ui::pane::start_layout_motion(leaf_id, true);
                let generation = self.next_pane_layout_generation();
                self.drive_pane_layout_motion(
                    PaneLayoutMotion {
                        generation,
                        tab: tab_id,
                        pane: leaf_id,
                        split,
                        from,
                        to,
                        closing: true,
                    },
                    window,
                    cx,
                );
                return;
            }
        }
        self.remove_confirmed_pane(tab_id, leaf_id, window, cx);
    }

    fn remove_confirmed_pane(
        &mut self,
        tab_id: tty7_core::core::machine::TabId,
        leaf_id: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.tree_id.get() == tab_id) else {
            return;
        };
        let Some(leaf) = self.tabs[index]
            .pane
            .leaves()
            .into_iter()
            .find(|slot| slot.entity_id() == leaf_id)
            .and_then(|slot| slot.terminal().cloned())
        else {
            return;
        };
        if index == self.active {
            self.invalidate_zoom_motion();
            self.maximized = None;
        }
        match self.tabs[index].pane.close_leaf(leaf_id) {
            CloseOutcome::RemoveSelf => self.close_tab_inner(index, true, window, cx),
            CloseOutcome::NotFound => {}
            CloseOutcome::Collapsed => {
                kill_pane_off_thread(leaf.read(cx).pane_route(), leaf.read(cx).pane_id, cx);
                self.forget_pane_titles(cx, std::slice::from_ref(&leaf));
                self.drop_dead_rename();
                if index == self.active {
                    self.focus_active(window, cx);
                }
                self.save_session(cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn cancel_sidebar_tab_close(
        &mut self,
        id: tty7_core::core::machine::TabId,
        cx: &mut Context<Self>,
    ) {
        if self
            .sidebar_close_confirm
            .as_ref()
            .is_some_and(|confirm| confirm.tab == id)
        {
            self.sidebar_close_confirm = None;
            cx.notify();
        }
    }

    /// See [`Self::close_pane_inner`] for what `confirmed` carries.
    fn close_tab_inner(
        &mut self,
        index: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.tabs.len() {
            return;
        }
        // A subagent child terminal is not a session: closing it must not
        // enter the undo history (which would reopen it as an ordinary tab)
        // nor send a close intent for a tree id the machine never saw.
        if self.tabs[index].subagent_of.is_some() {
            if let Some(closed) = self.tabs[index].subagent_of.clone() {
                // Remember the run so a still-live subagent does not reopen.
                self.dismissed_subagent_runs.insert(closed);
            }
            self.discard_subagent_child(index, cx);
            self.focus_active(window, cx);
            self.save_session(cx);
            cx.notify();
            return;
        }
        if !confirmed && let Some(reason) = self.tab_close_reason(index, cx) {
            let id = self.tabs[index].tree_id.get();
            self.ask_before_closing(CloseTarget::Tab(id), reason, window, cx);
            return;
        }
        if index == self.active {
            self.cancel_editor_definition();
        }
        let closing_id = self.tabs[index].tree_id.get();
        if index == self.active
            && self.awake_tab_besides(index).is_none()
            && self.tabs.iter().any(Tab::is_asleep)
        {
            // Keep the outgoing page until the successor has a usable layout.
            let successor = self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, tab)| {
                    tab.is_asleep()
                        && !crate::ui::tree_sync::sleep_pending(
                            cx,
                            self.workspace,
                            tab.tree_id.get(),
                        )
                })
                .min_by_key(|(i, _)| i.abs_diff(index))
                .map(|(i, tab)| (i, tab.tree_id.get()));
            if let Some((next, target)) = successor
                && crate::ui::tree_sync::can_hibernate_on(cx, self.workspace)
            {
                if !self.wake_tab(next, window, cx) {
                    if self.wake_is_connecting(next, cx) {
                        self.close_after_wake = Some((target, closing_id));
                    }
                    cx.notify();
                    return;
                }
            } else {
                window.push_notification(t(L10nKey::TabCloseWakeRetry), cx);
                cx.notify();
                return;
            }
        }
        if self
            .close_after_wake
            .is_some_and(|(target, closing)| target == closing_id || closing == closing_id)
        {
            self.close_after_wake = None;
        }
        if self
            .activate_after_wake
            .is_some_and(|(target, _)| target == closing_id)
        {
            self.activate_after_wake = None;
        }
        let closing_born = self.tabs[index].born;
        // The parent is going, so nothing can reopen under it: forget the
        // dismissals that named it rather than keep a growing set.
        self.dismissed_subagent_runs
            .retain(|(owner, _)| owner.tab != closing_born);
        if self.top_tab_close_confirm == Some(closing_id) {
            self.top_tab_close_confirm = None;
        }
        // A session's subagent terminals are its children, not independent
        // sessions. Closing the parent takes their PTYs with it so no
        // `pi --session` is left running with no row to return to.
        let children: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                tab.subagent_of
                    .as_ref()
                    .is_some_and(|(owner, _)| owner.tab == closing_born)
                    .then_some(i)
            })
            .rev()
            .collect();
        for child in children {
            self.discard_subagent_child(child, cx);
        }
        // Removing children before the parent can shift the parent's index.
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.tree_id.get() == closing_id)
            .unwrap_or(index.min(self.tabs.len().saturating_sub(1)));
        crate::ui::tree_sync::intend_close(cx, self.workspace, closing_id);
        self.maximized = None;
        let worktree_cwd = self.tab_host_cwd(index, window, cx);
        let snapshot = tab_to_session(&self.tabs[index], cx);
        self.closed.push(snapshot);
        if self.closed.len() > MAX_CLOSED_TABS {
            self.closed.remove(0);
        }
        for leaf in self.tabs[index].pane.terminals() {
            kill_pane_off_thread(leaf.read(cx).pane_route(), leaf.read(cx).pane_id, cx);
        }
        if let Some(asleep) = &self.tabs[index].asleep {
            for view in asleep
                .candidates
                .iter()
                .flatten()
                .filter_map(PaneSlot::terminal)
            {
                kill_pane_off_thread(view.read(cx).pane_route(), view.read(cx).pane_id, cx);
            }
        }
        let leaving = self.tabs[index].pane.terminals();
        self.forget_pane_titles(cx, &leaving);
        // Read the chip off the frame it was last drawn on: once the tab is
        // gone from the model, nothing knows how wide it was.
        self.start_chip_exit(index, window, cx);
        self.tabs.remove(index);
        if self
            .sidebar_close_confirm
            .as_ref()
            .is_some_and(|confirm| confirm.tab == closing_id)
        {
            self.sidebar_close_confirm = None;
        }
        // Only losing what the box names ends the rename — closing an
        // unrelated tab or pane must not throw the half-typed name away (#598).
        self.drop_dead_rename();
        if self
            .group_rename
            .as_ref()
            .is_some_and(|rename| self.sidebar_groups.get(rename.group).is_none())
        {
            self.group_rename = None;
        }
        if self.tabs.is_empty() {
            self.active = 0;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
        if self.tabs.get(self.active).is_some_and(Tab::is_asleep)
            && let Some(awake) = self.awake_tab_besides(self.active)
        {
            self.active = awake;
        }
        self.focus_active(window, cx);
        self.refresh_recent_sessions(cx);
        self.save_session(cx);
        cx.notify();
        self.offer_worktree_cleanup(worktree_cwd, cx);
    }

    fn offer_worktree_cleanup(
        &mut self,
        cwd: Option<(crate::ui::host_ops::SharedHost, std::path::PathBuf)>,
        cx: &mut Context<Self>,
    ) {
        let Some((host, cwd)) = cwd else { return };
        let id = host.id();
        let open_cwds: Vec<std::path::PathBuf> = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .filter_map(|leaf| {
                let view = leaf.read(cx);
                (view.host_id() == id).then(|| view.host_cwd())?
            })
            .collect();
        let remove_host = host.clone();
        crate::ui::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                crate::core::worktree::managed(h, &cwd)
                    .filter(|wt| !crate::core::worktree::occupied(h, &wt.path, &open_cwds))
            },
            move |_this, found, cx| {
                let Some(wt) = found else { return };
                let path = wt.path.display().to_string();
                let detail = if wt.dirty {
                    t_fmt(L10nKey::AppWorktreeRemoveDetailDirty, &[("path", &path)])
                } else {
                    t_fmt(L10nKey::AppWorktreeRemoveDetailClean, &[("path", &path)])
                };
                let title = t_fmt(L10nKey::AppWorktreeRemoveTitle, &[("branch", &wt.branch)]);
                let level = if wt.dirty {
                    PromptLevel::Warning
                } else {
                    PromptLevel::Info
                };
                let remove_label = if wt.dirty {
                    t(L10nKey::AppWorktreeDiscardAndRemove)
                } else {
                    t(L10nKey::AppWorktreeRemove)
                };
                cx.spawn(async move |this, cx| {
                    let Ok(answer) = this.update_in(cx, |_, window, cx| {
                        window.prompt(
                            level,
                            &title,
                            Some(&detail),
                            &crate::ui::confirm_answers(remove_label, t(L10nKey::AppWorktreeKeep)),
                            cx,
                        )
                    }) else {
                        return;
                    };
                    if !matches!(answer.await, Ok(0)) {
                        return;
                    }
                    let force = wt.dirty;
                    let branch = wt.branch.clone();
                    let _ = this.update_in(cx, |_, window, cx| {
                        crate::ui::host_ops::HostOps::run_in(
                            remove_host,
                            window,
                            cx,
                            move |h| crate::core::worktree::remove(h, &wt, force),
                            move |_this, result, window, cx| match result {
                                Ok(()) => window.push_notification(
                                    t_fmt(L10nKey::AppWorktreeRemoved, &[("branch", &branch)]),
                                    cx,
                                ),
                                Err(e) => window.push_notification(
                                    t_fmt(
                                        L10nKey::AppWorktreeRemoveFailed,
                                        &[("error", &e.to_string())],
                                    ),
                                    cx,
                                ),
                            },
                        );
                    });
                })
                .detach();
            },
        );
    }

    pub(crate) fn close_other_tabs(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.tabs.len() {
            return;
        }
        // A bulk close skips the tabs whose profile asked to be warned about,
        // and closes the rest outright — one dialog per tab is not a question
        // anyone can answer, and only the first would ever get asked. It
        // deliberately does *not* skip merely busy tabs: on a working window
        // that is most of them, and a menu item that quietly closes nothing is
        // worse than one that closes what it says.
        for i in (0..self.tabs.len()).rev() {
            if i == index || self.tab_has_warn_ssh(i, cx) {
                continue;
            }
            self.close_tab_inner(i, true, window, cx);
        }
    }

    pub(crate) fn close_tabs_right_of(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Same bargain as `close_other_tabs`.
        for i in ((index + 1)..self.tabs.len()).rev() {
            if self.tab_has_warn_ssh(i, cx) {
                continue;
            }
            self.close_tab_inner(i, true, window, cx);
        }
    }

    pub(crate) fn mark_tab_attention_read(
        &self,
        index: usize,
        viewed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        let mut changed = false;
        for leaf in tab.pane.terminals() {
            changed |= leaf.update(cx, |view, cx| {
                let before = view.agent_result_unread();
                view.mark_agent_attention_read(viewed, cx);
                before != view.agent_result_unread()
            });
        }
        changed
    }

    pub(crate) fn mark_tab_unread(&mut self, index: usize, cx: &mut Context<Self>) {
        use crate::core::cli_agent::AgentStatus;
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let refocus = (index == self.active).then(|| tab.focus_target()).flatten();
        for leaf in tab.pane.terminals() {
            let refocus_incoming =
                refocus.as_ref().map(|s| s.entity_id()) == Some(leaf.entity_id());
            leaf.update(cx, |view, cx| {
                if matches!(
                    view.agent_session().map(|s| s.status),
                    Some(AgentStatus::Done) | Some(AgentStatus::Error)
                ) {
                    view.mark_agent_result_unread(refocus_incoming, cx);
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    /// A tab's working directory, spelled for the clipboard.
    ///
    /// A cwd on this machine is re-spelled with this OS's separators, because
    /// what goes on the clipboard is meant to be pasted into a shell and a
    /// mixed-separator path is not one Windows will take. A remote pane's cwd
    /// keeps the spelling its own machine uses — it is already native over
    /// there. Both "Copy working directory" entry points (the app-menu action
    /// and the tab context menu) come through here so the two cannot drift.
    pub(crate) fn tab_cwd_text(&self, index: usize, window: &Window, cx: &App) -> Option<String> {
        let leaf = self.tabs.get(index)?.pane.focused_or_first(window, cx)?;
        let view = leaf.read(cx);
        let cwd = view.cwd()?;
        Some(match view.local_cwd().is_some() {
            true => crate::ui::path_display::native_separators(&cwd)
                .display()
                .to_string(),
            false => cwd.display().to_string(),
        })
    }

    pub(crate) fn copy_active_cwd(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(text) = self.tab_cwd_text(self.active, window, cx) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    pub(crate) fn tab_agent_session(
        &self,
        index: usize,
        window: &Window,
        cx: &App,
    ) -> Option<(Entity<TerminalView>, TabAgentSession)> {
        let leaf = self.tabs.get(index)?.pane.focused_or_first(window, cx)?;
        let view = leaf.read(cx);
        let agent = view.agent()?;
        let session = TabAgentSession {
            fork_label: agent.fork_label(),
            session_id: view.agent_session().and_then(|s| s.session_id),
            remote: view.remote_context().is_some(),
        };
        Some((leaf, session))
    }

    pub(crate) fn copy_agent_session_id(
        &mut self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .tab_agent_session(index, window, cx)
            .and_then(|(_, s)| s.session_id)
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(id));
        }
    }

    pub(crate) fn fork_agent_session(
        &mut self,
        index: usize,
        source: Entity<TerminalView>,
        placement: ForkPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.agent_fork_command(&source, window, cx) else {
            return;
        };

        if matches!(placement, ForkPlacement::Split { .. }) {
            self.activate(index, window, cx);
        }

        let (cwd, shell) = {
            let view = source.read(cx);
            (view.local_cwd(), view.shell_spec())
        };
        let group = self.spawn_group(cwd.as_deref(), cx);
        let new = match new_terminal(
            self.window_workspace(cx),
            Some(self.workspace),
            self.font_size,
            cwd,
            None,
            shell,
            window,
            cx,
        ) {
            Ok(view) => view,
            Err(e) => {
                log::error!("fork spawn failed: {e}");
                window.push_notification(
                    t_fmt(L10nKey::AppOpenTerminalFailed, &[("error", &e.to_string())]),
                    cx,
                );
                return;
            }
        };
        let Some(terminal) = new.terminal() else {
            log::error!("fork spawn produced a pane that is still connecting");
            window.push_notification(t(L10nKey::AppForkStillConnecting), cx);
            return;
        };
        terminal.read(cx).run_command_line(&cmd);

        match placement {
            ForkPlacement::NewTab => {
                self.remember_active_pane(window, cx);
                self.maximized = None;
                let insert_at = self.new_tab_insert_at(cx);
                let tab = Tab::new(Pane::leaf(new));
                group.seat(&tab);
                self.tabs.insert(insert_at, tab);
                self.active = insert_at;
                self.todo_open = false;
                self.focus_active(window, cx);
            }
            ForkPlacement::Split { axis, before } => {
                let placed = self.tabs.get_mut(index).is_some_and(|tab| {
                    tab.pane
                        .split_leaf(source.entity_id(), axis, before, new.clone())
                });
                if !placed {
                    return;
                }
                self.maximized = None;
                self.focus_leaf(&new, window, cx);
            }
        }
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn fork_active_pane_session(
        &mut self,
        placement: ForkPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.focused_leaf(window, cx) else {
            return;
        };
        self.fork_agent_session(self.active, source, placement, window, cx);
    }

    pub(crate) fn fork_focused_pane_session(
        &mut self,
        axis: Axis,
        before: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fork_active_pane_session(ForkPlacement::Split { axis, before }, window, cx);
    }

    fn agent_fork_command(
        &self,
        source: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        use crate::core::cli_agent::AgentStatus;
        let view = source.read(cx);
        let (agent, session, remote) = (view.agent(), view.agent_session(), view.remote_context());
        let Some(agent) = agent else {
            window.push_notification(t(L10nKey::AppPaneNoCodingAgent), cx);
            return None;
        };
        let name = agent.display_name();
        if agent.fork_label().is_none() {
            window.push_notification(t_fmt(L10nKey::AppForkNoCommand, &[("name", &name)]), cx);
            return None;
        }
        if remote.is_some() {
            window.push_notification(t_fmt(L10nKey::AppForkLocalOnly, &[("name", &name)]), cx);
            return None;
        }
        let session = session.unwrap_or_default();
        let Some(id) = session.session_id.as_deref() else {
            window.push_notification(t_fmt(L10nKey::AppForkNoSessionId, &[("name", &name)]), cx);
            return None;
        };
        let Some(cmd) = agent.fork_command(id, session.launch_argv.as_deref()) else {
            window.push_notification(
                t_fmt(L10nKey::AppForkSessionIdNotToken, &[("name", &name)]),
                cx,
            );
            return None;
        };
        if session.status == AgentStatus::Working {
            window.push_notification(t_fmt(L10nKey::AppForkMidTurn, &[("name", &name)]), cx);
        }
        Some(cmd)
    }

    pub(crate) fn check_for_updates_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::core::update::spawn_check_forced(cx);
        self.open_settings_section(SettingsSection::About, window, cx);
    }

    fn tab_host_cwd(
        &self,
        index: usize,
        window: &Window,
        cx: &App,
    ) -> Option<(crate::ui::host_ops::SharedHost, std::path::PathBuf)> {
        let leaf = self.tabs.get(index)?.pane.focused_or_first(window, cx)?;
        let view = leaf.read(cx);
        Some((view.host(cx)?, view.host_cwd()?))
    }

    pub(crate) fn tab_is_in_repo(&self, index: usize, window: &Window, cx: &App) -> bool {
        let Some(leaf) = self
            .tabs
            .get(index)
            .and_then(|t| t.pane.focused_or_first(window, cx))
        else {
            return false;
        };
        let view = leaf.read(cx);
        let Some(cwd) = view.git_status_cwd() else {
            return false;
        };
        cx.try_global::<crate::terminal::git_status::GitStatusCache>()
            .and_then(|cache| cache.known_repo_for(view.host_id(), cwd))
            .flatten()
            .is_some()
    }

    pub(crate) fn new_worktree_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((host, cwd)) = self.tab_host_cwd(index, window, cx) else {
            window.push_notification(t(L10nKey::AppTabNoWorkingDirectory), cx);
            return;
        };
        let sheet_host = host.clone();
        let probe_cwd = cwd.clone();
        crate::ui::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |h| crate::core::worktree::defaults(h, &probe_cwd),
            move |this, result, window, cx| match result {
                Ok(defaults) => this.open_worktree_prompt(sheet_host, cwd, defaults, window, cx),
                Err(e) => window.push_notification(
                    t_fmt(L10nKey::AppNewWorktreeFailed, &[("error", &e.to_string())]),
                    cx,
                ),
            },
        );
    }

    pub(crate) fn open_worktree_tab(
        &mut self,
        wt: crate::core::worktree::NewWorktree,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match new_terminal(
            self.window_workspace(cx),
            Some(self.workspace),
            self.font_size,
            Some(wt.path),
            None,
            None,
            window,
            cx,
        ) {
            Ok(view) => view,
            Err(e) => {
                log::error!("worktree tab spawn failed: {e}");
                window.push_notification(
                    t_fmt(L10nKey::AppOpenTerminalFailed, &[("error", &e.to_string())]),
                    cx,
                );
                return;
            }
        };
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        let mut tab = Tab::new(Pane::leaf(view));
        tab.name = Some(wt.branch);
        self.tabs.insert(insert_at, tab);
        self.active = insert_at;
        self.todo_open = false;
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn apply_tab_order(&mut self, order: &[usize], cx: &mut Context<Self>) {
        if order.len() != self.tabs.len() || order.iter().enumerate().all(|(i, &o)| i == o) {
            return;
        }
        // The rename box rides out a reorder: it tracks its tab by tree id,
        // so the drift that once forced it closed here is gone (#598).
        let was_active = self.active;
        let mut slots: Vec<Option<Tab>> = std::mem::take(&mut self.tabs)
            .into_iter()
            .map(Some)
            .collect();
        self.tabs = order.iter().filter_map(|&i| slots[i].take()).collect();
        self.active = order.iter().position(|&i| i == was_active).unwrap_or(0);
        self.save_session(cx);
        cx.notify();
    }

    /// Opens a rename box on the current name, selected and focused, so the
    /// first thing typed replaces it.
    pub(crate) fn rename_box(
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = crate::ui::prefill::filled_box(current, window, cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        input
    }

    /// Opens a tab rename on the strip chip. Menu and keyboard renames have
    /// no pointer position, so the chip is where their box lands.
    pub(crate) fn start_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(current) = self
            .tabs
            .get(index)
            .map(|_| self.tab_label(&self.tabs[index], index, Some(&*window), cx))
        {
            self.start_rename_on(
                index,
                RenameSurface::TabStrip,
                current.to_string(),
                window,
                cx,
            );
        }
    }

    /// Opens a tab rename from a specific surface, prefilled with the name as
    /// that surface shows it. Only that surface draws the box and takes focus;
    /// the others preview the live draft through [`Self::rename_draft`].
    pub(crate) fn start_rename_on(
        &mut self,
        index: usize,
        surface: RenameSurface,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.get(index).is_none() {
            return;
        }
        let prefill = current.clone();
        let input = Self::rename_box(current, window, cx);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(window, cx),
                // The other surfaces print this draft while it is typed, so
                // they have to repaint on every change.
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )];
        self.renaming = Some(Renaming {
            tab: self.tabs[index].tree_id.get(),
            pane: None,
            surface,
            input,
            prefill,
            _subs: subs,
        });
        cx.notify();
    }

    /// Rename one pane rather than the tab it lives in, prefilled with the
    /// title its header is showing. A split's headers are independent names:
    /// the user typed this one where they read it, and the panes beside it
    /// must keep theirs.
    pub(crate) fn start_pane_rename(
        &mut self,
        tab_index: usize,
        pane: gpui::EntityId,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let prefill = current;
        let input = Self::rename_box(prefill.clone(), window, cx);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )];
        self.renaming = Some(Renaming {
            tab: tab.tree_id.get(),
            pane: Some(pane),
            surface: RenameSurface::PaneHeader(pane),
            input,
            prefill,
            _subs: subs,
        });
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let value = renaming.input.read(cx).value();
        match rename_outcome(&value, &renaming.prefill) {
            Rename::Unchanged => {
                self.focus_active(window, cx);
                cx.notify();
                return;
            }
            outcome => {
                let name = match outcome {
                    Rename::Named(name) => Some(name),
                    _ => None,
                };
                match renaming.pane {
                    // The box came from a split's header: name that pane, and
                    // only that pane. Its neighbours are their own titles.
                    Some(pane) => {
                        if let Some(view) = self
                            .tabs
                            .iter_mut()
                            .flat_map(|tab| tab.pane.terminals())
                            .find(|view| view.entity_id() == pane)
                        {
                            let (host, pane_id, home) = {
                                let view = view.read(cx);
                                (
                                    view.host_id(),
                                    view.pane_id,
                                    view.owner_workspace().unwrap_or(self.workspace),
                                )
                            };
                            view.update(cx, |view, cx| view.set_custom_title(name.clone(), cx));
                            crate::core::session::WorkspaceStore::remember_pane_title(
                                cx, home, host, pane_id, name,
                            );
                        }
                    }
                    None => {
                        if let Some(tab) = self
                            .tabs
                            .iter_mut()
                            .find(|t| t.tree_id.get() == renaming.tab)
                        {
                            // A single-pane tab's header is the tab's title, so
                            // naming the tab supersedes any name the pane had of
                            // its own — including clearing both, which is the
                            // only way to hand the header back to its program.
                            let panes = tab.pane.leaves();
                            // Only a pane that has a terminal can carry a name;
                            // a lone pane still connecting is not the tab yet.
                            let only = match panes.as_slice() {
                                [only] => only.terminal().cloned(),
                                _ => None,
                            };
                            if let Some(only) = only {
                                let (host, pane_id, home) = {
                                    let view = only.read(cx);
                                    (
                                        view.host_id(),
                                        view.pane_id,
                                        view.owner_workspace().unwrap_or(self.workspace),
                                    )
                                };
                                let had_saved = crate::core::session::WorkspaceStore::pane_title(
                                    cx, home, host, pane_id,
                                )
                                .is_some();
                                only.update(cx, |view, cx| view.set_custom_title(None, cx));
                                if had_saved {
                                    crate::core::session::WorkspaceStore::remember_pane_title(
                                        cx, home, host, pane_id, None,
                                    );
                                }
                            }
                            tab.name = name;
                        }
                    }
                }
            }
        }
        self.save_session(cx);
        crate::ui::windows::refresh_menu(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Give back the names the user typed over these panes. A closed pane's id
    /// can be handed to a new pane after the daemon restarts, and a name kept
    /// for it would then name the wrong pane.
    fn forget_pane_titles(
        &self,
        cx: &mut Context<Self>,
        views: &[Entity<crate::terminal::view::TerminalView>],
    ) {
        for view in views {
            let (host, pane, home) = {
                let view = view.read(cx);
                (
                    view.host_id(),
                    view.pane_id,
                    view.owner_workspace().unwrap_or(self.workspace),
                )
            };
            if crate::core::session::WorkspaceStore::pane_title(cx, home, host, pane).is_some() {
                crate::core::session::WorkspaceStore::remember_pane_title(
                    cx, home, host, pane, None,
                );
            }
        }
    }

    /// A rename box belongs to what it names: closing that tab or pane ends it,
    /// while any other close leaves a half-typed name alone (#598).
    fn drop_dead_rename(&mut self) {
        let Some(renaming) = self.renaming.as_ref() else {
            return;
        };
        let alive = match renaming.pane {
            Some(pane) => self.tabs.iter().any(|tab| {
                tab.pane
                    .terminals()
                    .iter()
                    .any(|view| view.entity_id() == pane)
            }),
            None => self
                .tabs
                .iter()
                .any(|tab| tab.tree_id.get() == renaming.tab),
        };
        if !alive {
            self.renaming = None;
        }
    }

    pub(crate) fn palette_commands(&self, window: &Window, cx: &App) -> Vec<Command> {
        let mut commands = Command::base_commands(
            cx,
            ChromeState {
                rail_collapsed: self.sidebar_collapsed,
                right_panel_visible: self.right_panel_visible,
                document_filled: self.document_layout(cx)
                    == crate::core::config::DocumentLayout::Fill,
                remote_server: WorkspaceStore::remote_ref(cx, self.workspace)
                    .filter(|remote| remote.target.hosts_our_server())
                    .map(|remote| crate::ui::remote_connect::route_label(cx, &remote)),
            },
        );

        if !crate::ui::tree_sync::can_hibernate_on(cx, self.workspace) {
            commands.retain(|c| !matches!(c.kind, CommandKind::HibernateTab));
        }

        // Offered only where it would do something. A connection opened from a
        // saved host has nothing to save, and a pane that is not an SSH one has
        // no connection at all — either would be a row that quietly did nothing
        // (#549).
        if self.unsaved_ssh_session(window, cx).is_some() {
            commands.push(
                Command::localized(
                    L10nKey::CmdSshSaveConnection,
                    CommandKind::SaveSshSessionAsHost,
                )
                .with_subtitle(t(L10nKey::CmdSshSaveConnectionSubtitle))
                .in_group(CommandGroup::Ssh),
            );
        }

        for p in crate::ui::ssh_connect::ssh_profiles_by_frecency(cx) {
            let subtitle = crate::core::ssh_profile::to_connect_string(&p);
            let title = if p.name.is_empty() {
                subtitle.clone()
            } else {
                p.name.clone()
            };
            commands.push(
                Command::new(
                    t_fmt(L10nKey::AppCmdSshProfileTitle, &[("title", &title)]),
                    CommandKind::ConnectSavedProfile(p.id),
                )
                .with_subtitle(subtitle)
                .in_group(CommandGroup::Ssh),
            );
        }

        for (i, tab) in self.tabs.iter().enumerate() {
            // A subagent child is reached from its parent's sub-row, not by
            // name from the palette; listing it would offer a jump to a tab
            // with no row to come back from.
            if tab.subagent_of.is_some() {
                continue;
            }
            if i == self.active {
                continue;
            }
            let label = self.tab_label(tab, i, None, cx);
            commands.push(
                Command::new(
                    t_fmt(L10nKey::AppCmdSwitchToTab, &[("label", &label)]),
                    CommandKind::ActivateTab(i),
                )
                .in_group(CommandGroup::TabsPanes),
            );
        }
        commands
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        self.open_palette("", window, cx);
    }

    /// Open the palette with `query` already in its search field.
    ///
    /// Unlike [`Self::toggle_palette`] this always opens. A row that names
    /// what it will show cannot also be the thing that dismisses it, and the
    /// only ways in here are rows like that.
    pub(crate) fn open_palette(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let commands = self.palette_commands(window, cx);
        // A reopen replaces the card that was still fading: two cards on
        // screen at once would be one palette too many.
        self.palette_exit = None;
        let motion = self.start_palette_motion(false, 0.);
        let view = cx.new(|cx| PaletteView::seeded(commands, query, motion, window, cx));
        self.palette_sub = Some(cx.subscribe_in(&view, window, Self::on_palette_event));
        self.palette = Some(view);
        cx.notify();
    }

    fn on_palette_event(
        &mut self,
        _view: &Entity<PaletteView>,
        ev: &PaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            PaletteEvent::Confirm(kind) => {
                let kind = kind.clone();
                // The picker is already showing this theme; keep it through the
                // close instead of reverting and re-applying it.
                if matches!(kind, CommandKind::SetTheme(_)) {
                    self.theme_preview_restore = None;
                }
                self.close_palette(window, cx);
                self.run_command(kind, window, cx);
            }
            PaletteEvent::Dismiss => self.close_palette(window, cx),
            PaletteEvent::PreviewTheme(i) => {
                if let Some(id) = crate::ui::presets::all(cx).get(*i).map(|t| t.id.clone()) {
                    self.preview_preset(&id, window, cx);
                }
            }
            PaletteEvent::CancelThemePreview => self.cancel_preset_preview(window, cx),
        }
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.palette.take() else {
            return;
        };
        // Dropping the subscription is what makes the exit safe: the card is
        // still on screen for a `STATE` beat, but nothing it draws can reach a
        // listener, so a click during the fade runs no command.
        self.palette_sub = None;
        // A previewed theme was never persisted: closing the palette any way
        // other than confirming the pick puts the old one back.
        self.cancel_preset_preview(window, cx);
        self.focus_active(window, cx);
        // The card leaves from the share it has actually drawn, so closing
        // during the entrance turns it around rather than flashing to full.
        let from = view.read(cx).visible();
        if let Some(motion) = self.start_palette_motion(true, from) {
            self.palette_exit = Some(view.clone());
            view.update(cx, |view, cx| view.begin_exit(motion, cx));
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::ui::motion::scale(crate::ui::sidebar_motion::STATE))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    // The entity is the identity: an older timer must not take
                    // down a card that a later close put there.
                    if this.palette_exit.as_ref() == Some(&view) {
                        this.palette_exit = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.palette_exit = None;
        }
        cx.notify();
    }

    /// The card's arrival or departure, on the beats every other surface in
    /// the window leaves on: MOVE in, STATE out. `None` when the reader has
    /// asked for no motion, in which case the card is simply there.
    fn start_palette_motion(
        &mut self,
        closing: bool,
        from: f32,
    ) -> Option<crate::ui::tab_strip::PanelMotion> {
        if !self.sidebar_motion_enabled() {
            return None;
        }
        self.palette_motion_gen = self.palette_motion_gen.wrapping_add(1);
        Some(crate::ui::tab_strip::PanelMotion::new(
            closing,
            self.palette_motion_gen,
            from,
        ))
    }

    fn focused_leaf(&self, window: &Window, cx: &App) -> Option<Entity<TerminalView>> {
        if self.todo_open {
            return None;
        }
        self.tabs
            .get(self.active)
            .and_then(|t| t.pane.focused_or_first(window, cx))
    }

    fn bump_command_frecency(&mut self, kind: &CommandKind, cx: &mut Context<Self>) {
        let Some(id) = kind.id() else { return };
        self.update_config(cx, |cfg| {
            let entry = cfg.command_frecency.entry(id.to_string()).or_default();
            entry.count = entry.count.saturating_add(1);
            entry.last_used = crate::core::config::unix_now();
        });
    }

    fn run_command(&mut self, kind: CommandKind, window: &mut Window, cx: &mut Context<Self>) {
        use CommandKind::*;
        self.bump_command_frecency(&kind, cx);
        match kind {
            NewTab => self.new_tab(window, cx),
            CloseWindow => self.close_window(window, cx),
            SplitRight => self.split(Axis::Horizontal, window, cx),
            SplitDown => self.split(Axis::Vertical, window, cx),
            ClosePane => self.close_pane(window, cx),
            NextPane => self.cycle_pane(true, window, cx),
            PrevPane => self.cycle_pane(false, window, cx),
            FocusPaneLeft => self.focus_pane_dir(Dir::Left, window, cx),
            FocusPaneRight => self.focus_pane_dir(Dir::Right, window, cx),
            FocusPaneUp => self.focus_pane_dir(Dir::Up, window, cx),
            FocusPaneDown => self.focus_pane_dir(Dir::Down, window, cx),
            ResizePaneLeft => self.resize_pane(Dir::Left, window, cx),
            ResizePaneRight => self.resize_pane(Dir::Right, window, cx),
            ResizePaneUp => self.resize_pane(Dir::Up, window, cx),
            ResizePaneDown => self.resize_pane(Dir::Down, window, cx),
            SwapPaneNext => self.swap_pane(true, window, cx),
            SwapPanePrev => self.swap_pane(false, window, cx),
            SelectNextTab => self.cycle_tab(true, window, cx),
            SelectPrevTab => self.cycle_tab(false, window, cx),
            ToggleMaximizePane => self.toggle_maximize(window, cx),
            ToggleFullscreen => self.toggle_fullscreen(window, cx),
            ToggleTabSidebar => self.toggle_tab_sidebar(cx),
            ToggleLeftPanel => self.toggle_left_panel(window, cx),
            ToggleRightPanel => self.toggle_right_panel(cx),
            ToggleSubagentSide => self.toggle_focused_subagent_side(window, cx),
            ShowRightPanel(tab) => self.set_right_panel_tab(tab, cx),
            ResetFontSize => self.reset_font_size(cx),
            FindInTerminal => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.open_search(window, cx));
                }
            }
            FindNext => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.find_step(true, cx));
                }
            }
            FindPrevious => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.find_step(false, cx));
                }
            }
            ClearTerminal => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.clear_scrollback(cx));
                }
            }
            CopyText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| {
                        view.copy_contextual(false, cx);
                    });
                }
            }
            CutText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| {
                        view.cut_contextual(cx);
                    });
                }
            }
            PasteText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.paste_from_clipboard(cx));
                }
            }
            SelectAllText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.select_all_contextual(cx));
                }
            }
            ReopenClosedTab => self.reopen_closed_tab(window, cx),
            // A child terminal has no row to put the box on; renaming from it
            // names the session it hangs under.
            RenameTab => {
                let index = self
                    .active_session_row()
                    .map(|(index, _)| index)
                    .unwrap_or(self.active);
                self.start_rename(index, window, cx)
            }
            NewWorktreeTab => self.new_worktree_tab(self.active, window, cx),
            CloseOtherTabs => self.close_other_tabs(self.active, window, cx),
            CloseTabsToTheRight => self.close_tabs_right_of(self.active, window, cx),
            CopyWorkingDirectory => self.copy_active_cwd(window, cx),
            MarkTabUnread => self.mark_tab_unread(self.active, cx),
            FocusNextAgentNeedingAttention => self.focus_next_agent_needing_attention(window, cx),
            HibernateTab => self.hibernate_tab(self.active, window, cx),
            ForkAgentSession => self.fork_active_pane_session(ForkPlacement::NewTab, window, cx),
            CopyAgentSessionId => self.copy_agent_session_id(self.active, window, cx),
            OpenSettings => self.toggle_settings(window, cx),
            ShowKeyboardShortcuts => {
                self.open_settings_section(SettingsSection::Keybindings, window, cx)
            }
            About => self.open_settings_section(SettingsSection::About, window, cx),
            CheckForUpdates => self.check_for_updates_now(window, cx),
            OpenDocumentation => cx.open_url(DOCS_URL),
            OpenDiscord => cx.open_url(DISCORD_URL),
            ReportIssue => cx.open_url(ISSUES_URL),
            // Same exit as the tray's: confirm, then stop the server with the
            // app. A bare quit would leave the daemon orphaned behind a dead
            // tray icon.
            Quit => self.quit_stop_sessions(window, cx),
            RestartDaemon => self.restart_window_daemon(window, cx),
            UpdateLocalServer => self.update_local_server(window, cx),
            UpdateRemoteServer => self.update_window_remote_server(window, cx),
            ToggleSftp => self.toggle_sftp(window, cx),
            ShowSshForwards => self.show_ssh_forwards(window, cx),
            ToggleCodePanel => self.toggle_code_panel(window, cx),
            ToggleDocumentFill => self.toggle_document_fill(cx),
            DocumentWidthThird => {
                self.set_document_ratio(crate::core::config::DOCUMENT_RATIO_THIRD, cx)
            }
            DocumentWidthHalf => {
                self.set_document_ratio(crate::core::config::DOCUMENT_RATIO_HALF, cx)
            }
            DocumentWidthTwoThirds => {
                self.set_document_ratio(crate::core::config::DOCUMENT_RATIO_TWO_THIRDS, cx)
            }
            ToggleDocumentPreview => self.toggle_document_preview(cx),
            ToggleDocumentWrap => self.toggle_document_wrap(window, cx),
            RestartSshSession => self.restart_ssh_session(window, cx),
            SetTheme(i) => {
                if let Some(id) = crate::ui::presets::all(cx).get(i).map(|t| t.id.clone()) {
                    self.set_preset(&id, window, cx);
                }
            }
            OpenSshConnect(input) => self.open_typed_ssh_connect(&input, window, cx),
            ConnectSavedProfile(id) => self.connect_ssh_profile(id, window, cx),
            EditSavedProfile(id) => self.open_ssh_profile_in_settings(id, window, cx),
            QuickConnect(target) => {
                if let Some(qc) = crate::core::ssh_profile::parse_quick_connect(&target) {
                    self.quick_connect(qc, window, cx);
                }
            }
            SaveQuickConnect(target) => self.open_ssh_profile_new_from_target(target, window, cx),
            SaveSshSessionAsHost => self.save_ssh_session_as_host(window, cx),
            OpenSshProfiles => self.open_settings_section(SettingsSection::Ssh, window, cx),
            SendSelectionToAgent => self.send_selection_to_agent(window, cx),
            SendGitDiffToAgent => self.send_git_diff_to_agent(window, cx),
            ScmCommit => self.run_scm_action(ScmIntent::Commit, window, cx),
            ScmStageAll => self.run_scm_action(ScmIntent::StageAll, window, cx),
            ScmUnstageAll => self.run_scm_action(ScmIntent::UnstageAll, window, cx),
            ScmDiscardAll => self.run_scm_action(ScmIntent::DiscardAll, window, cx),
            ScmPush => self.run_scm_action(ScmIntent::Push, window, cx),
            ScmPull => self.run_scm_action(ScmIntent::Pull, window, cx),
            ScmFetch => self.run_scm_action(ScmIntent::Fetch, window, cx),
            ScmSync => self.run_scm_action(ScmIntent::Sync, window, cx),
            ScmCreateBranch => self.run_scm_action(ScmIntent::CreateBranch, window, cx),
            OpenBranchPicker => self.run_scm_action(ScmIntent::CheckoutBranch, window, cx),
            ToggleDiffViewMode => self.toggle_diff_view_mode(cx),
            OpenThemePicker | OpenSshConnectInput => {}
            ActivateTab(i) => self.activate(i, window, cx),
        }
    }

    pub(crate) fn agent_target_leaf(&self, cx: &App) -> Option<Entity<TerminalView>> {
        let runs_agent = |leaf: &Entity<TerminalView>| leaf.read(cx).agent().is_some();
        if let Some(tab) = self.tabs.get(self.active)
            && let Some(leaf) = tab.pane.terminals().into_iter().find(runs_agent)
        {
            return Some(leaf);
        }
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.active)
            .flat_map(|(_, t)| t.pane.terminals())
            .find(runs_agent)
    }

    fn deliver_agent_prompt(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.agent_target_leaf(cx) else {
            crate::terminal::notify_desktop(Some("tty7"), t(L10nKey::AppNoRunningCodingAgent));
            return;
        };
        target.read(cx).send_agent_prompt(prompt);
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.pane.terminals().contains(&target))
        {
            self.activate(i, window, cx);
        }
    }

    fn send_selection_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.focused_leaf(window, cx);
        let (selection, cwd) = match &source {
            Some(view) => (view.read(cx).selection_text(), view.read(cx).cwd()),
            None => (None, None),
        };
        let Some(selection) = selection else {
            crate::terminal::notify_desktop(Some("tty7"), t(L10nKey::AppNothingSelected));
            return;
        };
        let cwd = cwd.map(|c| c.to_string_lossy().into_owned());
        if let Some(prompt) =
            crate::core::agent_prompt::build_selection_prompt(&selection, cwd.as_deref())
        {
            self.deliver_agent_prompt(&prompt, window, cx);
        }
    }

    fn send_git_diff_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self
            .tabs
            .get(self.active)
            .and_then(|t| t.pane.focused_or_first(window, cx));
        let target = pane.and_then(|view| {
            let view = view.read(cx);
            Some((view.host(cx)?, view.host_cwd()?))
        });
        let Some((host, cwd)) = target else {
            crate::terminal::notify_desktop(Some("tty7"), t(L10nKey::AppPaneNoKnownDirectory));
            return;
        };
        crate::ui::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                let run = |args: &[&str]| {
                    h.git(&cwd, args)
                        .ok()
                        .filter(|o| o.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                        .unwrap_or_default()
                };
                let diff = format!("{}{}", run(&["diff"]), run(&["diff", "--cached"]));
                (diff, cwd.to_string_lossy().into_owned())
            },
            move |this, (diff, cwd_s), window, cx| {
                match crate::core::agent_prompt::build_diff_review_prompt(&diff, Some(&cwd_s)) {
                    Some(prompt) => this.deliver_agent_prompt(&prompt, window, cx),
                    None => crate::terminal::notify_desktop(
                        Some("tty7"),
                        &t_fmt(L10nKey::AppNoUncommittedChanges, &[("cwd", &cwd_s)]),
                    ),
                }
            },
        );
    }

    pub(crate) fn reset_settings_value(
        &mut self,
        title: L10nKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let defaults = Config::default();
        match title {
            L10nKey::SettingsDimInactivePanes => {
                self.set_dim_inactive_panes(defaults.dim_inactive_panes, cx)
            }
            L10nKey::SettingsCursorBlink => self.set_cursor_blink(defaults.cursor_blink, cx),
            L10nKey::SettingsCursorShape => self.set_cursor_style(defaults.cursor_style, cx),
            L10nKey::SettingsCursorMotion => self.set_cursor_motion(defaults.cursor_motion, cx),
            L10nKey::SettingsScrollback => self.set_scrollback_limit(defaults.scrollback_limit, cx),
            L10nKey::SettingsNewTabPosition => {
                self.set_new_tab_position(defaults.new_tab_position, cx)
            }
            L10nKey::SettingsTabBarPosition => {
                self.set_tab_bar_position(defaults.tab_bar_position, cx)
            }
            L10nKey::SettingsSidebarGrouping => {
                self.set_sidebar_auto_grouping(defaults.sidebar_auto_grouping, cx)
            }
            L10nKey::SettingsDiffPreviewFromCounts => {
                self.set_sidebar_diff_preview(defaults.sidebar_diff_preview, cx)
            }
            L10nKey::SettingsNotifyOnCommandFinish => {
                self.set_notify_mode(defaults.notify_on_command_finish, cx)
            }
            L10nKey::SettingsNotifyThreshold => {
                self.set_notify_threshold(defaults.notify_threshold_secs, cx)
            }
            L10nKey::SettingsTerminalBell => self.set_bell_mode(defaults.bell, cx),
            L10nKey::SettingsRestoreLastLayout => {
                self.set_restore_session(defaults.restore_session, cx)
            }
            L10nKey::SettingsPerPaneHistory => {
                self.set_per_pane_history(defaults.per_pane_history, cx)
            }
            L10nKey::SettingsShowTrayIcon => self.set_show_tray_icon(defaults.show_tray_icon, cx),
            L10nKey::SettingsOptionAsMeta => {
                self.set_macos_option_as_alt(defaults.macos_option_as_alt, cx)
            }
            L10nKey::SettingsHideMouseWhileTyping => {
                self.set_mouse_hide_while_typing(defaults.mouse_hide_while_typing, cx)
            }
            L10nKey::SettingsFocusFollowsMouse => {
                self.set_focus_follows_mouse(defaults.focus_follows_mouse, cx)
            }
            L10nKey::SettingsReportMouseToApps => {
                self.set_mouse_reporting(defaults.mouse_reporting, cx)
            }
            L10nKey::SettingsScrollSpeed => {
                self.set_mouse_scroll_multiplier(defaults.mouse_scroll_multiplier, cx)
            }
            L10nKey::SettingsSmoothScroll => self.set_smooth_scroll(defaults.smooth_scroll, cx),
            L10nKey::SettingsMouseZoom => {
                self.set_mouse_zoom_modifier(defaults.mouse_zoom_modifier, cx)
            }
            L10nKey::SettingsRightClick => {
                self.set_terminal_right_click(defaults.terminal_right_click, cx)
            }
            L10nKey::SettingsTrimTrailingSpaces => {
                self.set_clipboard_trim(defaults.clipboard_trim_trailing_spaces, cx)
            }
            L10nKey::SettingsCopyOnSelect => self.set_copy_on_select(defaults.copy_on_select, cx),
            L10nKey::SettingsSmartSelection => self.set_smart_select(defaults.smart_select, cx),
            L10nKey::SettingsPromptEditor => self.set_prompt_editor(defaults.prompt_editor, cx),
            L10nKey::SettingsTabCompletion => self.set_tab_completion(defaults.tab_completion, cx),
            L10nKey::SettingsHistorySearch => self.set_history_search(defaults.history_search, cx),
            L10nKey::SettingsStartupWindow => self.set_startup_mode(defaults.startup_mode, cx),
            L10nKey::SettingsRememberWindowSize => {
                self.set_remember_window_size(defaults.remember_window_size, cx)
            }
            L10nKey::SettingsCheckUpdatesOnLaunch => {
                self.set_check_for_updates(defaults.check_for_updates, cx)
            }
            L10nKey::SettingsAutoDownload => {
                self.set_auto_download_updates(defaults.auto_download_updates, cx)
            }
            L10nKey::SettingsUpdateChannel => self.set_update_channel(defaults.update_channel, cx),
            L10nKey::DetectUrls => self.set_link_url(defaults.link_url, cx),
            L10nKey::ForwardSshLoopbackLinks => {
                self.set_ssh_loopback_forward(defaults.ssh_loopback_forward, cx)
            }
            L10nKey::SettingsVerifyHostKeys => {
                self.set_verify_host_keys(defaults.verify_host_keys, cx)
            }
            L10nKey::WarnBeforeClosing => {
                self.set_ssh_warn_on_close(defaults.ssh_warn_on_close, cx)
            }
            L10nKey::SettingsLanguage => self.set_gui_language(
                Self::normalize_gui_language(&defaults.gui_language),
                window,
                cx,
            ),
            L10nKey::SettingsFontSize => self.reset_font_size(cx),
            L10nKey::SettingsUiFontSize => self.reset_ui_font_size(cx),
            L10nKey::SettingsSidebarFontSize => self.reset_sidebar_font_size(cx),
            L10nKey::SettingsSidebarFontFamily => self.commit_sidebar_font_family(
                crate::ui::settings::ui_font_default_label().to_string(),
                cx,
            ),
            L10nKey::SettingsLineHeight => self.reset_line_height(cx),
            L10nKey::SettingsFontFamily => {
                self.commit_font_family(defaults.font_family.clone(), cx)
            }
            L10nKey::SettingsBoldFont => self.commit_font_family_emphasis(
                true,
                crate::ui::settings::font_default_label().to_string(),
                cx,
            ),
            L10nKey::SettingsItalicFont => self.commit_font_family_emphasis(
                false,
                crate::ui::settings::font_default_label().to_string(),
                cx,
            ),
            L10nKey::SettingsUiFontFamily => self.commit_ui_font_family(
                crate::ui::settings::ui_font_default_label().to_string(),
                window,
                cx,
            ),
            L10nKey::SettingsSyncWithSystem => {
                self.set_theme_follow_system(defaults.theme_follow_system, window, cx)
            }
            // The three preset slots are one row on the page, so they are one
            // arm here: two of them would leave the row still counted as
            // modified after "restore everything" was pressed.
            L10nKey::SettingsThemeIntroTitle => {
                self.theme_preview_restore = None;
                let cfg = cx.global_mut::<Config>();
                cfg.theme_preset = defaults.theme_preset.clone();
                cfg.theme_preset_light = defaults.theme_preset_light.clone();
                cfg.theme_preset_dark = defaults.theme_preset_dark.clone();
                self.after_theme_change(window, cx);
            }
            #[cfg(target_os = "macos")]
            L10nKey::SettingsFontThicken => self.set_font_thicken(defaults.font_thicken, cx),
            L10nKey::SettingsLegiblePalette => {
                self.set_theme_legible_palette(defaults.theme_legible_palette, window, cx)
            }
            L10nKey::SettingsOpacity => {
                self.update_config(cx, |cfg| cfg.window_opacity = None);
                apply_theme(Some(window), cx);
            }
            L10nKey::SettingsBlur => {
                self.update_config(cx, |cfg| cfg.window_blur = None);
                apply_theme(Some(window), cx);
            }
            #[cfg(target_os = "windows")]
            L10nKey::SettingsBackdrop => {
                self.set_window_backdrop(defaults.window_backdrop, window, cx)
            }
            L10nKey::SettingsFontLigatures => self.set_font_ligatures(
                defaults
                    .font_features
                    .as_ref()
                    .is_some_and(|f| f.is_calt_enabled() == Some(true)),
                cx,
            ),
            L10nKey::OpenFilesWith => {
                self.update_config(cx, |cfg| cfg.link_file_open = defaults.link_file_open);
            }
            L10nKey::SettingsProgram => {
                self.update_config(cx, |cfg| cfg.shell = defaults.shell.clone())
            }
            L10nKey::SettingsArguments => self.update_config(cx, |cfg| {
                if let Some(shell) = &mut cfg.shell {
                    shell.args.clear();
                }
            }),
            L10nKey::SettingsStartIn => self.update_config(cx, |cfg| {
                cfg.working_directory.strategy = defaults.working_directory.strategy
            }),
            L10nKey::SettingsCustomPath => self.update_config(cx, |cfg| {
                cfg.working_directory.path = defaults.working_directory.path.clone()
            }),
            L10nKey::SettingsAppHttpProxy => {
                self.update_config(cx, |cfg| cfg.http_proxy = defaults.http_proxy.clone())
            }
            L10nKey::SettingsOpenFilesCommand => self.update_config(cx, |cfg| {
                cfg.link_file_command = defaults.link_file_command.clone()
            }),
            L10nKey::SettingsAnimation => {
                self.update_config(cx, |cfg| cfg.animation_style = defaults.animation_style);
            }
            _ => return,
        }
        self.refresh_settings_controls(title, window, cx);
    }

    /// The settings page's one global undo: every setting the page can change
    /// goes back to the value it shipped with.
    ///
    /// It walks the rows that are off their default, taken from the search
    /// catalog rather than a second list, so a row added to a page is restored
    /// without anyone remembering to add it here.
    pub(crate) fn reset_all_settings_values(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One prompt for the whole sweep: several of these setters ask before
        // they overwrite a draft, and asking per row would either stop the
        // sweep half way or drop the rows the reader declined to leave.
        self.with_settings_edits_resolved(window, cx, |this, window, cx| {
            // Only the rows that are actually off their default: every setter
            // below writes `config.json` and replays the theme, so a sweep over
            // sixty untouched rows is a visible stall for no change at all.
            let cfg = cx.global::<Config>().clone();
            for title in crate::ui::settings::global_restore_titles(&cfg) {
                this.reset_settings_value(title, window, cx);
            }
            cx.notify();
        });
    }

    /// Ask before doing it: the config holds the only record of what these
    /// values were, so there is nothing to undo afterwards.
    pub(crate) fn restore_all_settings_defaults(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing to restore is not a question worth asking, and the count is
        // the one number the reader needs to judge what the sweep touches.
        let count = crate::ui::settings::global_restore_titles(cx.global::<Config>()).len();
        if count == 0 {
            return;
        }
        let body = t_fmt(
            crate::ui::i18n::L10nKey::SettingsResetAllDesc,
            &[("count", &count.to_string())],
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            t(crate::ui::i18n::L10nKey::SettingsRestoreAllDefaults),
            Some(body.as_str()),
            &crate::ui::confirm_answers(
                t(crate::ui::i18n::L10nKey::SettingsRestoreAllDefaults),
                t(crate::ui::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(0) = answer.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.reset_all_settings_values(window, cx)
            });
        })
        .detach();
    }

    /// The page-level undo: reset only the rows on this page. The catalog is
    /// shared with the global sweep, so the count on the button and the rows
    /// this walks are the same rows.
    pub(crate) fn reset_section_settings_values(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
            let cfg = cx.global::<Config>().clone();
            for title in crate::ui::settings::section_restore_titles(section, &cfg) {
                this.reset_settings_value(title, window, cx);
            }
            cx.notify();
        });
    }

    /// Ask once, naming the page and how many rows it touches. Other pages keep
    /// their modifications, which is the whole point of this entry.
    pub(crate) fn restore_section_defaults(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count =
            crate::ui::settings::section_restore_titles(section, cx.global::<Config>()).len();
        if count == 0 {
            return;
        }
        let title = t_fmt(
            L10nKey::SettingsRestoreSectionTitle,
            &[("section", t(section.title()))],
        );
        let body = t_fmt(
            L10nKey::SettingsRestoreSectionBody,
            &[("count", &count.to_string())],
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            title.as_str(),
            Some(body.as_str()),
            &crate::ui::confirm_answers(
                t(L10nKey::SettingsRestorePageDefaults),
                t(L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(0) = answer.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.reset_section_settings_values(section, window, cx)
            });
        })
        .detach();
    }

    fn refresh_settings_controls(
        &mut self,
        title: L10nKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut subs = Vec::new();
        match title {
            L10nKey::SettingsFontFamily
            | L10nKey::SettingsBoldFont
            | L10nKey::SettingsItalicFont
            | L10nKey::SettingsUiFontFamily
            | L10nKey::SettingsSidebarFontFamily => {
                let (font, bold, italic, ui, sidebar) =
                    self.build_font_selects(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.font_select = font;
                    s.font_bold_select = bold;
                    s.font_italic_select = italic;
                    s.ui_font_select = ui;
                    s.sidebar_font_select = sidebar;
                }
            }
            L10nKey::SettingsLanguage => {
                let value = self.build_language_select(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.language_select = value;
                }
            }
            L10nKey::SettingsProgram | L10nKey::SettingsArguments => {
                let (program, args, _) = self.build_shell_inputs(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.shell_program_input = program;
                    s.shell_args_input = args;
                }
            }
            L10nKey::SettingsCustomPath => {
                let value = cx.global::<Config>().working_directory.path.clone();
                if let Some(s) = self.active_settings() {
                    s.wd_path_input
                        .clone()
                        .update(cx, |s, cx| s.set_value(value, window, cx));
                }
            }
            L10nKey::SettingsOpenFilesCommand => {
                let value = self.build_link_file_command_input(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.link_file_command_input = value;
                }
            }
            L10nKey::SettingsAppHttpProxy => {
                let value = self.build_http_proxy_input(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.http_proxy_input = value;
                }
            }
            L10nKey::SettingsScrollSpeed => {
                let value = self.build_scroll_slider(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.scroll_slider = value;
                }
            }
            L10nKey::SettingsOpacity | L10nKey::SettingsBlur | L10nKey::SettingsBackdrop => {
                let value = self.build_window_opacity_slider(&mut subs, window, cx);
                if let Some(s) = self.active_settings_mut() {
                    s.window_opacity_slider = value;
                }
            }
            _ => {}
        }
        if let Some(s) = self.active_settings_mut() {
            s._subs.extend(subs);
        }
        cx.notify();
    }

    /// Settings opens in a window of its own, beside the workspace rather
    /// than over it. Asked for again while that window is up, it comes to the
    /// front — a second ⌘, is someone looking for the window, not asking to
    /// close it.
    pub(crate) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((handle, _)) = self.settings_window {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
            // The window went away without telling us.
            self.settings_window = None;
            self.settings = None;
        }
        if self.settings.is_some() {
            self.close_settings_checked(window, cx);
            return;
        }
        self.remember_active_pane(window, cx);
        if cfg!(test) {
            self.build_settings_state(window, cx);
            return;
        }
        self.open_settings_window_then(window, cx, None);
    }

    fn open_settings_window_then(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: Option<SettingsFollowUp>,
    ) {
        let owner = window.window_handle();
        let app = cx.entity();
        // Deferred: the new window's state is built by updating this entity,
        // which cannot happen while this call still holds it.
        cx.defer(move |cx| {
            let options = crate::ui::settings_window::window_options(cx);
            let opened = cx.open_window(options, |window, cx| {
                app.update(cx, |this, cx| {
                    this.build_settings_state(window, cx);
                    if let Some(then) = then {
                        then(this, window, cx);
                    }
                });
                let view =
                    cx.new(|cx| crate::ui::settings_window::SettingsWindow::new(&app, window, cx));
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            });
            match opened {
                Ok(handle) => app.update(cx, |this, _| {
                    this.settings_window = Some((handle.into(), owner));
                }),
                Err(e) => {
                    log::error!("failed to open the settings window: {e}");
                    app.update(cx, |this, cx| {
                        this.settings = None;
                        cx.notify();
                    });
                }
            }
        });
    }

    /// Build the settings page's state against `window` — the window it will
    /// be drawn in, which owns its inputs' focus.
    fn build_settings_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus_handle = cx.focus_handle();
        let mut subs = Vec::new();
        let (
            font_select,
            font_bold_select,
            font_italic_select,
            ui_font_select,
            sidebar_font_select,
        ) = self.build_font_selects(&mut subs, window, cx);
        let language_select = self.build_language_select(&mut subs, window, cx);
        #[cfg(target_os = "windows")]
        let window_backdrop_select = self.build_window_backdrop_select(&mut subs, window, cx);
        let (shell_program_input, shell_args_input, wd_path_input) =
            self.build_shell_inputs(&mut subs, window, cx);
        let link_file_command_input = self.build_link_file_command_input(&mut subs, window, cx);
        let http_proxy_input = self.build_http_proxy_input(&mut subs, window, cx);
        let scroll_slider = self.build_scroll_slider(&mut subs, window, cx);
        let window_opacity_slider = self.build_window_opacity_slider(&mut subs, window, cx);
        let theme_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(crate::ui::i18n::L10nKey::SearchThemes))
        });
        subs.push(
            cx.subscribe_in(&theme_search, window, |_this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );
        let settings_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(crate::ui::i18n::L10nKey::SearchSettings))
        });
        subs.push(
            cx.subscribe_in(&settings_search, window, |this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.autoselect_settings_search(cx);
                    if let Some(s) = this.active_settings_mut() {
                        s.reveal_first_hit.set(true);
                    }
                    cx.notify();
                }
            }),
        );

        let shortcut_search = cx
            .new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::SettingsNavKeybindings)));
        subs.push(
            cx.subscribe_in(&shortcut_search, window, |_, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );

        let ssh_filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(crate::ui::i18n::L10nKey::FilterHosts))
        });
        subs.push(
            cx.subscribe_in(&ssh_filter, window, |_this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );

        let ssh_quick_connect = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::AppPlaceholderSshQuickConnect))
        });
        subs.push(
            cx.subscribe_in(&ssh_quick_connect, window, |_this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );

        let content_scroll = gpui::ScrollHandle::new();
        content_scroll.set_offset(self.last_settings_location.1);
        let search_anchor = gpui::ScrollAnchor::for_handle(content_scroll.clone());

        self.settings = Some(SettingsState {
            focus_handle: focus_handle.clone(),
            section: self.last_settings_location.0,
            providers: None,
            search: settings_search,
            shortcut_search,
            modified_only: false,
            search_active: false,
            search_return_offset: self.last_settings_location.1,
            search_selection: 0,
            search_rows: std::cell::RefCell::new(None),
            focused_setting: None,
            content_scroll,
            section_offsets: std::collections::HashMap::new(),
            nav_focus: crate::ui::settings::nav_focus_handles(cx),
            theme_list_scroll: gpui::ScrollHandle::new(),
            search_anchor,
            reveal_first_hit: Cell::new(false),
            font_select,
            font_bold_select,
            font_italic_select,
            ui_font_select,
            sidebar_font_select,
            language_select,
            #[cfg(target_os = "windows")]
            window_backdrop_select,
            shell_program_input,
            shell_args_input,
            wd_path_input,
            link_file_command_input,
            http_proxy_input,
            scroll_slider,
            window_opacity_slider,
            theme_editor: None,
            theme_draft: None,
            theme_draft_error: None,
            save_error: None,
            saved_config: cx.global::<Config>().clone(),
            theme_panel_open: false,
            theme_panel_slot: crate::ui::settings::ThemeSlot::Manual,
            theme_page_open: false,
            list_offset: gpui::point(px(0.), px(0.)),
            theme_search,
            recording: None,
            rebinding_note: None,
            ssh_form: None,
            ssh_detail: crate::ui::settings::SshDetail::None,
            ssh_filter,
            ssh_collapsed_groups: std::collections::HashSet::new(),
            ssh_quick_connect,
            agent_hooks_host: crate::ui::host_ops::HostId::LOCAL,
            agent_hooks_states: crate::ui::settings::AgentHooksView::Loading,
            agent_hooks_seq: 0,
            agent_hooks_note: None,
            _subs: subs,
        });
        let search_focus = self
            .settings
            .as_ref()
            .map(|s| s.search.read(cx).focus_handle(cx));
        match search_focus {
            Some(handle) => window.focus(&handle, cx),
            None => window.focus(&focus_handle, cx),
        }
        self.rebuild_theme_editor(window, cx);
        self.ensure_agent_hooks_loaded(cx);
        cx.notify();
    }

    fn build_font_selects(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<SelectState<SearchableVec<String>>>,
        Entity<SelectState<SearchableVec<String>>>,
        Entity<SelectState<SearchableVec<String>>>,
        Entity<SelectState<SearchableVec<String>>>,
        Entity<SelectState<SearchableVec<String>>>,
    ) {
        let cfg = cx.global::<Config>();
        let family = cfg.font_family.clone();
        let font_bold = cfg.font_family_bold.clone();
        let font_italic = cfg.font_family_italic.clone();
        let ui_font_family = cfg.ui_font_family.clone();
        let sidebar_font_family = cfg.sidebar_font_family.clone();
        let mut font_names = cx.text_system().all_font_names();
        if !font_names.contains(&family) {
            font_names.push(family.clone());
            font_names.sort_unstable();
        }
        for configured in [&ui_font_family, &sidebar_font_family]
            .into_iter()
            .flatten()
        {
            if !font_names.contains(configured) {
                font_names.push(configured.clone());
                font_names.sort_unstable();
            }
        }
        let selected_font_index = font_names
            .iter()
            .position(|n| *n == family)
            .map(|row| IndexPath::default().row(row));
        let font_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(font_names.clone()),
                selected_font_index,
                window,
                cx,
            )
            .searchable(true)
        });
        let build_alt_font_select = |value: &Option<String>,
                                     default_label: &str,
                                     names: &[String],
                                     window: &mut Window,
                                     cx: &mut Context<Self>| {
            let mut rows = Vec::with_capacity(names.len() + 1);
            rows.push(default_label.to_string());
            rows.extend(names.iter().cloned());
            let selected = value
                .as_ref()
                .and_then(|v| rows.iter().position(|n| n == v))
                .unwrap_or(0);
            cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(rows),
                    Some(IndexPath::default().row(selected)),
                    window,
                    cx,
                )
                .searchable(true)
            })
        };
        let alt_default = crate::ui::settings::font_default_label();
        let font_bold_select =
            build_alt_font_select(&font_bold, alt_default, &font_names, window, cx);
        let font_italic_select =
            build_alt_font_select(&font_italic, alt_default, &font_names, window, cx);
        let ui_font_select = build_alt_font_select(
            &ui_font_family,
            crate::ui::settings::ui_font_default_label(),
            &font_names,
            window,
            cx,
        );
        let sidebar_font_select = build_alt_font_select(
            &sidebar_font_family,
            crate::ui::settings::ui_font_default_label(),
            &font_names,
            window,
            cx,
        );
        subs.push(cx.subscribe_in(
            &font_select,
            window,
            |this, _select, ev: &SelectEvent<SearchableVec<String>>, _window, cx| {
                if let SelectEvent::Confirm(Some(family)) = ev {
                    this.commit_font_family(family.clone(), cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &font_bold_select,
            window,
            |this, _s, ev: &SelectEvent<SearchableVec<String>>, _w, cx| {
                if let SelectEvent::Confirm(Some(name)) = ev {
                    this.commit_font_family_emphasis(true, name.clone(), cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &font_italic_select,
            window,
            |this, _s, ev: &SelectEvent<SearchableVec<String>>, _w, cx| {
                if let SelectEvent::Confirm(Some(name)) = ev {
                    this.commit_font_family_emphasis(false, name.clone(), cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &ui_font_select,
            window,
            |this, _s, ev: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(name)) = ev {
                    this.commit_ui_font_family(name.clone(), window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &sidebar_font_select,
            window,
            |this, _s, ev: &SelectEvent<SearchableVec<String>>, _window, cx| {
                if let SelectEvent::Confirm(Some(name)) = ev {
                    this.commit_sidebar_font_family(name.clone(), cx);
                }
            },
        ));
        (
            font_select,
            font_bold_select,
            font_italic_select,
            ui_font_select,
            sidebar_font_select,
        )
    }

    fn build_language_select(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<SearchableVec<String>>> {
        let labels = || {
            crate::ui::i18n::SUPPORTED_LANGUAGES
                .iter()
                .map(|lang| t(lang.label_key).to_string())
                .collect::<Vec<_>>()
        };
        let cfg = cx.global::<Config>();
        let current = Self::normalize_gui_language(&cfg.gui_language);
        let rows = labels();
        let selected = crate::ui::i18n::SUPPORTED_LANGUAGES
            .iter()
            .position(|lang| lang.code == current)
            .unwrap_or(0);
        let language_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(rows),
                Some(IndexPath::default().row(selected)),
                window,
                cx,
            )
        });
        subs.push(cx.subscribe_in(
            &language_select,
            window,
            move |this, _select, ev: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(label)) = ev {
                    let rows = labels();
                    if let Some(idx) = rows.iter().position(|r| r == label) {
                        if let Some(lang) = crate::ui::i18n::SUPPORTED_LANGUAGES.get(idx) {
                            this.set_gui_language(lang.code, window, cx);
                        }
                    }
                }
            },
        ));
        language_select
    }

    fn normalize_gui_language(code: &str) -> &'static str {
        crate::ui::i18n::find_language(code)
            .map(|lang| lang.code)
            .unwrap_or_else(crate::ui::i18n::default_language_code)
    }

    /// The backdrop dropdown only lists the presets this Windows build
    /// supports, in the order of `theme::supported_backdrops`; the select
    /// resolves the picked label back through that same list.
    #[cfg(target_os = "windows")]
    fn build_window_backdrop_select(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<SearchableVec<String>>> {
        let rows = window_backdrop_labels(cx.global::<Config>().window_backdrop);
        let selected = window_backdrop_index(cx.global::<Config>().window_backdrop);
        let select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(rows),
                Some(IndexPath::default().row(selected)),
                window,
                cx,
            )
        });
        subs.push(cx.subscribe_in(
            &select,
            window,
            move |this, _select, ev: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(label)) = ev {
                    let current = cx.global::<Config>().window_backdrop;
                    let rows = window_backdrop_labels(current);
                    if let Some(idx) = rows.iter().position(|row| row == label) {
                        this.set_window_backdrop(
                            window_backdrop_from_index(idx, current),
                            window,
                            cx,
                        );
                    }
                }
            },
        ));
        select
    }

    pub(crate) fn set_gui_language(
        &mut self,
        code: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code = Self::normalize_gui_language(code);
        {
            let cfg = cx.global_mut::<Config>();
            cfg.gui_language = code.to_string();
        }
        set_locale(code);
        self.persist_settings_config(cx);
        set_menus(cx);
        // Explorer reads its menu wording from the registry, so it is the one
        // surface a language change does not reach on its own. No-op unless
        // the user installed the context menu, and off Windows entirely.
        crate::core::explorer_context_menu::refresh_labels();
        self.refresh_locale_state(window, cx);
        crate::ui::windows::WindowRegistry::refresh_locale(cx, Some(self.workspace));
    }

    pub(crate) fn refresh_locale_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_search.update(cx, |state, cx| {
            state.set_placeholder(t(L10nKey::SearchFiles), window, cx)
        });
        // The remote Files panel is built once with the app, so its placeholder
        // is the one input that would otherwise keep the old language.
        self.sftp_panel.filter_input.update(cx, |state, cx| {
            state.set_placeholder(t(L10nKey::SearchFiles), window, cx)
        });
        if let Some(s) = self.active_settings() {
            let rows = crate::ui::i18n::SUPPORTED_LANGUAGES
                .iter()
                .map(|lang| t(lang.label_key).to_string())
                .collect::<Vec<_>>();
            s.language_select.update(cx, |state, cx| {
                state.set_items(SearchableVec::new(rows), window, cx);
                let code = Self::normalize_gui_language(&cx.global::<Config>().gui_language);
                let selected = crate::ui::i18n::SUPPORTED_LANGUAGES
                    .iter()
                    .position(|lang| lang.code == code)
                    .unwrap_or(0);
                state.set_selected_index(Some(IndexPath::default().row(selected)), window, cx);
            });
            #[cfg(target_os = "windows")]
            s.window_backdrop_select.update(cx, |state, cx| {
                let current = cx.global::<Config>().window_backdrop;
                let rows = window_backdrop_labels(current);
                state.set_items(SearchableVec::new(rows), window, cx);
                // `set_items` does not preserve the selection; restore the
                // index of the stored value so a locale refresh (which
                // re-translates the labels) cannot leave the dropdown
                // showing no — or the wrong — selection.
                state.set_selected_index(
                    Some(IndexPath::default().row(window_backdrop_index(current))),
                    window,
                    cx,
                );
            });
            s.search.update(cx, |state, cx| {
                state.set_placeholder(t(L10nKey::SearchSettings), window, cx)
            });
            s.theme_search.update(cx, |state, cx| {
                state.set_placeholder(t(L10nKey::SearchThemes), window, cx)
            });
            s.ssh_filter.update(cx, |state, cx| {
                state.set_placeholder(t(L10nKey::FilterHosts), window, cx)
            });
            s.ssh_quick_connect.update(cx, |state, cx| {
                state.set_placeholder(t(L10nKey::AppPlaceholderSshQuickConnect), window, cx)
            });
            s.shell_args_input.update(cx, |state, cx| {
                state.set_placeholder(t(L10nKey::AppPlaceholderNone), window, cx)
            });
            if !cfg!(windows) {
                s.shell_program_input.update(cx, |state, cx| {
                    state.set_placeholder(t(L10nKey::AppPlaceholderLoginShell), window, cx)
                });
            }
            s.link_file_command_input.update(cx, |state, cx| {
                state.set_placeholder(t(L10nKey::AppPlaceholderOpenInDefaultApp), window, cx)
            });
        }
        cx.notify();
    }

    fn build_shell_inputs(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>, Entity<InputState>) {
        let cfg = cx.global::<Config>();
        let (shell_program, shell_args) = match &cfg.shell {
            // Quote each argument back into field text rather than joining on
            // spaces: `join(" ")` cannot spell an argument that contains one,
            // so a perfectly legal `"args": ["-c", "echo hi"]` in config.json
            // refilled as three words and re-committed as three argv the moment
            // the field lost focus — the user never typed a thing (#551).
            // `join_shell_args` quotes only what needs it, and `commit_shell`'s
            // matching `split_shell_args` parses it back losslessly.
            Some(s) => (s.program.clone(), join_shell_args(&s.args)),
            None => (String::new(), String::new()),
        };
        let wd_path = cfg.working_directory.path.clone();
        let platform_default = if cfg!(windows) {
            "PowerShell"
        } else {
            t(L10nKey::AppPlaceholderLoginShell)
        };
        let shell_program_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(platform_default)
                .default_value(shell_program)
        });
        let shell_args_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::AppPlaceholderNone))
                .default_value(shell_args)
        });
        let wd_path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("/path/to/directory")
                .default_value(wd_path)
        });
        let commit_shell = |this: &mut Self, ev: &InputEvent, cx: &mut Context<Self>| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_shell(cx);
            }
        };
        let commit_wd = |this: &mut Self, ev: &InputEvent, cx: &mut Context<Self>| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit_working_directory_path(cx);
            }
        };
        subs.push(
            cx.subscribe_in(&shell_program_input, window, move |this, _i, ev, _w, cx| {
                commit_shell(this, ev, cx)
            }),
        );
        subs.push(
            cx.subscribe_in(&shell_args_input, window, move |this, _i, ev, _w, cx| {
                commit_shell(this, ev, cx)
            }),
        );
        subs.push(
            cx.subscribe_in(&wd_path_input, window, move |this, _i, ev, _w, cx| {
                commit_wd(this, ev, cx)
            }),
        );
        (shell_program_input, shell_args_input, wd_path_input)
    }

    fn build_link_file_command_input(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let value = cx
            .global::<Config>()
            .link_file_command
            .clone()
            .unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(L10nKey::AppPlaceholderOpenInDefaultApp))
                .default_value(value)
        });
        subs.push(
            cx.subscribe_in(&input, window, move |this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_link_file_command(cx);
                }
            }),
        );
        input
    }

    fn build_http_proxy_input(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let value = cx.global::<Config>().http_proxy.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://127.0.0.1:7890")
                .default_value(value)
        });
        subs.push(
            cx.subscribe_in(&input, window, move |this, _i, ev, _w, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_http_proxy(cx);
                }
            }),
        );
        input
    }

    fn commit_http_proxy(&mut self, cx: &mut Context<Self>) {
        let Some(value) = self
            .active_settings()
            .map(|s| s.http_proxy_input.read(cx).value().trim().to_string())
        else {
            return;
        };
        // Keep an unusable value out of `config.json`. The row renders a hint
        // under the input, so the typo does not silently vanish either.
        if !value.is_empty() && !tty7_core::daemon::install::proxy::is_valid_manual(&value) {
            cx.notify();
            return;
        }
        let value = (!value.is_empty()).then_some(value);
        let cfg = cx.global_mut::<Config>();
        if cfg.http_proxy == value {
            return;
        }
        cfg.http_proxy = value;
        self.persist_settings_config(cx);
        cx.notify();
    }

    fn commit_link_file_command(&mut self, cx: &mut Context<Self>) {
        let Some(command) = self.active_settings().map(|s| {
            s.link_file_command_input
                .read(cx)
                .value()
                .trim()
                .to_string()
        }) else {
            return;
        };
        let command = if command.is_empty() {
            None
        } else {
            Some(command)
        };
        let cfg = cx.global_mut::<Config>();
        if cfg.link_file_command == command {
            return;
        }
        cfg.link_file_command = command;
        self.persist_settings_config(cx);
        cx.notify();
    }

    fn build_window_opacity_slider(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let eff = Self::effective_window_opacity(cx);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.2)
                .max(1.0)
                .step(0.01)
                .default_value(eff)
        });
        subs.push(cx.subscribe_in(
            &slider,
            window,
            |this, _s, ev: &SliderEvent, window, cx| match ev {
                SliderEvent::Change(v) => {
                    cx.global_mut::<Config>().window_opacity = Some(v.start().clamp(0.2, 1.0));
                    apply_theme(Some(window), cx);
                    cx.notify();
                }
                SliderEvent::Release(_) => this.persist_settings_config(cx),
            },
        ));
        slider
    }

    fn build_scroll_slider(
        &mut self,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SliderState> {
        let scroll_mult = cx.global::<Config>().mouse_scroll_multiplier;
        let scroll_slider = cx.new(|_| {
            SliderState::new()
                .min(0.5)
                .max(5.0)
                .step(0.25)
                .default_value(scroll_mult)
        });
        subs.push(cx.subscribe_in(
            &scroll_slider,
            window,
            |this, _s, ev: &SliderEvent, _w, cx| match ev {
                SliderEvent::Change(v) => {
                    cx.global_mut::<Config>().mouse_scroll_multiplier = v.start().clamp(0.1, 10.0);
                    cx.notify();
                }
                SliderEvent::Release(_) => this.persist_settings_config(cx),
            },
        ));
        scroll_slider
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.settings.take() {
            self.last_settings_location = (
                s.section,
                if s.search_active {
                    s.search_return_offset
                } else {
                    s.content_scroll.offset()
                },
            );
            match self.settings_window.take() {
                // `window` is the settings window here, so the workspace is
                // reached through its handle — after this update lets go of
                // both it and this entity.
                Some((settings, owner)) => {
                    let app = cx.entity().downgrade();
                    cx.defer(move |cx| {
                        let _ = settings.update(cx, |_, window, _| window.remove_window());
                        let _ = owner.update(cx, |_, window, cx| {
                            window.activate_window();
                            let _ = app.update(cx, |this, cx| this.focus_active(window, cx));
                        });
                    });
                }
                None => self.focus_active(window, cx),
            }
            cx.notify();
        }
    }

    pub(crate) fn has_settings(&self) -> bool {
        self.settings.is_some()
    }

    /// The settings window was closed out from under its state — its owner
    /// is going away, or the window was removed without passing through
    /// `close_settings`. Drop the state without trying to hand focus back.
    pub(crate) fn forget_settings_window(&mut self, cx: &mut Context<Self>) {
        if self.settings_window.take().is_some() {
            self.settings = None;
            cx.notify();
        }
    }

    pub(crate) fn open_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_then(window, cx, move |this, window, cx| {
            this.navigate_settings(section, None, window, cx)
        });
    }

    /// Open settings (or bring its window forward) and then run `then` against
    /// the window the page is drawn in, once its state exists. Anything that
    /// builds inputs for the page — loading a form — has to run there: an
    /// input belongs to the window it was made in.
    pub(crate) fn open_settings_then(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if let Some((handle, _)) = self.settings_window {
            let app = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    let _ = app.update(cx, |this, cx| then(this, window, cx));
                });
            });
            return;
        }
        if self.settings.is_none() {
            self.remember_active_pane(window, cx);
            if !cfg!(test) {
                self.open_settings_window_then(window, cx, Some(Box::new(then)));
                return;
            }
            self.build_settings_state(window, cx);
        }
        then(self, window, cx);
    }

    /// Close settings, then run `then` in the workspace window — where a tab it
    /// opens belongs, whichever window the request came from.
    pub(crate) fn close_settings_then(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let owner = self.settings_window.map(|(_, owner)| owner);
        self.close_settings(window, cx);
        match owner {
            None => then(self, window, cx),
            Some(owner) => {
                let app = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = owner.update(cx, |_, window, cx| {
                        let _ = app.update(cx, |this, cx| then(this, window, cx));
                    });
                });
            }
        }
    }

    /// Resolve a pending form before performing both parts of an external
    /// navigation. Opening the page and loading its form must be one action.
    pub(crate) fn open_ssh_profile_form(
        &mut self,
        profile: crate::core::ssh_profile::SshProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
            this.open_settings_then(window, cx, move |this, window, cx| {
                this.navigate_settings(SettingsSection::Ssh, None, window, cx);
                this.ssh_form_load(&profile, window, cx);
            });
        });
    }

    pub(crate) fn open_ssh_profile_in_settings(
        &mut self,
        id: uuid::Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_settings_edits_resolved(window, cx, move |this, window, cx| {
            // Read after resolving edits, so saving and reopening the same
            // profile cannot load a snapshot from before that save.
            if let Some(profile) = cx
                .global::<Config>()
                .ssh_profiles
                .iter()
                .find(|p| p.id == id)
                .cloned()
            {
                this.open_ssh_profile_form(profile, window, cx);
            } else {
                this.open_settings_section(SettingsSection::Ssh, window, cx);
            }
        });
    }

    pub(crate) fn open_ssh_profile_new_from_target(
        &mut self,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut profile = crate::core::ssh_profile::SshProfile::new(String::new());
        if let Some(qc) = crate::core::ssh_profile::parse_quick_connect(&target) {
            profile.port = qc.port_or_default();
            profile.host = qc.host;
            if let Some(user) = qc.user {
                profile.user = user;
            }
            if profile.name.is_empty() {
                profile.name = profile.host.clone();
            }
        }
        self.open_ssh_profile_form(profile, window, cx);
    }

    fn commit_font_family(&mut self, family: String, cx: &mut Context<Self>) {
        self.font_family = family.clone();
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                let family = family.clone();
                leaf.update(cx, |v, cx| v.set_font_family(family, cx));
            }
        }
        let cfg = cx.global_mut::<Config>();
        cfg.font_family = family;
        self.persist_settings_config(cx);
        cx.notify();
    }

    fn commit_font_family_emphasis(&mut self, bold: bool, name: String, cx: &mut Context<Self>) {
        let family = (name != crate::ui::settings::font_default_label()).then_some(name);
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                let family = family.clone();
                leaf.update(cx, |v, cx| {
                    if bold {
                        v.set_font_family_bold(family, cx);
                    } else {
                        v.set_font_family_italic(family, cx);
                    }
                });
            }
        }
        if bold {
            self.font_family_bold = family.clone();
        } else {
            self.font_family_italic = family.clone();
        }
        let cfg = cx.global_mut::<Config>();
        if bold {
            cfg.font_family_bold = family;
        } else {
            cfg.font_family_italic = family;
        }
        self.persist_settings_config(cx);
        cx.notify();
    }

    fn commit_sidebar_font_family(&mut self, name: String, cx: &mut Context<Self>) {
        let family = (name != crate::ui::settings::ui_font_default_label()).then_some(name);
        let cfg = cx.global_mut::<Config>();
        if cfg.sidebar_font_family == family {
            return;
        }
        cfg.sidebar_font_family = family;
        self.persist_settings_config(cx);
        cx.refresh_windows();
        cx.notify();
    }

    fn commit_ui_font_family(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let family = (name != crate::ui::settings::ui_font_default_label()).then_some(name);
        let cfg = cx.global_mut::<Config>();
        if cfg.ui_font_family == family {
            return;
        }
        cfg.ui_font_family = family;
        self.persist_settings_config(cx);
        apply_theme(Some(window), cx);
        cx.refresh_windows();
        cx.notify();
    }

    fn reload_from_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        apply_theme(Some(window), cx);
        self.sync_window_opacity_slider(window, cx);
        // Another window — or a hand edit / config sync picked up by the
        // `Config` watcher — can change the backdrop while this window's
        // settings panel is open. The window itself already switched
        // material above, so the dropdown has to follow or it contradicts
        // what it describes.
        #[cfg(target_os = "windows")]
        self.sync_window_backdrop_select(window, cx);
        let config = cx.global::<Config>().clone();
        if config.cursor_style != self.terminal_cursor_style
            || config.scrollback_limit != self.terminal_scrollback_limit
        {
            self.terminal_cursor_style = config.cursor_style;
            self.terminal_scrollback_limit = config.scrollback_limit;
            self.apply_terminal_config_to_panes(&config, cx);
        }
        let (font_size, line_height, font_family, font_fallbacks, font_features) = {
            let cfg = cx.global::<Config>();
            (
                cfg.font_size,
                cfg.line_height,
                cfg.font_family.clone(),
                cfg.font_fallbacks.clone(),
                cfg.font_features
                    .as_ref()
                    .map(crate::core::config::gpui_font_features),
            )
        };
        // A config change can arrive while the divider is held or the width
        // is still travelling. Adopting the config then would fight the hand
        // (or the spring) and save a width nobody chose; the next release or
        // fit writes the new width back to the config. Outside a gesture, an
        // edit that names a different width wins and cancels the old spring.
        let cfg_width = cx.global::<Config>().sidebar_width;
        let aiming = self
            .sidebar_width_spring
            .borrow()
            .as_ref()
            .map(|spring| spring.target());
        if !self.sidebar_dragging.get() && aiming != Some(cfg_width) {
            self.sidebar_width_spring.borrow_mut().take();
            self.sidebar_width_follow.borrow_mut().take();
            self.sidebar_width.set(cfg_width);
        }
        self.right_panel_width
            .set(cx.global::<Config>().right_panel_width);
        self.document_ratio
            .set(cx.global::<Config>().document_ratio);
        if font_size != self.font_size {
            self.font_size = font_size;
            let px_size = px(font_size);
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.font_size = px_size;
                        cx.notify();
                    });
                }
            }
        }
        if line_height != self.line_height {
            self.line_height = line_height;
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.line_height_mul = line_height;
                        cx.notify();
                    });
                }
            }
        }
        if font_family != self.font_family {
            self.font_family = font_family.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let family = font_family.clone();
                    leaf.update(cx, |v, cx| v.set_font_family(family, cx));
                }
            }
        }
        // A `font_fallbacks` edit on its own reached no live pane at all: the
        // chain is built once per view and from then on only cloned around.
        // `set_font_family` rereads it too, so an edit that moves both ends up
        // building the same chain twice rather than disagreeing about it.
        if font_fallbacks != self.font_fallbacks {
            self.font_fallbacks = font_fallbacks;
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.reread_fallback_chain(cx);
                        cx.notify();
                    });
                }
            }
        }
        if font_features != self.font_features {
            self.font_features = font_features.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let features = font_features.clone();
                    leaf.update(cx, |v, cx| v.set_font_features(features, cx));
                }
            }
        }
        let (bold, italic) = {
            let cfg = cx.global::<Config>();
            (cfg.font_family_bold.clone(), cfg.font_family_italic.clone())
        };
        if bold != self.font_family_bold {
            self.font_family_bold = bold.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let bold = bold.clone();
                    leaf.update(cx, |v, cx| v.set_font_family_bold(bold, cx));
                }
            }
        }
        if italic != self.font_family_italic {
            self.font_family_italic = italic.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let italic = italic.clone();
                    leaf.update(cx, |v, cx| v.set_font_family_italic(italic, cx));
                }
            }
        }
        let report_mouse = cx.global::<Config>().mouse_reporting;
        let prompt_editor = cx.global::<Config>().prompt_editor;
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    if v.report_mouse != report_mouse {
                        v.report_mouse = report_mouse;
                        cx.notify();
                    }
                    // A hand edit of `config.json` — or another window's
                    // settings page — has to move a live pane between the
                    // local editor and ZLE too, not just the window that
                    // flipped the switch.
                    v.set_prompt_editor(prompt_editor, cx);
                });
            }
        }
        // The `apply_theme` at the top repainted from whatever the reload
        // brought in; tell the agents if that crossed light/dark.
        self.report_color_scheme_if_changed(cx);
        cx.notify();
    }

    /// Saves the shell after the detected-shell menu wrote into the field.
    ///
    /// The field itself only commits on Enter or blur, and picking from a menu
    /// is neither — without this the choice would sit in the box unsaved until
    /// the user happened to click into it and out again.
    pub(crate) fn commit_shell_from_picker(&mut self, cx: &mut Context<Self>) {
        self.commit_shell(cx);
        cx.notify();
    }

    fn commit_shell(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.active_settings() else {
            return;
        };
        let program = settings
            .shell_program_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        // Split the way a command line splits, not on raw whitespace: the text
        // goes on to become argv verbatim, and `split_whitespace` kept the
        // quote characters while tearing the quoted string apart — `-c "echo
        // hi"` reached the shell as `["-c", "\"echo", "hi\""]` (#551).
        let raw_args = settings.shell_args_input.read(cx).value();
        let args: Vec<String> = match split_shell_args(&raw_args) {
            Ok(args) => args,
            // A quote that never closes names no argv at all, so this text
            // cannot go into `config.json` — the proxy row's pattern: leave the
            // stored arguments alone and let the row explain why under the
            // input after this notify. The rest of the row still commits: the
            // Program the user just typed, or picked from the menu, is not
            // theirs to lose over the field below it.
            Err(_) => {
                cx.notify();
                let cfg = cx.global::<Config>();
                cfg.shell
                    .as_ref()
                    .map(|s| s.args.clone())
                    .unwrap_or_default()
            }
        };
        let shell = if program.is_empty() {
            None
        } else {
            Some(ShellConfig { program, args })
        };
        {
            let cfg = cx.global_mut::<Config>();
            if cfg.shell == shell {
                return;
            }
            cfg.shell = shell;
            self.persist_settings_config(cx);
        }
        // Shell discovery runs off the UI thread and now includes the saved
        // configured shell, so refresh the menu without blocking Settings.
        self.refresh_shells(cx);
    }

    pub(crate) fn set_working_directory_strategy(
        &mut self,
        strategy: crate::core::config::WdStrategy,
        cx: &mut Context<Self>,
    ) {
        let cfg = cx.global_mut::<Config>();
        if cfg.working_directory.strategy == strategy {
            return;
        }
        cfg.working_directory.strategy = strategy;
        self.persist_settings_config(cx);
        cx.notify();
    }

    fn commit_working_directory_path(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self
            .active_settings()
            .map(|s| s.wd_path_input.read(cx).value().trim().to_string())
        else {
            return;
        };
        // A typo here is not a directory, and the daemon then silently falls
        // back to its own cwd for every new pane — "new shells don't start in
        // my project" reads as a tty7 bug rather than a typo (#601). Refuse
        // to save, the proxy row's pattern (#551): the field keeps the text,
        // the settings row explains in red, and the last good value stays in
        // config.json.
        if !wd_path_saveable(&path) {
            cx.notify();
            return;
        }
        let cfg = cx.global_mut::<Config>();
        if cfg.working_directory.path == path {
            return;
        }
        cfg.working_directory.path = path;
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn active_settings(&self) -> Option<&SettingsState> {
        self.settings.as_ref()
    }

    pub(crate) fn active_settings_mut(&mut self) -> Option<&mut SettingsState> {
        self.settings.as_mut()
    }

    pub(crate) fn tab_ssh_dot(&self, tab: &Tab, cx: &App) -> Option<u32> {
        self.pane_ssh_dot(&tab.pane.first_leaf()?, cx)
    }

    /// The colour of one pane's connection dot: its SSH phase, or grey for a
    /// remote that is not SSH. `None` for a local pane.
    pub(crate) fn pane_ssh_dot(&self, leaf: &crate::ui::pane::PaneSlot, cx: &App) -> Option<u32> {
        use crate::daemon::protocol::SshPhase;
        let v = leaf.terminal()?.read(cx);
        if let Some(phase) = v.ssh_phase() {
            let rgb = if v.ssh_disconnected() {
                0xEF4444
            } else {
                match phase {
                    SshPhase::Connecting | SshPhase::Authenticating => 0xF59E0B,
                    SshPhase::Connected => 0x22C55E,
                    SshPhase::Failed { .. } => 0xEF4444,
                }
            };
            Some(rgb)
        } else if v
            .remote_context()
            .is_some_and(|r| r.kind != crate::daemon::protocol::RemoteKind::Wsl)
        {
            Some(0x9CA3AF)
        } else {
            None
        }
    }

    fn leaf_is_warn_ssh(&self, leaf: &Entity<TerminalView>, cx: &App) -> bool {
        use crate::daemon::protocol::SshPhase;
        let v = leaf.read(cx);
        let connected = matches!(v.ssh_phase(), Some(SshPhase::Connected)) && !v.terminal.exited;
        if !connected {
            return false;
        }
        let cfg = cx.global::<Config>();
        let per_profile = v
            .ssh_spec()
            .and_then(|s| s.profile_id.clone())
            .and_then(|id| uuid::Uuid::parse_str(&id).ok())
            .and_then(|id| cfg.ssh_profiles.iter().find(|p| p.id == id))
            .and_then(|p| p.warn_on_close);
        per_profile.unwrap_or(cfg.ssh_warn_on_close)
    }

    fn ask_before_closing(
        &mut self,
        target: CloseTarget,
        reason: CloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sidebar_open(cx) {
            self.sidebar_close_confirm = None;
            if self.close_prompt_open {
                return;
            }
            self.close_prompt_open = true;
            let ends_the_tab = matches!(target, CloseTarget::Tab(_))
                || match target {
                    CloseTarget::Pane { tab, .. } => self
                        .tabs
                        .iter()
                        .find(|candidate| candidate.tree_id.get() == tab)
                        .is_some_and(|candidate| candidate.pane.leaves().len() <= 1),
                    CloseTarget::Tab(_) => false,
                };
            let title = match reason {
                CloseReason::LiveSsh => t(L10nKey::CloseSshConnectionTitle),
                _ if ends_the_tab => t(L10nKey::CloseTabBusyTitle),
                _ => t(L10nKey::ClosePaneBusyTitle),
            };
            let body = close_hint(&reason);
            let answer = window.prompt(
                PromptLevel::Warning,
                title,
                Some(&body),
                &crate::ui::confirm_answers(t(L10nKey::Close), t(L10nKey::Keep)),
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                let close = matches!(answer.await, Ok(0));
                let _ = this.update_in(cx, |this, window, cx| {
                    this.close_prompt_open = false;
                    if close {
                        match target {
                            CloseTarget::Tab(id) => {
                                if let Some(index) =
                                    this.tabs.iter().position(|tab| tab.tree_id.get() == id)
                                {
                                    this.close_tab_inner(index, true, window, cx);
                                }
                            }
                            CloseTarget::Pane { tab, leaf } => {
                                this.close_confirmed_pane(tab, leaf, window, cx)
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let (tab, leaf) = match target {
            CloseTarget::Tab(id) => (id, None),
            CloseTarget::Pane { tab, leaf } => (tab, Some(leaf)),
        };
        self.sidebar_close_confirm = Some(SidebarCloseConfirm {
            tab,
            leaf,
            reason: Some(reason.clone()),
            hint: close_hint(&reason),
        });
        cx.notify();
    }

    /// The first reason this pane should not simply vanish.
    fn leaf_close_reason(&self, leaf: &Entity<TerminalView>, cx: &App) -> Option<CloseReason> {
        if self.leaf_is_warn_ssh(leaf, cx) {
            return Some(CloseReason::LiveSsh);
        }
        let view = leaf.read(cx);
        if view.agent() == Some(crate::core::cli_agent::CLIAgent::Pi) {
            return Some(CloseReason::PiSession);
        }
        view.busy().map(CloseReason::Busy)
    }

    /// Whether closing this tab would drop a connection the user asked to be
    /// warned about. Narrower than [`Self::tab_close_reason`] on purpose — see
    /// the bulk closes, which skip these and only these.
    fn tab_has_warn_ssh(&self, index: usize, cx: &App) -> bool {
        self.tabs.get(index).is_some_and(|tab| {
            tab.pane
                .terminals()
                .iter()
                .any(|l| self.leaf_is_warn_ssh(l, cx))
        })
    }

    fn tab_close_reason(&self, index: usize, cx: &App) -> Option<CloseReason> {
        self.tabs
            .get(index)?
            .pane
            .terminals()
            .iter()
            .find_map(|l| self.leaf_close_reason(l, cx))
    }

    fn focused_pane_close_reason(&self, window: &Window, cx: &App) -> Option<CloseReason> {
        let leaf = self
            .tabs
            .get(self.active)?
            .pane
            .focused_or_first(window, cx)?;
        self.leaf_close_reason(&leaf, cx)
    }

    pub(crate) fn active_ssh_pane(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(u64, RemoteContext)> {
        let pane = self
            .tabs
            .get(self.active)?
            .pane
            .focused_or_first(window, cx)?;
        let pane = pane.read(cx);
        let remote = pane.remote_context()?;
        (remote.kind != crate::daemon::protocol::RemoteKind::Wsl).then_some((pane.pane_id, remote))
    }

    pub(crate) fn active_connected_native_ssh_pane(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(u64, RemoteContext)> {
        use crate::daemon::protocol::{RemoteKind, SshPhase};
        let (pane_id, remote) = self.active_ssh_pane(window, cx)?;
        if remote.kind != RemoteKind::NativeSsh {
            return None;
        }
        let leaf = self
            .tabs
            .get(self.active)?
            .pane
            .focused_or_first(window, cx)?;
        matches!(leaf.read(cx).ssh_phase(), Some(SshPhase::Connected)).then_some((pane_id, remote))
    }

    pub(crate) fn select_settings_section(
        &mut self,
        target: SettingsSection,
        cx: &mut Context<Self>,
    ) {
        self.sync_settings_provider_inputs(cx);
        if let Some(s) = self.settings.as_mut() {
            let moved = s.section != target;
            if moved && let Some(providers) = s.providers.as_mut() {
                providers.hide_for_navigation();
            }
            if moved {
                // Leave this page where the reader left it, and pick up the
                // target page where it was last seen. A search jump clears the
                // saved position afterwards and starts from the top.
                s.section_offsets
                    .insert(s.section, s.content_scroll.offset());
                let offset = s
                    .section_offsets
                    .get(&target)
                    .copied()
                    .unwrap_or_else(|| gpui::point(px(0.), px(0.)));
                s.content_scroll.set_offset(offset);
            }
            s.section = target;
            s.recording = None;
            // Arriving on a page with a query live means arriving to look for
            // what the nav badge counted, so take the page to it.
            if moved {
                s.reveal_first_hit.set(true);
                s.theme_page_open = false;
            }
            if target == SettingsSection::Agents {
                s.agent_hooks_states = crate::ui::settings::AgentHooksView::Loading;
            }
        }
        self.ensure_agent_hooks_loaded(cx);
        cx.notify();
    }

    fn ensure_agent_hooks_loaded(&mut self, cx: &mut Context<Self>) {
        if self
            .active_settings()
            .is_some_and(|s| s.section == SettingsSection::Agents)
        {
            self.load_agent_hooks_states(cx);
        }
    }

    pub(crate) fn agent_hooks_machines(
        &self,
        cx: &mut App,
    ) -> Vec<crate::ui::settings::AgentHooksMachine> {
        use crate::ui::settings::AgentHooksMachine;
        let mut out = vec![AgentHooksMachine {
            host: crate::ui::host_ops::HostId::LOCAL,
            label: t(L10nKey::AppAgentHooksThisComputer).to_string(),
        }];
        let configured = crate::ui::remote_connect::available_hosts(cx);
        for id in crate::ui::host_registry::HostRegistry::ids(cx) {
            if id.is_local() {
                continue;
            }
            let label = configured
                .iter()
                .find(|h| h.target.host_id() == id)
                .map(|h| h.label.clone())
                .unwrap_or_else(|| t(L10nKey::AppAgentHooksRemoteMachine).to_string());
            out.push(AgentHooksMachine { host: id, label });
        }
        out
    }

    pub(crate) fn agent_hooks_offline_count(&self, cx: &mut App) -> usize {
        let connected = crate::ui::host_registry::HostRegistry::ids(cx);
        cx.global::<Config>()
            .ssh_profiles
            .iter()
            .filter(|p| {
                !connected
                    .contains(&crate::core::session::RemoteTarget::Profile { id: p.id }.host_id())
            })
            .count()
    }

    pub(crate) fn select_agent_hooks_host(
        &mut self,
        host: crate::ui::host_ops::HostId,
        cx: &mut Context<Self>,
    ) {
        if let Some(s) = self.settings.as_mut() {
            if s.agent_hooks_host == host {
                return;
            }
            s.agent_hooks_host = host;
            s.agent_hooks_note = None;
            s.agent_hooks_states = crate::ui::settings::AgentHooksView::Loading;
        }
        self.load_agent_hooks_states(cx);
        cx.notify();
    }

    fn load_agent_hooks_states(&mut self, cx: &mut Context<Self>) {
        use crate::core::agent_hooks::{HookAgent, HookTarget};
        use crate::ui::settings::{AgentHookRow, AgentHooksView};

        let Some(host_id) = self.settings.as_ref().map(|s| s.agent_hooks_host) else {
            return;
        };
        let seq = match self.settings.as_mut() {
            Some(s) => {
                s.agent_hooks_seq += 1;
                s.agent_hooks_seq
            }
            None => return,
        };
        let Some((host, home)) = self.agent_hooks_link(host_id, cx) else {
            if let Some(s) = self.settings.as_mut() {
                s.agent_hooks_states = AgentHooksView::Unavailable(Self::agent_hooks_offline_msg());
            }
            cx.notify();
            return;
        };

        crate::ui::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                let target = match &home {
                    Some(home) => HookTarget::remote(h, home.clone()),
                    None => HookTarget::local(h)?,
                };
                Some(
                    HookAgent::ALL
                        .into_iter()
                        .map(|agent| AgentHookRow {
                            agent,
                            state: crate::core::agent_hooks::hooks_state(&target, agent),
                            target: agent.target_display(&target),
                        })
                        .collect::<Vec<_>>(),
                )
            },
            move |this, rows, cx| {
                if let Some(s) = this.settings.as_mut()
                    && s.agent_hooks_seq == seq
                {
                    s.agent_hooks_states = match rows {
                        Some(rows) => AgentHooksView::Ready(rows),
                        None => AgentHooksView::Unavailable(
                            t(L10nKey::AppAgentHooksNoHomeDir).to_string(),
                        ),
                    };
                    cx.notify();
                }
            },
        );
    }

    fn agent_hooks_offline_msg() -> String {
        t(L10nKey::AppAgentHooksOffline).to_string()
    }

    fn agent_hooks_link(
        &self,
        host_id: crate::ui::host_ops::HostId,
        cx: &mut App,
    ) -> Option<(crate::ui::host_ops::SharedHost, Option<std::path::PathBuf>)> {
        let host = crate::ui::host_registry::HostRegistry::get(cx, host_id)?;
        if host_id.is_local() {
            return Some((host, None));
        }
        if !host.is_connected() {
            return None;
        }
        let home = crate::ui::remote_connect::HostLinks::home(cx, host_id)?;
        Some((host, Some(home)))
    }

    pub(crate) fn settings_install_agent_hooks(
        &mut self,
        agent: crate::core::agent_hooks::HookAgent,
        cx: &mut Context<Self>,
    ) {
        self.run_agent_hooks_action(agent, true, cx);
    }

    pub(crate) fn settings_uninstall_agent_hooks(
        &mut self,
        agent: crate::core::agent_hooks::HookAgent,
        cx: &mut Context<Self>,
    ) {
        self.run_agent_hooks_action(agent, false, cx);
    }

    /// Words a hook install or removal for the note in Settings.
    ///
    /// `agent_hooks` returns what it did rather than a sentence, because it
    /// lives in `tty7-core` and cannot reach `src/ui/i18n` — it used to hand
    /// back English prose, which a Chinese or Japanese UI then showed as-is.
    fn agent_hooks_outcome_msg(outcome: &crate::core::agent_hooks::HookOutcome) -> String {
        use crate::core::agent_hooks::HookOutcome as O;
        match outcome {
            O::Installed => t(L10nKey::AppAgentHooksInstalled).to_string(),
            O::InstalledEnableCodexThere => {
                t(L10nKey::AppAgentHooksInstalledEnableCodexThere).to_string()
            }
            O::InstalledCodexEnableFailed(e) => t_fmt(
                L10nKey::AppAgentHooksInstalledCodexEnableFailed,
                &[("error", e)],
            ),
            O::Removed => t(L10nKey::AppAgentHooksRemoved).to_string(),
            O::NothingInstalled => t(L10nKey::AppAgentHooksNothingInstalled).to_string(),
            O::NoTty7Hooks => t(L10nKey::AppAgentHooksNoTty7Hooks).to_string(),
        }
    }

    fn run_agent_hooks_action(
        &mut self,
        agent: crate::core::agent_hooks::HookAgent,
        install: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::core::agent_hooks::HookTarget;

        let Some(host_id) = self.settings.as_ref().map(|s| s.agent_hooks_host) else {
            return;
        };
        let Some((host, home)) = self.agent_hooks_link(host_id, cx) else {
            if let Some(s) = self.settings.as_mut() {
                s.agent_hooks_note = Some((agent, Self::agent_hooks_offline_msg()));
                s.agent_hooks_states = crate::ui::settings::AgentHooksView::Unavailable(
                    Self::agent_hooks_offline_msg(),
                );
            }
            cx.notify();
            return;
        };

        crate::ui::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                let target = match &home {
                    Some(home) => HookTarget::remote(h, home.clone()),
                    None => HookTarget::local(h).ok_or_else(|| {
                        anyhow::anyhow!("{}", t(L10nKey::AppAgentHooksHomeDirUnresolved))
                    })?,
                };
                if install {
                    crate::core::agent_hooks::install_hooks(&target, agent)
                } else {
                    crate::core::agent_hooks::uninstall_hooks(&target, agent)
                }
            },
            move |this, result, cx| {
                if let Some(s) = this.settings.as_mut() {
                    s.agent_hooks_note = Some((
                        agent,
                        match result {
                            Ok(outcome) => Self::agent_hooks_outcome_msg(&outcome),
                            // Every sibling error names its action; this one
                            // said only "Failed:", leaving the note that
                            // reports it silent about which half of the
                            // toggle had not happened.
                            Err(e) => t_fmt(
                                match install {
                                    true => L10nKey::AppAgentHooksInstallFailed,
                                    false => L10nKey::AppAgentHooksRemoveFailed,
                                },
                                &[("error", &e.to_string())],
                            ),
                        },
                    ));
                }
                this.load_agent_hooks_states(cx);
                cx.notify();
            },
        );
    }

    pub(crate) fn autoselect_settings_search(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.settings.as_mut() {
            let active = !s.search.read(cx).value().trim().is_empty() || s.modified_only;
            if active && !s.search_active {
                s.search_return_offset = s.content_scroll.offset();
            }
            if active {
                s.content_scroll.set_offset(gpui::point(px(0.), px(0.)));
            } else if s.search_active {
                s.content_scroll.set_offset(s.search_return_offset);
            }
            s.search_active = active;
            s.search_selection = 0;
            if active {
                s.focused_setting = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn start_recording_key(
        &mut self,
        action: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, _window, cx| {
            let keystroke = ev.keystroke.clone();
            let _ = this.update(cx, |this, cx| this.on_record_key(&keystroke, cx));
            cx.stop_propagation();
        });
        self.record_gen = self.record_gen.wrapping_add(1);
        if let Some(s) = self.active_settings_mut() {
            s.rebinding_note = None;
            s.recording = Some(Recording {
                action,
                chords: Vec::new(),
                _intercept: intercept,
            });
        }
        cx.notify();
    }

    fn on_record_key(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) {
        let Some((action, has_chords)) = self
            .active_settings()
            .and_then(|s| s.recording.as_ref())
            .map(|r| (r.action.clone(), !r.chords.is_empty()))
        else {
            return;
        };
        match keystroke.key.as_str() {
            "escape" => {
                self.stop_recording(cx);
                return;
            }
            "backspace" | "delete" => {
                if has_chords {
                    if let Some(r) = self
                        .active_settings_mut()
                        .and_then(|s| s.recording.as_mut())
                    {
                        r.chords.pop();
                    }
                    let still_has = self
                        .active_settings()
                        .and_then(|s| s.recording.as_ref())
                        .is_some_and(|r| !r.chords.is_empty());
                    if still_has {
                        self.schedule_recording_commit(cx);
                    } else {
                        self.record_gen = self.record_gen.wrapping_add(1);
                    }
                    cx.notify();
                } else {
                    self.stop_recording(cx);
                    self.unbind_keybinding(action, cx);
                }
                return;
            }
            _ => {}
        }
        let Some(spec) = crate::ui::keymap::spec_from_keystroke(keystroke) else {
            return;
        };
        if let Some(r) = self
            .active_settings_mut()
            .and_then(|s| s.recording.as_mut())
        {
            r.chords.push(spec);
        }
        self.schedule_recording_commit(cx);
        cx.notify();
    }

    fn schedule_recording_commit(&mut self, cx: &mut Context<Self>) {
        self.record_gen = self.record_gen.wrapping_add(1);
        let generation = self.record_gen;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(std::time::Duration::from_millis(RECORD_COMMIT_DELAY_MS)).await;
            let _ = this.update(cx, |this, cx| {
                if this.record_gen == generation {
                    this.commit_recording(cx);
                }
            });
        })
        .detach();
    }

    fn commit_recording(&mut self, cx: &mut Context<Self>) {
        let Some((action, chords)) = self
            .active_settings()
            .and_then(|s| s.recording.as_ref())
            .filter(|r| !r.chords.is_empty())
            .map(|r| (r.action.clone(), r.chords.clone()))
        else {
            return;
        };
        self.stop_recording(cx);
        self.assign_keybinding(action, chords.join(" "), cx);
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.record_gen = self.record_gen.wrapping_add(1);
        if let Some(s) = self.active_settings_mut() {
            s.recording = None;
        }
        cx.notify();
    }

    fn assign_keybinding(&mut self, action: String, spec: String, cx: &mut Context<Self>) {
        // Compared as chords, not as spellings: a recorded `secondary-}` and a
        // config's `secondary-shift-]` are one keystroke written two ways, and
        // only `same_chord` sees it. Compared as text, the displacement never
        // fires and both bindings survive onto that keystroke, where which one
        // wins is arbitrary (#750).
        //
        // Only that chord moves: the action that had it keeps any others it
        // has, since an action can carry several (#868) and emptying it would
        // take away keys that were never on this keystroke. An extra default —
        // Alt+Enter beside Shift+Enter — follows its action's first chord rather
        // than being one of its own, so its owner is unbound outright, as it
        // always was.
        use crate::ui::keymap::same_chord;
        let displaced: Option<(String, Vec<String>)> = crate::ui::keymap::effective_chords(cx)
            .into_iter()
            .find(|(a, chords)| *a != action && chords.iter().any(|k| same_chord(k, &spec)))
            .map(|(a, chords)| {
                let rest = chords.into_iter().filter(|k| !same_chord(k, &spec));
                (a, rest.collect())
            })
            .or_else(|| {
                crate::ui::keymap::extra_bindings(cx)
                    .into_iter()
                    .find(|(a, k)| *a != action && same_chord(k, &spec))
                    .map(|(a, _)| (a, Vec::new()))
            });
        // A trailing "…" on an action name marks a command that opens
        // something; it is not punctuation, and inside a sentence it reads as
        // the sentence trailing off — "Rename Tab… took the shortcut from".
        let in_prose = |name: &str| name.trim_end_matches('…').to_string();
        let note = displaced.as_ref().map(|(other, _)| {
            t_fmt(
                L10nKey::AppKeybindingDisplacedNote,
                &[
                    (
                        "action",
                        &in_prose(&crate::ui::keymap::action_entry(&action).1),
                    ),
                    (
                        "previous",
                        &in_prose(&crate::ui::keymap::action_entry(other).1),
                    ),
                ],
            )
        });
        // Both written as lists. Recording a shortcut sets it — the row showed
        // one chord and now shows another — and a bare string in config adds a
        // chord beside the default instead (#868).
        self.update_config(cx, |cfg| {
            use crate::core::config::KeybindingOverride;
            if let Some((other, rest)) = &displaced {
                cfg.keybindings
                    .insert(other.clone(), KeybindingOverride::Exact(rest.clone()));
            }
            cfg.keybindings
                .insert(action, KeybindingOverride::Exact(vec![spec]));
        });
        crate::ui::keymap::rebind(cx);
        if let Some(s) = self.active_settings_mut() {
            s.rebinding_note = note;
        }
        cx.notify();
    }

    /// Takes every chord off an action, and keeps it off.
    ///
    /// ⌫ on a row that has recorded nothing used to *reset* it — drop the
    /// override so the action gets its shipped chord back. On a row nobody has
    /// overridden, which is every row the first time it is looked at, that is a
    /// no-op: someone pressing Backspace over Alt+1 to be rid of it watched
    /// Alt+1 sit exactly where it was and read it as the default restoring
    /// itself (#901). Nothing anywhere in the app said "this action should have
    /// no key", though `config.json` has spelled it `[]` since #868.
    ///
    /// So ⌫ writes that empty list, and the **Reset** button beside the row —
    /// which appears the moment an action is overridden, this way included — is
    /// the way back to the default.
    pub(crate) fn unbind_keybinding(&mut self, action: String, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.keybindings.insert(
                action,
                crate::core::config::KeybindingOverride::Exact(Vec::new()),
            );
        });
        crate::ui::keymap::rebind(cx);
        if let Some(s) = self.active_settings_mut() {
            s.recording = None;
            s.rebinding_note = None;
        }
        cx.notify();
    }

    pub(crate) fn reset_keybinding(&mut self, action: String, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.keybindings.remove(&action);
        });
        crate::ui::keymap::rebind(cx);
        if let Some(s) = self.active_settings_mut() {
            s.recording = None;
            s.rebinding_note = None;
        }
        cx.notify();
    }

    pub(crate) fn restore_default_keybindings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing here is recoverable: the overrides are dropped from config
        // and the only record of them was the config.
        if cx.global::<Config>().keybindings.is_empty() {
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            t(crate::ui::i18n::L10nKey::SettingsRestoreAllDefaults),
            Some(t(crate::ui::i18n::L10nKey::SettingsRestoreAllDefaultsBody)),
            &crate::ui::confirm_answers(
                t(crate::ui::i18n::L10nKey::SettingsRestoreAllDefaults),
                t(crate::ui::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(0) = answer.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.restore_default_keybindings_confirmed(cx)
            });
        })
        .detach();
    }

    fn restore_default_keybindings_confirmed(&mut self, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| cfg.keybindings.clear());
        crate::ui::keymap::rebind(cx);
        if let Some(s) = self.active_settings_mut() {
            s.recording = None;
            s.rebinding_note = None;
        }
        cx.notify();
    }

    pub(crate) fn set_keybinding_preset(&mut self, preset: &str, cx: &mut Context<Self>) {
        let preset = preset.to_string();
        self.update_config(cx, |cfg| cfg.keybinding_preset = preset);
        crate::ui::keymap::rebind(cx);
        if let Some(s) = self.active_settings_mut() {
            s.recording = None;
            s.rebinding_note = None;
        }
        cx.notify();
    }

    pub(crate) fn set_keybinding_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        let prefix = prefix.to_string();
        self.update_config(cx, |cfg| cfg.prefix = prefix);
        crate::ui::keymap::rebind(cx);
        cx.notify();
    }

    #[allow(dead_code)]
    pub(crate) fn open_config_file(&self, cx: &Context<Self>) {
        let Some(path) = crate::core::config::config_path("config.json") else {
            return;
        };
        if !path.exists() {
            cx.global::<Config>().save();
        }
        open_in_file_manager(&path);
    }
}

pub(crate) fn open_in_file_manager(path: &std::path::Path) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(error) = std::process::Command::new(opener).arg(path).spawn() {
        log::warn!("failed to open {}: {error}", path.display());
    }
}

pub(crate) fn open_in_windows_terminal(path: &std::path::Path, window: &mut Window, cx: &mut App) {
    if let Err(error) = std::process::Command::new("wt.exe")
        .arg("-d")
        .arg(path)
        .spawn()
    {
        log::warn!(
            "failed to open {} in Windows Terminal: {error}",
            path.display()
        );
        window.push_notification(
            t_fmt(
                L10nKey::RepoOpenTerminalFailed,
                &[("error", &error.to_string())],
            ),
            cx,
        );
    }
}

#[cfg(test)]
pub(crate) mod render_probe {
    use std::cell::Cell;

    thread_local! {
        static DRAWS: Cell<u64> = const { Cell::new(0) };
                                static BUDGET: Cell<Option<u64>> = const { Cell::new(None) };
    }

    pub(crate) fn record() {
        let n = DRAWS.get() + 1;
        DRAWS.set(n);
        if let Some(budget) = BUDGET.get()
            && n > budget
        {
            BUDGET.set(None);
            panic!(
                "the window drew more than {budget} frames without input: it never reached \
                 render idle (issue #243)"
            );
        }
    }

    pub(crate) fn arm(budget: u64) {
        DRAWS.set(0);
        BUDGET.set(Some(budget));
    }

    pub(crate) fn draws() -> u64 {
        DRAWS.get()
    }
}

impl Tty7App {
    fn render_remote_workspace_strip(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.tabs.is_empty() {
            return None;
        }
        let status = self.remote_status(cx)?;
        let machine = self.remote_machine_label(cx);
        let message = status.strip_message(&machine)?;
        // While an install runs, the strip is that install's progress: the
        // refusal it is answering is no longer the news, and the button that
        // started it would only start a second one.
        let installing = self.remote_strip_progress(cx);
        let action = installing
            .is_none()
            .then(|| self.remote_strip_action(&status, cx))
            .flatten();
        let theme = cx.theme();
        let message = match installing {
            Some(phase) => format!(
                "{machine} — {}",
                crate::ui::remote_workspace::install_phase_caption(phase)
            ),
            None => message,
        };
        let bar = crate::ui::remote_workspace::status_card(cx)
            .occlude()
            .shadow_md()
            .child(
                crate::ui::remote_workspace::status_row()
                    .child(gpui_component::Icon::new(gpui_component::IconName::Globe))
                    .child(
                        crate::ui::remote_workspace::status_message(message)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground),
                    )
                    .when_some(action, |this, (label, action)| {
                        use gpui_component::Sizable as _;
                        use gpui_component::button::ButtonVariants as _;
                        this.child(
                            gpui_component::button::Button::new("remote-status-action")
                                .flex_shrink_0()
                                .label(label)
                                .primary()
                                .small()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.run_strip_action(action.clone(), window, cx);
                                })),
                        )
                    }),
            )
            .when_some(installing, |this, phase| {
                this.child(crate::ui::remote_workspace::install_progress_bar(phase, cx))
            });
        Some(
            div()
                .absolute()
                .top_2()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(bar)
                .into_any_element(),
        )
    }

    fn render_remote_input_notice(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.tabs.is_empty() {
            return None;
        }
        let notice = self.remote_status(cx)?.input_notice()?;
        // The pill only. `body_area` anchors it, together with whatever else
        // is floating down there — see `ui::notice`.
        Some(
            crate::ui::notice::pill(cx.theme().warning, cx)
                .child(notice)
                .into_any_element(),
        )
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ForwardRoute {
    pane_id: u64,
    workspace: Option<crate::terminal::PaneWorkspace>,
}

/// What came of asking the far side to put one forward up.
enum PlaceOutcome {
    Placed,
    /// The far side answered and the rule could not be started — a bind that
    /// collided, a port this process may not have. Another bind port might.
    Rejected(String),
    /// Nobody answered. Nothing was bound, and nothing about the rule is what
    /// went wrong.
    Unreachable(String),
}

/// Who a set of forwards belongs to on the far side.
///
/// A workspace's forwards outlive any one of its panes and are shared between
/// all of them, so "have we already offered to forward :3000" is a question
/// about the workspace — asking it per pane made switching tabs re-announce
/// every port the workspace had already forwarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ForwardOwnerKey {
    Pane(u64),
    Workspace(crate::core::session::WorkspaceId),
}

impl ForwardRoute {
    pub(crate) fn new(pane_id: u64, workspace: Option<crate::terminal::PaneWorkspace>) -> Self {
        Self { pane_id, workspace }
    }

    /// Which side of the daemon's own forward registry this route addresses —
    /// the same split `ForwardOwner` makes there.
    pub(crate) fn owner_key(&self) -> ForwardOwnerKey {
        match &self.workspace {
            Some(ws) => ForwardOwnerKey::Workspace(ws.workspace),
            None => ForwardOwnerKey::Pane(self.pane_id),
        }
    }

    fn workspace_op(
        &self,
        op: crate::daemon::protocol::WorkspaceOp,
    ) -> Option<crate::daemon::protocol::WorkspaceRequest> {
        crate::terminal::RemoteTerminal::workspace_request(
            self.workspace.as_ref()?,
            self.pane_id,
            op,
        )
    }

    /// The list a forward request answered with, or `None` when it did not
    /// answer at all.
    ///
    /// The two are not the same and the panel has to be able to tell them
    /// apart: an empty list is a pane with no forwards left, while a request
    /// that failed says nothing about what the far side still has. Reporting
    /// the second as the first is what blanked the panel whenever the daemon
    /// was briefly unreachable.
    fn forwards(
        reply: anyhow::Result<crate::daemon::protocol::DaemonMsg>,
    ) -> Option<Vec<crate::daemon::protocol::ManagedForward>> {
        match reply {
            Ok(crate::daemon::protocol::DaemonMsg::ForwardList(list)) => Some(list),
            Ok(other) => {
                log::warn!("unexpected reply to a workspace forward request: {other:?}");
                None
            }
            Err(e) => {
                log::warn!("a workspace forward request failed: {e}");
                None
            }
        }
    }

    pub(crate) fn list(&self) -> Vec<crate::daemon::protocol::ManagedForward> {
        let Some(req) = self.workspace_op(crate::daemon::protocol::WorkspaceOp::ListForwards)
        else {
            return crate::terminal::RemoteTerminal::list_forwards(self.pane_id);
        };
        Self::forwards(crate::terminal::RemoteTerminal::on_workspace(req)).unwrap_or_default()
    }

    pub(crate) fn add(
        &self,
        rule: crate::daemon::protocol::SshForwardRule,
    ) -> Option<Vec<crate::daemon::protocol::ManagedForward>> {
        let Some(req) = self
            .workspace_op(crate::daemon::protocol::WorkspaceOp::AddForward { rule: rule.clone() })
        else {
            return crate::terminal::RemoteTerminal::add_forward(self.pane_id, rule);
        };
        Self::forwards(crate::terminal::RemoteTerminal::on_workspace(req))
    }

    /// The local port that reaches `remote_host:remote_port` over this route,
    /// building the forward if there is not one yet.
    ///
    /// The far side keeps one automatic forward per endpoint and hands the
    /// same port back on the next ask, so callers may treat this as "what is
    /// the address here" rather than as an action with a cost — which is what
    /// lets the Ports list call it on a click and the watcher call it on a
    /// port it has only just noticed.
    pub(crate) fn ensure_loopback(
        &self,
        remote_host: &str,
        remote_port: u16,
    ) -> anyhow::Result<crate::daemon::protocol::LoopbackForward> {
        let Some(req) = self.workspace_op(crate::daemon::protocol::WorkspaceOp::EnsureLoopback {
            remote_host: remote_host.to_string(),
            remote_port,
        }) else {
            return crate::terminal::RemoteTerminal::ensure_loopback_forward(
                self.pane_id,
                remote_host,
                remote_port,
            );
        };
        match crate::terminal::RemoteTerminal::on_workspace(req)? {
            crate::daemon::protocol::DaemonMsg::LoopbackForward(f) => Ok(f),
            other => Err(anyhow::anyhow!(
                "unexpected reply to EnsureLoopback: {other:?}"
            )),
        }
    }

    pub(crate) fn remove(
        &self,
        forward_id: u64,
    ) -> Option<Vec<crate::daemon::protocol::ManagedForward>> {
        let Some(req) =
            self.workspace_op(crate::daemon::protocol::WorkspaceOp::RemoveForward { forward_id })
        else {
            return crate::terminal::RemoteTerminal::remove_forward(self.pane_id, forward_id);
        };
        Self::forwards(crate::terminal::RemoteTerminal::on_workspace(req))
    }
}

impl Render for Tty7App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.activity_clock.read(cx).begin_frame();
        self.render_sequence = self.render_sequence.wrapping_add(1);
        #[cfg(test)]
        render_probe::record();
        self.cancel_inactive_definition(window, cx);
        let prof = crate::ui::perf::enabled().then(std::time::Instant::now);
        // Registered during this draw, so the callback runs only after this
        // selection has painted. An intervening switch gets its own frame.
        // Read before the handover below: a commit made on this frame queues
        // its slow half for the frame after this one.
        if std::mem::take(&mut self.activate_tail_pending) {
            let generation = self.activate_tail_generation;
            let app = cx.entity().downgrade();
            window.on_next_frame(move |window, cx| {
                app.update(cx, |this, cx| {
                    if this.activate_tail_generation == generation {
                        this.activate_tail(window, cx, this.activate_refresh_roots);
                    }
                })
                .ok();
            });
        }
        // The handover owed to a click: this frame may still belong to the
        // sidebar alone, and the one after it is the terminal's.
        self.settle_terminal_activation(window, cx);
        // Non-sidebar paths can still assign `active` directly (new tab,
        // restore, close). Keep the terminal target aligned for those paths;
        // an explicit sidebar activation owns the one-frame gap instead.
        if self.terminal_activation_frames_left.is_none()
            && let Some(id) = self.tabs.get(self.active).map(|tab| tab.tree_id.get())
        {
            self.terminal_tab = Some(id);
        }
        // Every window's root is this view, so setting the rem here is what
        // makes `ui_font_size` reach the whole interface — the rem ladder
        // (`text_sm`, `text_xs`, `rems(..)`) resolves against it, and the
        // terminal grid, sized in absolute px from `font_size`, does not move.
        window.set_rem_size(px(cx.global::<Config>().ui_font_size));
        // Before anything asks where a tab is drawn: a tab that walked into a
        // pinned folder since the last frame is filed there on this one.
        self.settle_sidebar_groups(cx);
        self.declare_displayed_panes(cx);
        self.ensure_subagent_side_esc(window, cx);
        self.scm_sync_watchers(window, cx);
        // Keeps looking for new listening ports on the pane in front, panel
        // open or not — a port that appears while the panel is shut is exactly
        // the one worth forwarding unasked.
        self.sync_port_watch(window, cx);
        self.live_bounds = window.bounds();
        self.live_scale_factor = window.scale_factor();
        if cx.has_active_drag() {
            crate::ui::reorder::clear_pending(&self.reorder);
            crate::ui::pane_drag::clear_landing(&self.pane_drag);
        } else {
            crate::ui::window_drag::clear_preview_for_source(cx, self.workspace);
            // Taken first either way: this is what ends the drag, and the merge
            // below must not find the tab it just moved still in the air.
            let landed = crate::ui::reorder::take_landed(&self.reorder);
            let release = self.sidebar_release.take();
            let landing = crate::ui::pane_drag::take_landing(&self.pane_drag);
            let pending_merge = self.tab_merge.take();
            let pending_detach = self.pane_detach.take();
            if let Some(cross_drop) = self.cross_window_drop.take() {
                let source_app = cx.entity();
                let source_handle = window.window_handle();
                cx.defer(move |cx| {
                    crate::ui::window_drag::execute_cross_window_drop(
                        source_app,
                        source_handle,
                        cross_drop,
                        cx,
                    );
                });
            } else {
                if let Some((tab, zone)) = pending_merge {
                    self.merge_tab(tab, zone, window, cx);
                } else if let Some(order) = landed.order {
                    self.apply_tab_order(&order, cx);
                    // The card is drawn under the pointer; the row it becomes is
                    // already in its slot. Start the row from where the card was
                    // and let the rail's spring carry it home.
                    if let Some((tab, held)) = release {
                        let drawn = self.sidebar_row_motion.shifted(tab).unwrap_or(0.);
                        self.sidebar_row_motion.shift(tab, held - drawn);
                    }
                }
                if let Some((pane, at)) = pending_detach {
                    self.detach_pane(pane, at, window, cx);
                } else if let Some((from, zone)) = landing {
                    self.drop_pane(from, zone, window, cx);
                }
            }
        }
        // Windows has no closed-hand cursor and gpui answers `ClosedHand` with
        // the plain arrow there, which would drop the grip's pointing hand the
        // instant the drag it advertised began.
        let held = if cfg!(target_os = "windows") {
            gpui::CursorStyle::PointingHand
        } else {
            gpui::CursorStyle::ClosedHand
        };
        if (self.reorder.borrow().is_some() || self.pane_drag.borrow().is_some())
            && cx.active_drag_cursor_style() != Some(held)
        {
            cx.set_active_drag_cursor_style(held, window);
        }
        let top_bar = cx.global::<Config>().tab_bar_position == TabBarPosition::Top;
        let vertical = matches!(cx.global::<Config>().tab_bar_position, TabBarPosition::Left)
            && !self.tabs.is_empty();
        // Asked through the predicate the right panel sizes itself against —
        // two spellings of "is the rail up" is one more than the layout can
        // afford to have disagree.
        let rail = self.sidebar_open(cx);
        let cross_window_drag = if cx.has_active_drag() {
            self.update_cross_window_drag(window, cx)
        } else {
            false
        };
        // Both read before the strip and the sidebar are built: a tab held out
        // over the layout — or out of the window — suspends the reorder, which
        // is what those two ask what to draw, and a pane held over *them* is
        // measured against where they put their tabs last frame — which is what
        // they are about to blank and write again.
        let (tab_landing, detach_caret) = if cross_window_drag {
            crate::ui::reorder::suspend(&self.reorder, true);
            self.tab_merge.set(None);
            self.pane_detach.set(None);
            (None, None)
        } else {
            (self.tab_landing(window, cx), self.detach_caret(window, cx))
        };
        let cross_window_dock_overlay = self.render_cross_window_dock_overlay(window, cx);
        let local_chrome = self.local_window_chrome(cx);
        let strip = self.tab_strip(!vertical, window, cx);
        // `present`, not `open`: the panel keeps drawing its own chrome band
        // through its exit, so the terminal must not grow a second one until
        // the panel has actually let go of the space.
        let terminal_chrome = local_chrome
            && (self.todo_open
                || (!self.right_panel_present(cx) && self.document_dock_px(window, cx).is_none()));
        let local_leading_controls = (local_chrome && !rail).then(|| {
            let controls = self.collapsed_window_chrome(window, cx);
            title_bar_drag(
                div()
                    .id("local-leading-chrome")
                    .absolute()
                    .top(px(crate::ui::pane_header::INSET))
                    .left_0()
                    .w(px(crate::ui::tab_strip::collapsed_chrome_w()))
                    .flex()
                    .title_strip_row(px(TITLE_BAR_BORDER), cx.theme().transparent)
                    .pl(px(tile_trailing_inset()))
                    .child(controls),
                "local-leading-chrome",
                window,
                cx,
            )
            .into_any_element()
        });
        let sidebar_motion = self
            .sidebar_motion
            .filter(|_| self.sidebar_motion_enabled());
        let sidebar = self.sidebar_present(cx).then(|| {
            // Sample the width spring before anything in this frame reads the
            // rail's width, so its box and the terminal's budget agree.
            self.sidebar_width_tick(window);
            // Build the rail before reading its width: its first frame primes
            // the cell to the fitted ideal, and with motion off it also sets
            // new widths in place, so the wrapper has to read afterwards or it
            // paints the box one frame behind its own content.
            let content = self.tab_sidebar(window, cx);
            let full_w = self.sidebar_px(window, cx);
            // One number drives the width, the fade and the 6px slide, so
            // they cannot disagree about where the spring is this frame.
            // If the OS animation switch turns off mid-exit the filtered
            // motion is gone; fall back to the same open/closed answer
            // `sidebar_drawn_px` gives, so the surface cannot flash at full
            // width over a grid that has already taken the columns back.
            let visible = sidebar_motion
                .map(|motion| motion.visible())
                .unwrap_or(if self.sidebar_open(cx) { 1. } else { 0. });
            let drawn_w = full_w * visible;
            // The rail's content keeps its settled width; the wrapper takes
            // the spring's width and clips, so opening reveals it and closing
            // returns columns to the terminal without re-eliding every row.
            let panel = div().flex_none().h_full().w(px(full_w)).child(content);
            div()
                .flex_shrink_0()
                .h_full()
                // Relative, so the panel can slide the 6px the recent rows do
                // without borrowing width from the terminal beside it.
                .relative()
                .when(cfg!(test), |this| {
                    this.debug_selector(|| "tab-sidebar-surface".into())
                })
                .w(px(drawn_w))
                .opacity(visible)
                .left(px(-6. * (1. - visible)))
                // At rest there is nothing to clip, which keeps the resize
                // handle on the right edge whole; while the spring runs the
                // full-width rail is trimmed to the width it is giving back.
                .when(drawn_w < full_w - 0.5, |this| this.overflow_hidden())
                .child(panel)
                .into_any_element()
        });
        if sidebar.is_none() {
            // Nothing in the rail is painted, so nothing clears its pointer
            // state: a pointer left on the divider as the rail closes would
            // reopen it with the readout already showing, and a gesture
            // interrupted by the close would leave the rail resizing on plain
            // pointer motion with no button held.
            self.sidebar_width_hover.set(false);
            self.sidebar_dragging.set(false);
            self.sidebar_width_drag.set(None);
        }
        // Re-render while any aside spring runs: the widths the grid is handed
        // are read during render, so the terminal must see every frame of the
        // spring, not only the toggle's first frame.
        let aside_motion = self
            .right_panel_motion
            .filter(|_| self.aside_motion_enabled())
            .is_some();
        if sidebar_motion.is_some() || aside_motion {
            window.request_animation_frame();
        }
        let terminal_active = self.terminal_tab_index();
        let ssh_status = (!self.todo_open)
            .then(|| {
                self.tabs
                    .get(terminal_active)
                    .and_then(|t| t.pane.focused_or_first(window, cx))
                    .and_then(|leaf| self.render_ssh_status_strip(&leaf, cx))
            })
            .flatten();
        let active_pane = self
            .tabs
            .get(terminal_active)
            .and_then(|tab| tab.pane.focused_or_first(window, cx))
            .map(|leaf| leaf.entity_id().as_u64());
        #[cfg(target_os = "windows")]
        let (ask_center_overlay, ask_modal) =
            crate::ui::agent_ask_center::render(self, active_pane, window, cx);
        #[cfg(not(target_os = "windows"))]
        let ask_modal = false;
        #[cfg(not(target_os = "windows"))]
        let ask_center_overlay: Option<gpui::AnyElement> = None;
        let body: gpui::AnyElement = match self.tabs.get(terminal_active) {
            _ if self.todo_open && self.recent_open => {
                self.render_recent(window, cx).into_any_element()
            }
            _ if self.todo_open => self.render_todo(window, cx).into_any_element(),
            None => self.render_home(cx).into_any_element(),
            Some(tab) if tab.is_asleep() => {
                // All tabs can be asleep in a persisted tree. Keep the row
                // and its intact layout available to the same Wake action.
                let id = tab.tree_id.get();
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui_component::button::Button::new("wake-restored-tab")
                            .label(t(L10nKey::TabContextWake))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(index) = this.hibernate_menu_target(id, true) {
                                    this.activate(index, window, cx);
                                }
                            })),
                    )
                    .into_any_element()
            }
            Some(active_tab) => {
                // The zoom this tab is showing. After a click the window's
                // `maximized` already names the incoming tab's pane — the zoom
                // travelled with the click — so the frame the outgoing tab
                // still owns reads the zoom it parked instead.
                let shown_zoom = match self.terminal_activation_frames_left {
                    Some(_) => active_tab.zoomed.as_ref(),
                    None => self.maximized.as_ref(),
                };
                let maximized = shown_zoom.filter(|leaf| {
                    active_tab
                        .pane
                        .leaves()
                        .iter()
                        .any(|l| l.entity_id() == leaf.entity_id())
                });
                let leaves = active_tab.pane.leaves();
                let several = leaves.len() > 1;
                let lifted = crate::ui::pane_drag::lifted(&self.pane_drag);
                let current = maximized.map(|leaf| leaf.entity_id()).or_else(|| {
                    active_tab
                        .pane
                        .focused_leaf(window, cx)
                        .or_else(|| active_tab.focus_target())
                        .map(|slot| slot.entity_id())
                });
                // The drawn width, not the settled width: while the rail is
                // opening or closing the grid takes or gives columns on every
                // frame of the spring.
                let sidebar_w = self.sidebar_drawn_px(window, cx);
                let panel_w = self.right_panel_drawn_px(window, cx);
                let document_w = self.document_dock_px(window, cx).unwrap_or(0.);
                let viewport = window.viewport_size();
                let visible_tree = maximized.map(|leaf| Pane::leaf(PaneSlot::Ready(leaf.clone())));
                let render_tree = visible_tree.as_ref().unwrap_or(&active_tab.pane);
                let leading = if local_chrome && !rail {
                    crate::ui::tab_strip::collapsed_chrome_w()
                } else {
                    0.
                };
                let trailing = if local_chrome && panel_w == 0. && document_w == 0. {
                    crate::ui::tab_strip::trailing_chrome_w(
                        window.is_fullscreen(),
                        crate::ui::tab_strip::chrome_tiles(cx),
                    )
                } else {
                    0.
                };
                let left_inset = if top_bar || sidebar_w <= 0.5 {
                    crate::ui::pane_header::INSET
                } else {
                    (crate::ui::pane_header::INSET - sidebar_w).max(0.)
                };
                let top_inset = if top_bar {
                    0.
                } else {
                    crate::ui::pane_header::INSET
                };
                let title_h = if local_chrome { 0. } else { TITLE_BAR_HEIGHT };
                let available = (viewport.width.as_f32()
                    - sidebar_w
                    - panel_w
                    - document_w
                    - left_inset
                    - crate::ui::pane_header::INSET)
                    .max(0.);
                let tree_width = if local_chrome {
                    available.max(render_tree.minimum_width(leading, trailing))
                } else {
                    available
                };
                let scroll = window
                    .use_keyed_state("terminal-workspace-scroll", cx, |_, _| {
                        gpui::ScrollHandle::new()
                    })
                    .read(cx)
                    .clone();
                let scroll_x = if local_chrome {
                    scroll
                        .offset()
                        .x
                        .as_f32()
                        .clamp((available - tree_width).min(0.), 0.)
                } else {
                    0.
                };
                let area = crate::ui::pane::Rect {
                    x: sidebar_w + left_inset + scroll_x,
                    y: title_h + top_inset,
                    w: tree_width,
                    h: (viewport.height.as_f32()
                        - title_h
                        - top_inset
                        - crate::ui::pane_header::INSET)
                        .max(0.),
                };
                let patches = if local_chrome {
                    let width = crate::ui::tab_strip::trailing_chrome_w(
                        window.is_fullscreen(),
                        crate::ui::tab_strip::chrome_tiles(cx),
                    );
                    let mut patches = vec![Bounds {
                        origin: point(
                            viewport.width - px(width),
                            px(crate::ui::pane_header::INSET),
                        ),
                        size: size(px(width), px(TITLE_BAR_HEIGHT)),
                    }];
                    if !rail {
                        patches.push(Bounds {
                            origin: point(px(0.), px(crate::ui::pane_header::INSET)),
                            size: size(
                                px(crate::ui::tab_strip::collapsed_chrome_w()),
                                px(TITLE_BAR_HEIGHT),
                            ),
                        });
                    }
                    patches
                } else {
                    Vec::new()
                };
                let edges = local_chrome.then_some((leading, trailing));
                let rects: std::collections::HashMap<_, _> = render_tree
                    .pixel_rects(area, edges)
                    .into_iter()
                    .map(|(slot, rect)| (slot.entity_id(), rect))
                    .collect();
                let reservations: std::collections::HashMap<_, _> = rects
                    .iter()
                    .map(|(id, rect)| {
                        (
                            *id,
                            crate::ui::pane_header::Reservation::for_bounds(
                                Bounds {
                                    origin: point(px(rect.x), px(rect.y)),
                                    size: size(px(rect.w), px(rect.h)),
                                },
                                &patches,
                            ),
                        )
                    })
                    .collect();
                // Each pane's own strip, built from that pane's snapshot and
                // width. A split layout therefore draws one strip per pane,
                // and a pane without subagents gets its columns back.
                let subagent_sides =
                    self.build_subagent_sides(&render_tree.leaves(), &rects, window, cx);
                let headers = leaves
                    .iter()
                    .enumerate()
                    .map(|(index, slot)| {
                        (
                            slot.entity_id(),
                            self.render_pane_header(
                                slot,
                                index,
                                maximized.is_some_and(|leaf| leaf.entity_id() == slot.entity_id()),
                                maximized.is_none() && lifted.is_none(),
                                current == Some(slot.entity_id()),
                                several,
                                reservations
                                    .get(&slot.entity_id())
                                    .copied()
                                    .unwrap_or_default(),
                                window,
                                cx,
                            ),
                        )
                    })
                    .collect();
                let mut chrome = crate::ui::pane::PaneChrome {
                    dim_inactive: maximized.is_none()
                        && several
                        && cx.global::<Config>().dim_inactive_panes,
                    current,
                    reservations,
                    lifted,
                    inactive_fade: std::collections::HashMap::new(),
                    focus_ink: std::collections::HashMap::new(),
                    headers,
                    sides: subagent_sides,
                };

                // Each pane owns its outline. Handoffs only animate border ink
                // and the two panes' brightness, never terminal geometry.
                let focus_now = Instant::now();
                let motion_enabled = crate::ui::tab_strip::badge_motion_enabled();
                if several && maximized.is_none() && motion_enabled {
                    if let Some(current) = current {
                        let tab = active_tab.tree_id.get();
                        if self.pane_focus_motion.as_ref().is_none_or(|m| m.tab != tab) {
                            self.pane_focus_motion = Some(PaneFocusMotion::new(tab, current));
                        }
                        if self.pane_focus_motion.as_mut().unwrap().update(
                            current,
                            focus_now,
                            |pane| rects.contains_key(&pane),
                        ) {
                            window.request_animation_frame();
                        }
                    } else {
                        self.pane_focus_motion = None;
                    }
                } else {
                    self.pane_focus_motion = None;
                }
                for slot in &leaves {
                    let id = slot.entity_id();
                    let ink = self.pane_focus_motion.as_ref().map_or_else(
                        || crate::ui::pane_focus::FocusInk::settled(current == Some(id)),
                        |m| m.ink(id, focus_now),
                    );
                    chrome.inactive_fade.insert(
                        id,
                        if chrome.dim_inactive {
                            ink.inactive
                        } else {
                            0.
                        },
                    );
                    if several && maximized.is_none() {
                        chrome.focus_ink.insert(id, ink);
                    }
                }

                let content = match maximized {
                    Some(leaf) => crate::ui::pane::Pane::leaf(PaneSlot::Ready(leaf.clone()))
                        .render(&mut chrome, tree_width, edges, window, cx),
                    None => active_tab
                        .pane
                        .render(&mut chrome, tree_width, edges, window, cx),
                };
                let zoom_motion = self.zoom_motion.filter(|motion| {
                    if motion.tab != terminal_active {
                        return false;
                    }
                    let pane_exists = active_tab
                        .pane
                        .leaves()
                        .iter()
                        .any(|slot| slot.entity_id() == motion.pane);
                    pane_exists
                        && if motion.zooming_in {
                            maximized.is_some_and(|leaf| leaf.entity_id() == motion.pane)
                        } else {
                            maximized.is_none()
                                && active_tab
                                    .focus_target()
                                    .is_some_and(|slot| slot.entity_id() == motion.pane)
                        }
                });
                let content = div()
                    .relative()
                    .h_full()
                    .flex_none()
                    .when(local_chrome, |d| d.w(px(tree_width)))
                    .when(!local_chrome, |d| d.w_full())
                    .child(
                        gpui::canvas(
                            {
                                let area = self.pane_area.clone();
                                let pane_edges = self.pane_edges.clone();
                                let pane_viewport = self.pane_viewport.clone();
                                move |bounds: Bounds<Pixels>, _, _| {
                                    area.set(Some(bounds));
                                    pane_edges.set(edges);
                                    pane_viewport.set(Some(Bounds {
                                        origin: point(
                                            bounds.origin.x - px(scroll_x),
                                            bounds.origin.y,
                                        ),
                                        size: size(px(available), bounds.size.height),
                                    }));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(if let Some(motion) = zoom_motion {
                        div()
                            .size_full()
                            .child(content)
                            .with_animation(
                                ("pane-zoom-transition", motion.generation as usize),
                                crate::ui::motion::animation(std::time::Duration::from_millis(
                                    PANE_ZOOM_MOTION_MS,
                                ))
                                .with_easing(ease_out_quint()),
                                |content, delta| content.opacity(0.94 + 0.06 * delta),
                            )
                            .into_any_element()
                    } else {
                        content.into_any_element()
                    })
                    .when_some(self.pane_landing(window, cx), |d, el| d.child(el))
                    .when_some(tab_landing, |d, el| d.child(el));
                div()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .when(cfg!(test), |d| {
                        d.debug_selector(|| "terminal-workspace".into())
                    })
                    .relative()
                    .pt(px(top_inset))
                    .pb(px(crate::ui::pane_header::INSET))
                    .pl(px(left_inset))
                    .pr(px(crate::ui::pane_header::INSET))
                    .child(
                        // Paint only the frame, not underneath the transparent
                        // terminal: wallpaper/material must stay unobscured.
                        div()
                            .absolute()
                            .inset_0()
                            .when(top_inset > 0., |d| d.border_t(px(top_inset)))
                            .border_b(px(crate::ui::pane_header::INSET))
                            .when(left_inset > 0., |d| d.border_l(px(left_inset)))
                            .border_r(px(crate::ui::pane_header::INSET))
                            .border_color(crate::ui::pane_surface::workspace_color(cx)),
                    )
                    .child(
                        div()
                            .id("terminal-workspace-scroll")
                            .size_full()
                            .overflow_hidden()
                            .when(local_chrome, |d| {
                                d.overflow_x_scroll().track_scroll(&scroll)
                            })
                            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                            .child(content),
                    )
                    .child({
                        // Focus ring + outward glow, painted in workspace space
                        // so the glow can extend beyond the pane's clipped bounds.
                        let focus_rects = rects.clone();
                        let focus_inks = chrome.focus_ink.clone();
                        let pane_rad = crate::ui::pane_surface::radius(cx);
                        let accent_color = cx.theme().accent;
                        gpui::canvas(
                            |_, _, _| (),
                            move |_, _, window, _cx| {
                                for (id, ink) in &focus_inks {
                                    if ink.opacity <= 0. {
                                        continue;
                                    }
                                    if let Some(rect) = focus_rects.get(id) {
                                        let pane_bounds = gpui::Bounds {
                                            origin: gpui::point(px(rect.x), px(rect.y)),
                                            size: gpui::size(px(rect.w), px(rect.h)),
                                        };
                                        crate::ui::pane_surface::paint_focus_ring(
                                            pane_bounds,
                                            *ink,
                                            accent_color,
                                            pane_rad,
                                            window,
                                        );
                                    }
                                }
                            },
                        )
                        .absolute()
                        .inset_0()
                    })
                    .into_any_element()
            }
        };
        // Terminal content changes at once on a tab switch. The focus is
        // carried by the sidebar pill and the pane chrome, so fading the text
        // itself would only make two dense screens overlap in the eye.
        let body: gpui::AnyElement = body;

        let title_bar = if cfg!(target_os = "macos") {
            TitleBar::new()
                .h(px(TITLE_BAR_HEIGHT))
                .bg(if top_bar {
                    crate::ui::pane_surface::workspace_color(cx)
                } else {
                    cx.theme().transparent
                })
                .border_color(cx.theme().transparent)
                .child(strip)
                .into_any_element()
        } else {
            let controls = self.window_controls(window, cx);
            title_bar_drag(
                div()
                    .id("window-titlebar")
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .h(px(TITLE_BAR_HEIGHT))
                    .when(top_bar, |d| {
                        d.bg(crate::ui::pane_surface::workspace_color(cx))
                    })
                    .pl(px(TITLE_BAR_LEAD))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .child(strip),
                    )
                    .child(controls),
                "window-titlebar",
                window,
                cx,
            )
            .into_any_element()
        };
        let body_area = div()
            .flex_1()
            .relative()
            .overflow_hidden()
            .child(body)
            // The subagent run viewer floats over the workspace like the other
            // overlays; it never takes width from the terminal grid.
            .when_some(self.render_subagent_view(window, cx), |this, el| {
                this.child(el)
            })
            .when_some(self.render_remote_workspace_strip(cx), |this, el| {
                this.child(el)
            })
            // Both of these used to anchor themselves at `bottom_4` and centre
            // themselves, as siblings here — so a remote workspace whose ssh
            // link had also dropped drew them one on top of the other. One
            // anchor now, and it stacks. The ssh strip goes last because it is
            // the one carrying buttons.
            .when_some(
                crate::ui::notice::anchor(
                    [self.render_remote_input_notice(cx), ssh_status]
                        .into_iter()
                        .flatten()
                        .collect(),
                ),
                |this, el| this.child(el),
            );

        // One decision for the whole document surface. Docked, exactly one of
        // the two surfaces is drawn — a column has one child, and two `flex_1`
        // siblings would split it and fight — so `overlay_top` stops ordering a
        // pair and starts choosing between them. Filling, nothing changes: both
        // are rendered, ordered by `overlay_top`, and the front one wins on
        // paint order as it always has.
        let document_dock_px = (!self.todo_open)
            .then(|| self.document_dock_px(window, cx))
            .flatten();
        // Where the docked header sits. Everywhere but macOS the title bar
        // spans the workspace and leaves the strip above the column empty, so
        // the header goes up into it; on macOS the column already reaches the
        // top of the window and its own first row lands there.
        let document_chrome = if cfg!(target_os = "macos") || local_chrome {
            crate::ui::document_column::DocumentChrome::Dock
        } else {
            crate::ui::document_column::DocumentChrome::DockHoisted
        };
        let document_header = document_dock_px
            .is_some()
            .then(|| self.render_document_header(document_chrome, window, cx))
            .flatten();
        let (overlays, document_column) = match document_dock_px {
            _ if self.todo_open => (Vec::new(), None),
            Some(w) => (
                Vec::new(),
                self.render_document_column(w, document_chrome, window, cx),
            ),
            None => {
                let diff_overlay = self.render_diff_overlay(
                    crate::ui::document_column::DocumentChrome::Fill,
                    window,
                    cx,
                );
                let code_overlay = self.render_code_overlay(
                    crate::ui::document_column::DocumentChrome::Fill,
                    window,
                    cx,
                );
                let mut pair = vec![
                    (OverlayTop::Diff, diff_overlay),
                    (OverlayTop::Code, code_overlay),
                ];
                if self
                    .tabs
                    .get(self.active)
                    .is_some_and(|t| t.overlay_top == OverlayTop::Diff)
                {
                    pair.reverse();
                }
                (
                    pair.into_iter()
                        .filter_map(|(_, el)| el)
                        .collect::<Vec<gpui::AnyElement>>(),
                    None,
                )
            }
        };
        let document_px = document_column
            .as_ref()
            .map_or(0., |_| document_dock_px.unwrap_or_default());

        let right_panel = (!self.todo_open)
            .then(|| self.render_right_panel(window, cx))
            .flatten();
        // A docked document takes the same fork the right panel does: on
        // Windows and Linux the window controls live at the right end of the
        // title bar, so the bar has to span the workspace rather than sit
        // inside the terminal column with a column drawn to the right of it.
        let panel_below_title_bar = (right_panel.is_some() || document_column.is_some())
            && !cfg!(target_os = "macos")
            && !local_chrome;
        let (column_title_bar, spanning_title_bar) = if local_chrome {
            (None, None)
        } else if panel_below_title_bar {
            (None, Some(title_bar))
        } else {
            (Some(title_bar), None)
        };
        let (column_overlays, hoisted_overlays) = if panel_below_title_bar {
            (Vec::new(), overlays)
        } else {
            (overlays, Vec::new())
        };
        let panel_px = self.right_panel_drawn_px(window, cx);
        let terminal_column = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
            .when_some(column_title_bar, |this, bar| this.child(bar))
            .child(body_area)
            .children(column_overlays)
            .when(terminal_chrome, |d| {
                d.child(self.local_chrome_band(window, cx))
            });
        let panel_row = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_row()
            .child(terminal_column)
            .when_some(document_column, |this, column| this.child(column))
            .when_some(right_panel, |this, panel| this.child(panel));
        let main_layout = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_row()
            .when_some(sidebar, |this, sidebar| this.child(sidebar))
            .child(match spanning_title_bar {
                Some(bar) => div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .relative()
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            // Keep the spanning title strip free of divider lines;
                            // pane surfaces own their visual boundaries.
                            .when(!top_bar && panel_px > 0., |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .right_0()
                                        .w(px(panel_px))
                                        .bg(crate::ui::theme::workspace_surface_color(cx)),
                                )
                            })
                            .when(!top_bar && document_px > 0., |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .right(px(panel_px))
                                        .w(px(document_px))
                                        .bg(crate::ui::theme::workspace_surface_color(cx)),
                                )
                            })
                            .child(bar)
                            // The document's header, in the strip the spanning
                            // title bar leaves empty above its column. Drawn
                            // after the bar so it sits over the tab strip's
                            // slack — and stopping short of the trailing
                            // chrome, which is only in the way when the detail
                            // panel is closed and this column is the one at the
                            // window's right edge.
                            .when_some(document_header, |this, header| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .h(px(TITLE_BAR_HEIGHT))
                                        .right(px(panel_px))
                                        .w(px(document_px))
                                        .when(panel_px <= 0., |d| {
                                            d.pr(px(crate::ui::tab_strip::trailing_chrome_w(
                                                window.is_fullscreen(),
                                                crate::ui::tab_strip::chrome_tiles(cx),
                                            )))
                                        })
                                        .child(header),
                                )
                            }),
                    )
                    .child(panel_row)
                    .children(hoisted_overlays.into_iter().map(|overlay| {
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .bottom_0()
                            .right(px(panel_px))
                            .child(overlay)
                    }))
                    .into_any_element(),
                None => panel_row.into_any_element(),
            })
            .into_any_element();

        let window_bg = crate::ui::theme::workspace_background(cx);
        let bg_image = window_background_image_layer(cx);
        let settings_bg = crate::ui::theme::overlay_background(cx);

        let settings_overlay =
            (self.settings.is_some() && self.settings_window.is_none()).then(|| {
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    // Opaque on purpose: the settings panel must never let the
                    // workspace translucency (window opacity / backdrop material)
                    // show through, even at window edges during a resize. The
                    // preset's gradient fill is preserved, just with alpha 1;
                    // `render_settings` repaints the theme image over it.
                    .bg(settings_bg)
                    .child(self.render_settings(window, cx))
            });

        let worktree_prompt = self.render_worktree_prompt_overlay(cx);
        let ssh_prompt = self.render_ssh_prompt_overlay(window, cx);
        let block_preview = ask_modal
            || settings_overlay.is_some()
            || worktree_prompt.is_some()
            || ssh_prompt.is_some()
            || self.pane_picker.is_some()
            || self.sidebar_usage.open
            || self.palette.is_some();
        let sidebar_preview = self.render_sidebar_preview(block_preview, window, cx);
        let preview_layer = self.sidebar_preview.active().then(|| {
            self.sidebar_preview.begin_layout();
            self.sidebar_preview.window_layer(sidebar_preview)
        });
        let root =
            div()
                .id("tty7-root")
                .size_full()
                .flex()
                .flex_col()
                .bg(window_bg)
                .text_color(cx.theme().foreground)
                .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
                .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
                .on_action(
                    cx.listener(|this, _: &CloseWindow, window, cx| this.close_window(window, cx)),
                )
                .on_action(cx.listener(|this, _: &CloseActiveTab, window, cx| {
                    if !this.editor_close_active_if_focused(window, cx) {
                        this.close_pane(window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                    this.split(Axis::Horizontal, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                    this.split(Axis::Vertical, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusNextPane, window, cx| {
                    this.cycle_pane(true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPrevPane, window, cx| {
                    this.cycle_pane(false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneLeft, window, cx| {
                    this.focus_pane_dir(Dir::Left, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneRight, window, cx| {
                    this.focus_pane_dir(Dir::Right, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneUp, window, cx| {
                    this.focus_pane_dir(Dir::Up, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPaneDown, window, cx| {
                    this.focus_pane_dir(Dir::Down, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ResizePaneLeft, window, cx| {
                    this.resize_pane(Dir::Left, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ResizePaneRight, window, cx| {
                    this.resize_pane(Dir::Right, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ResizePaneUp, window, cx| {
                    this.resize_pane(Dir::Up, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ResizePaneDown, window, cx| {
                    this.resize_pane(Dir::Down, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SwapPaneNext, window, cx| {
                    this.swap_pane(true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SwapPanePrev, window, cx| {
                    this.swap_pane(false, window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(true, window, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &PrevTab, window, cx| this.cycle_tab(false, window, cx)),
                )
                .on_action(cx.listener(|this, _: &SelectNextTab, window, cx| {
                    this.cycle_tab(true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SelectPrevTab, window, cx| {
                    this.cycle_tab(false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab1, window, cx| {
                    this.activate_visual(0, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab2, window, cx| {
                    this.activate_visual(1, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab3, window, cx| {
                    this.activate_visual(2, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab4, window, cx| {
                    this.activate_visual(3, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab5, window, cx| {
                    this.activate_visual(4, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab6, window, cx| {
                    this.activate_visual(5, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab7, window, cx| {
                    this.activate_visual(6, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab8, window, cx| {
                    this.activate_visual(7, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ActivateTab9, window, cx| {
                    this.activate_visual(8, window, cx)
                }))
                .on_action(cx.listener(|this, _: &IncreaseFontSize, _window, cx| {
                    this.change_font_size(FONT_SIZE_STEP, cx)
                }))
                .on_action(cx.listener(|this, _: &DecreaseFontSize, _window, cx| {
                    this.change_font_size(-FONT_SIZE_STEP, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &ResetFontSize, _window, cx| this.reset_font_size(cx)),
                )
                .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                    this.toggle_palette(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                    this.reopen_closed_tab(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleMaximizePane, window, cx| {
                    this.toggle_maximize(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleFullscreen, window, cx| {
                    this.toggle_fullscreen(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleTabSidebar, _window, cx| {
                    this.toggle_tab_sidebar(cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleLeftPanel, window, cx| {
                    this.toggle_left_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleRightPanel, _window, cx| {
                    this.toggle_right_panel(cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleSubagentSide, window, cx| {
                    this.toggle_focused_subagent_side(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowRightPanelInfo, _window, cx| {
                    this.set_right_panel_tab(crate::core::config::RightPanelTab::Info, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowRightPanelChanges, _window, cx| {
                    this.set_right_panel_tab(crate::core::config::RightPanelTab::Scm, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowRightPanelFiles, _window, cx| {
                    this.set_right_panel_tab(crate::core::config::RightPanelTab::Files, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowRightPanelGitHub, _window, cx| {
                    this.set_right_panel_tab(crate::core::config::RightPanelTab::GitHub, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &ScmToggleGraph, _window, cx| this.scm_toggle_graph(cx)),
                )
                .on_action(cx.listener(|this, _: &ToggleDiffViewMode, _window, cx| {
                    this.toggle_diff_view_mode(cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleDocumentFill, _window, cx| {
                    this.toggle_document_fill(cx)
                }))
                .on_action(cx.listener(|this, _: &DocumentWidthThird, _window, cx| {
                    this.set_document_ratio(crate::core::config::DOCUMENT_RATIO_THIRD, cx)
                }))
                .on_action(cx.listener(|this, _: &DocumentWidthHalf, _window, cx| {
                    this.set_document_ratio(crate::core::config::DOCUMENT_RATIO_HALF, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &DocumentWidthTwoThirds, _window, cx| {
                        this.set_document_ratio(crate::core::config::DOCUMENT_RATIO_TWO_THIRDS, cx)
                    }),
                )
                .on_action(cx.listener(|this, _: &ToggleDocumentPreview, _window, cx| {
                    this.toggle_document_preview(cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleDocumentWrap, window, cx| {
                    this.toggle_document_wrap(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmCommit, window, cx| {
                    this.run_scm_action(ScmIntent::Commit, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmCommitAmend, window, cx| {
                    this.run_scm_action(ScmIntent::CommitAmend, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmStageAll, window, cx| {
                    this.run_scm_action(ScmIntent::StageAll, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmUnstageAll, window, cx| {
                    this.run_scm_action(ScmIntent::UnstageAll, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmDiscardAll, window, cx| {
                    this.run_scm_action(ScmIntent::DiscardAll, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmRefresh, window, cx| {
                    this.run_scm_action(ScmIntent::Refresh, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmSync, window, cx| {
                    this.run_scm_action(ScmIntent::Sync, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmPush, window, cx| {
                    this.run_scm_action(ScmIntent::Push, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmPull, window, cx| {
                    this.run_scm_action(ScmIntent::Pull, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmFetch, window, cx| {
                    this.run_scm_action(ScmIntent::Fetch, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmCheckoutBranch, window, cx| {
                    this.run_scm_action(ScmIntent::CheckoutBranch, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ScmCreateBranch, window, cx| {
                    this.run_scm_action(ScmIntent::CreateBranch, window, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                    this.toggle_settings(window, cx)
                }))
                .on_action(cx.listener(|this, _: &RestartDaemon, window, cx| {
                    this.restart_window_daemon(window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &ToggleSftp, window, cx| this.toggle_sftp(window, cx)),
                )
                .on_action(cx.listener(|this, _: &ShowSshForwards, window, cx| {
                    this.show_ssh_forwards(window, cx)
                }))
                .on_action(cx.listener(|this, _: &ToggleCodePanel, window, cx| {
                    this.toggle_code_panel(window, cx)
                }))
                .on_action(cx.listener(|this, _: &EditorSave, window, cx| {
                    if !this.editor_has_focus(window, cx) {
                        cx.propagate();
                        return;
                    }
                    this.editor_save_active(window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &Quit, window, cx| this.quit_stop_sessions(window, cx)),
                )
                .on_action(cx.listener(|this, _: &OpenSshProfiles, window, cx| {
                    this.open_settings_section(SettingsSection::Ssh, window, cx)
                }))
                .on_action(cx.listener(|this, _: &RestartSshSession, window, cx| {
                    this.restart_ssh_session(window, cx)
                }))
                .on_action(cx.listener(|this, _: &RenameTab, window, cx| {
                    this.start_rename(this.active, window, cx)
                }))
                .on_action(cx.listener(|this, _: &NewWorktreeTab, window, cx| {
                    this.new_worktree_tab(this.active, window, cx)
                }))
                .on_action(cx.listener(|this, _: &CloseOtherTabs, window, cx| {
                    this.close_other_tabs(this.active, window, cx)
                }))
                .on_action(cx.listener(|this, _: &CloseTabsToTheRight, window, cx| {
                    this.close_tabs_right_of(this.active, window, cx)
                }))
                .on_action(cx.listener(|this, _: &CopyWorkingDirectory, window, cx| {
                    this.copy_active_cwd(window, cx)
                }))
                .on_action(cx.listener(|this, _: &MarkTabUnread, _window, cx| {
                    this.mark_tab_unread(this.active, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &FocusNextAgentNeedingAttention, window, cx| {
                        this.focus_next_agent_needing_attention(window, cx);
                    }),
                )
                .on_action(cx.listener(|this, _: &HibernateTab, window, cx| {
                    this.hibernate_tab(this.active, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ForkAgentSession, window, cx| {
                    this.fork_active_pane_session(ForkPlacement::NewTab, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ForkAgentSessionRight, window, cx| {
                    this.fork_focused_pane_session(Axis::Horizontal, false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ForkAgentSessionLeft, window, cx| {
                    this.fork_focused_pane_session(Axis::Horizontal, true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ForkAgentSessionDown, window, cx| {
                    this.fork_focused_pane_session(Axis::Vertical, false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ForkAgentSessionUp, window, cx| {
                    this.fork_focused_pane_session(Axis::Vertical, true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &CopyAgentSessionId, window, cx| {
                    this.copy_agent_session_id(this.active, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowKeyboardShortcuts, window, cx| {
                    this.open_settings_section(SettingsSection::Keybindings, window, cx)
                }))
                .on_action(cx.listener(|this, _: &About, window, cx| {
                    this.open_settings_section(SettingsSection::About, window, cx)
                }))
                .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                    this.check_for_updates_now(window, cx)
                }))
                .on_action(cx.listener(|_, _: &HideApp, _window, cx| cx.hide()))
                .on_action(cx.listener(|_, _: &HideOthers, _window, cx| cx.hide_other_apps()))
                .on_action(cx.listener(|_, _: &ShowAll, _window, cx| cx.unhide_other_apps()))
                .on_action(
                    cx.listener(|_, _: &MinimizeWindow, window, _cx| window.minimize_window()),
                )
                .on_action(cx.listener(|_, _: &ZoomWindow, window, _cx| window.zoom_window()))
                .on_action(
                    cx.listener(|_, _: &OpenDocumentation, _window, cx| cx.open_url(DOCS_URL)),
                )
                .on_action(cx.listener(|_, _: &OpenDiscord, _window, cx| cx.open_url(DISCORD_URL)))
                .on_action(cx.listener(|_, _: &ReportIssue, _window, cx| cx.open_url(ISSUES_URL)))
                .children(bg_image)
                .child(main_layout)
                .child(self.sidebar_preview.window_exit_listener())
                .children(preview_layer)
                .when_some(ask_center_overlay, |this, overlay| this.child(overlay))
                // Opt-in (`TTY7_INPUT_LOG=1`): paints nothing and owns no
                // hitbox, but listens at the window level for every press,
                // drag, release and wheel. Its lines are the baseline the
                // per-pane lines are read against, so a gesture no pane
                // answered shows up as "window saw it, no pane did".
                .when(crate::terminal::input_log::enabled(), |this| {
                    this.child(crate::terminal::input_log::window_probe())
                })
                .children(local_leading_controls)
                // The palette that was just closed, still fading out. Under
                // every other overlay on purpose: a command run from the
                // palette can open a panel, and that panel must land above
                // this ghost rather than beneath it.
                .when_some(self.palette_exit.clone(), |this, ghost| this.child(ghost))
                // Window-level because the strip lives in the title bar and the
                // sidebar down the side: the caret between two tabs is in
                // neither of the boxes the rest of the drag feedback is drawn
                // in.
                .when_some(detach_caret, |this, caret| this.child(caret))
                .when_some(cross_window_dock_overlay, |this, overlay| {
                    this.child(overlay)
                })
                .when_some(settings_overlay, |this, overlay| this.child(overlay))
                // Window-level, like the switcher and the palette: the prompt
                // blocks the whole app, so its scrim has to reach the title bar
                // and the side panels too. Parented to `body_area` it was
                // clipped to the terminal area, which read as "only the
                // terminal is busy".
                .children(worktree_prompt)
                // Same reason, and the ssh prompt has more claim to it than any
                // of them: nothing in the window can proceed until the password
                // is answered, so the scrim has to cover the whole window and
                // not stop at the terminal area.
                .children(ssh_prompt)
                .children(self.render_pane_picker(window, cx))
                .children(self.render_usage_popover(window, cx))
                .children(self.render_model_menu(window, cx))
                .children(self.render_think_menu(window, cx))
                .when_some(self.palette.clone(), |this, palette| this.child(palette))
                .children(gpui_component::Root::render_notification_layer(window, cx))
                .children(self.render_theme_reveal());

        if let Some(start) = prof {
            crate::ui::perf::record("window", start.elapsed());
        }
        root
    }
}

/// The old workspace colour, strong enough to tint what is still outside the
/// reveal circle but light enough to leave the new UI legible during it.
fn theme_reveal_veil(cx: &App) -> Hsla {
    let color = match crate::ui::theme::workspace_background(cx).as_solid() {
        Some(color) => color,
        None => cx.theme().background,
    };
    color.opacity(0.58)
}

impl Tty7App {
    fn render_sidebar_preview(
        &self,
        blocked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let preview = &self.sidebar_preview;
        if blocked
            || !self.sidebar_open(cx)
            || !window.is_window_active()
            || (cfg!(all(windows, not(test))) && !window.is_window_hovered())
            || window.last_input_was_keyboard()
            || cx.has_active_drag()
            || self.sidebar_dragging.get()
        {
            preview.cancel();
            return None;
        }
        if !preview.active() {
            return None;
        }
        let viewport = window.viewport_size();
        let sidebar_edge = px(self.sidebar_drawn_px(window, cx));
        if !crate::ui::sidebar_preview::fits_viewport(viewport, sidebar_edge) {
            preview.cancel();
            return None;
        }
        preview.retain_tabs(|id| self.tabs.iter().any(|tab| tab.tree_id.get() == id));
        let now = std::time::Instant::now();
        preview.settle(now);
        if let Some((tab, anchor)) = preview.take_ready(window.mouse_position()) {
            if let Some(content) = self.preview_content(tab, window, cx) {
                preview.open(tab, anchor, content, viewport, sidebar_edge, now);
            } else {
                preview.cancel();
            }
        }
        // The card is deliberately a live snapshot, not a one-second-old
        // tooltip. Agent status, metadata and the log mtime all advance
        // independently while the pointer remains over the row.
        if let Some(tab) = preview.displayed_tab() {
            if let Some(content) = self.preview_content(tab, window, cx) {
                preview.refresh_content(tab, content);
            } else {
                preview.cancel();
            }
        }
        if preview.travelling(now) {
            window.request_animation_frame();
        }
        preview.render(now, viewport, sidebar_edge, &self.activity_clock, cx)
    }

    /// What the summary card says about `tab`.
    ///
    /// Keeps every field anchored to the same leaf so title, agent identity,
    /// workspace context and session metadata never cross a split. A tab that
    /// is still connecting has no leaf to inspect and opens nothing.
    fn preview_content(
        &self,
        tab_id: tty7_core::core::machine::TabId,
        window: &Window,
        cx: &App,
    ) -> Option<crate::ui::sidebar_preview::CardContent> {
        use crate::core::cli_agent::AgentStatus;
        use crate::daemon::protocol::RemoteKind;
        use crate::ui::sidebar_preview::{CardContent, State};

        let index = self
            .tabs
            .iter()
            .position(|tab| tab.tree_id.get() == tab_id)?;
        let tab = &self.tabs[index];
        let view = tab.title_leaf(Some(window), cx)?;
        let (label, home) = tab.label_view_for_leaf(Some(&view), cx);
        let view_data = view.read(cx);
        let icon_agent = view_data.agent();
        let session_agent = view_data.status_agent();
        let session = view_data.agent_session();
        let answer = session.as_ref().and_then(|session| {
            let id = session.session_id.as_deref()?;
            crate::ui::recent_sessions::last_reply_preview(session_agent?, id)
        });
        let state = match session.as_ref().map(|session| session.status) {
            Some(AgentStatus::Working) => State::Working,
            Some(AgentStatus::Waiting) => State::Waiting,
            Some(AgentStatus::Done) => State::Done,
            Some(AgentStatus::Error) => State::Error,
            _ => State::Quiet,
        };
        let remote_ctx = view_data.remote_context();
        let ssh_target = remote_ctx
            .as_ref()
            .filter(|r| matches!(r.kind, RemoteKind::Ssh | RemoteKind::NativeSsh))
            .map(|r| r.target.as_str())
            .filter(|target| !target.trim().is_empty());
        let raw_cwd = label
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty());
        let abbrev_cwd = raw_cwd
            .map(|cwd| crate::ui::tab_strip::abbreviate_home(cwd, home.as_deref()).into_owned());
        let full_cwd = match (ssh_target, abbrev_cwd.as_deref()) {
            (Some(host), Some(path)) => Some(gpui::SharedString::from(format!("{host}:{path}"))),
            (Some(host), None) => Some(gpui::SharedString::from(host.to_owned())),
            (None, Some(path)) => Some(gpui::SharedString::from(path.to_owned())),
            (None, None) => None,
        };
        let dir_leaf = raw_cwd.and_then(|cwd| {
            cwd.split(['/', '\\'])
                .filter(|part| !part.is_empty())
                .next_back()
        });
        let branch = view_data
            .git_status(cx)
            .map(|git| git.branch)
            .filter(|branch| !branch.trim().is_empty());
        let location = match (ssh_target.or(dir_leaf), branch.as_deref()) {
            (Some(place), Some(branch)) => {
                Some(gpui::SharedString::from(format!("{place} · {branch}")))
            }
            (Some(place), None) => Some(gpui::SharedString::from(place.to_owned())),
            (None, Some(branch)) => Some(gpui::SharedString::from(branch.to_owned())),
            (None, None) => None,
        };
        Some(CardContent {
            title: crate::ui::tab_strip::full_label_of(&label, index, home.as_deref()).into(),
            agent: session_agent.or(icon_agent),
            remote: remote_ctx.is_some(),
            location,
            cwd: full_cwd,
            panes: label.panes,
            model: session
                .as_ref()
                .and_then(|session| session.model.clone())
                .map(gpui::SharedString::from),
            provider: session
                .as_ref()
                .and_then(|session| session.provider.clone())
                .map(gpui::SharedString::from),
            thinking_level: session
                .as_ref()
                .and_then(|session| session.thinking_level.clone())
                .map(gpui::SharedString::from),
            turns: session
                .as_ref()
                .map(|session| session.turns)
                .filter(|&turns| turns > 0),
            since_ms: session.as_ref().and_then(|session| session.since_ms),
            message: session
                .as_ref()
                .and_then(|session| session.message.clone())
                .map(gpui::SharedString::from),
            answer: answer.as_ref().map(|reply| reply.text.clone().into()),
            reply_at_secs: answer.and_then(|reply| reply.at_unix_secs),
            state,
        })
    }

    fn render_theme_reveal(&self) -> Option<impl IntoElement> {
        let motion = self.theme_reveal.clone()?;
        let animate_progress = motion.progress.clone();
        Some(
            div()
                .absolute()
                .size_full()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let full = motion_radius(motion.origin, bounds);
                            let radius = px(full.as_f32() * (0.08 + 0.92 * motion.progress.get()));
                            let mut path = PathBuilder::fill();
                            path.move_to(bounds.origin);
                            path.line_to(point(bounds.right(), bounds.top()));
                            path.line_to(bounds.bottom_right());
                            path.line_to(point(bounds.left(), bounds.bottom()));
                            path.close();
                            path.move_to(point(motion.origin.x + radius, motion.origin.y));
                            path.arc_to(
                                point(radius, radius),
                                px(0.),
                                true,
                                true,
                                point(motion.origin.x - radius, motion.origin.y),
                            );
                            path.arc_to(
                                point(radius, radius),
                                px(0.),
                                true,
                                true,
                                point(motion.origin.x + radius, motion.origin.y),
                            );
                            path.close();
                            if let Ok(path) = path
                                .with_style(gpui::PathStyle::Fill(
                                    gpui::FillOptions::default().with_fill_rule(FillRule::EvenOdd),
                                ))
                                .build()
                            {
                                window.paint_path(path, motion.veil);
                            }
                        },
                    )
                    .size_full(),
                )
                .with_animation(
                    ("theme-reveal", motion.generation),
                    crate::ui::motion::animation(std::time::Duration::from_millis(THEME_REVEAL_MS))
                        .with_easing(ease_out_quint()),
                    move |element, delta| {
                        animate_progress.set(delta);
                        element
                    },
                ),
        )
    }
}

/// One curve for the whole window: the faint inner edge of the circle is
/// allowed to overshoot the viewport, as in the browser demo.
fn motion_radius(origin: gpui::Point<Pixels>, bounds: Bounds<Pixels>) -> Pixels {
    let dx = (origin.x - bounds.origin.x).as_f32().max(0.);
    let dy = (origin.y - bounds.origin.y).as_f32().max(0.);
    let right = (bounds.right() - origin.x).as_f32().max(0.);
    let bottom = (bounds.bottom() - origin.y).as_f32().max(0.);
    px(dx.max(right).hypot(dy.max(bottom)) + 8.)
}

/// Whether 继续 on a Recent row goes to a tab that already holds the
/// conversation. Work still in flight — running, or stopped on a question — is
/// on screen and must be looked at rather than resumed a second time; a
/// conversation that ended (even one that is still attached to a tab) starts a
/// fresh turn in a new tab, which is what "continue" means after `Done`.
pub(crate) fn continue_jumps(status: crate::core::cli_agent::AgentStatus) -> bool {
    matches!(
        status,
        crate::core::cli_agent::AgentStatus::Working | crate::core::cli_agent::AgentStatus::Waiting
    )
}

/// The tab after (or before) `active` in `order`, wrapping round. `None`
/// when there is nowhere else to go; a tab missing from `order` starts from
/// its end, so the step still lands on a tab the user can see.
fn step_in_order(order: &[usize], active: usize, forward: bool) -> Option<usize> {
    let n = order.len();
    if n < 2 {
        return None;
    }
    let pos = order.iter().position(|&i| i == active);
    let next = match (pos, forward) {
        (Some(p), true) => (p + 1) % n,
        (Some(p), false) => (p + n - 1) % n,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    Some(order[next]).filter(|&i| i != active)
}

fn tab_to_session(tab: &Tab, cx: &App) -> SessionTab {
    SessionTab {
        name: tab.name.clone(),
        pane: match tab.asleep_layout() {
            Some(layout) => layout.clone(),
            None => pane_to_session(&tab.pane, cx),
        },
        group: tab.group.get(),
        last_auto: tab.auto_group.borrow().clone(),
        tree_id: None,
        hibernated: false,
        asleep_view: None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ManagedPiLaunch {
    cli: std::path::PathBuf,
    args: Vec<String>,
}

impl ManagedPiLaunch {
    fn bundled(args: Vec<String>, window: &mut Window, cx: &mut App) -> Option<Self> {
        match crate::core::cli_install::bundled_cli() {
            Some(cli) => Some(Self { cli, args }),
            None => {
                window.push_notification(t(L10nKey::ModelCliMissing), cx);
                None
            }
        }
    }

    /// A program on the user's PATH (the Inbox's Claude hand-off) rather than
    /// the bundled CLI's `pi` subcommand. A bare name is what tells
    /// [`Self::command`] the two apart.
    fn external(program: &str, args: Vec<String>) -> Self {
        Self {
            cli: std::path::PathBuf::from(program),
            args,
        }
    }

    fn command(&self, shell: Option<&str>, local: bool) -> Result<String, L10nKey> {
        if !local {
            return Err(L10nKey::ModelRouteUnmanaged);
        }
        let program = self.cli.to_str().ok_or(L10nKey::ModelCliUnsafeArgument)?;
        let bundled = self.cli.components().count() > 1;
        let args = bundled
            .then(|| "pi".to_owned())
            .into_iter()
            .chain(self.args.iter().cloned())
            .collect::<Vec<_>>();
        crate::core::shell_quote::executable_command(program, &args, shell).map_err(|error| {
            match error {
                crate::core::shell_quote::CommandError::UnsupportedShell => {
                    L10nKey::ModelCliUnsupportedShell
                }
                crate::core::shell_quote::CommandError::UnsafeArgument => {
                    L10nKey::ModelCliUnsafeArgument
                }
            }
        })
    }

    fn for_pane(&self, view: &TerminalView) -> Result<String, L10nKey> {
        let shell = view.shell_spec();
        self.command(
            shell.as_ref().map(|shell| shell.program.as_str()),
            view.host_id().is_local()
                && view.workspace().is_none()
                && view.remote_context().is_none()
                && view.ssh_spec().is_none(),
        )
    }

    fn run(&self, view: &Entity<TerminalView>, window: &mut Window, cx: &mut App) {
        let command = self.for_pane(view.read(cx));
        match command {
            Ok(command) => view.read(cx).run_command_line(&command),
            Err(key) => window.push_notification(t(key), cx),
        }
    }
}

// Pin the otherwise implicit default when spawning managed Pi. The daemon
// does not return its resolved shell for a default-shell spawn, so there would
// otherwise be no actual dialect to use safely when the pane lands.
fn managed_pi_default_shell(cx: &App) -> ShellSpec {
    if let Some(shell) = &cx.global::<Config>().shell {
        ShellSpec {
            program: shell.program.clone(),
            args: shell.args.clone(),
            args_are_tty7_defaults: false,
        }
    } else {
        ShellSpec {
            program: crate::core::shells::login_shell(),
            args: Vec::new(),
            args_are_tty7_defaults: true,
        }
    }
}

/// Resume a captured agent conversation. Pi resumes as plain `pi --session
/// <id>`: the installed tty7 Pi extension is what keeps the pane's model and
/// provider controls live, so restore does not route it through the managed
/// launcher.
fn agent_resume_command(
    agent: &Option<crate::core::cli_agent::CLIAgent>,
    session_id: Option<&str>,
    launch_argv: Option<&[String]>,
    cx: &mut App,
) -> Option<String> {
    if !cx.global::<Config>().restore_agent_sessions {
        return None;
    }
    let agent = agent.as_ref()?;
    let Some(session_id) = session_id else {
        log::info!(
            "{}'s pane had no captured session id; it comes back as a plain shell",
            agent.display_name()
        );
        return None;
    };
    agent.resume_command(session_id, launch_argv)
}

#[cfg(test)]
mod managed_pi_launch_tests {
    use super::ManagedPiLaunch;

    #[gpui::test]
    fn recent_spawn_context_keeps_the_conversation_cwd_and_inherits_the_active_group(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::group_key::GroupId;
        let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 2);
        let elsewhere = std::path::PathBuf::from("/history/checkout");
        app.update_in(&mut vcx, |app, _, _cx| {
            let pinned = GroupId::new();
            app.tabs[0].group.set(Some(pinned));
            for index in 0..2 {
                app.active = index;
                // The tab the resumed shell is filed beside decides the group;
                // the workspace it was held in decides the cwd. A conversation
                // from another checkout still opens in that checkout.
                let (cwd, group, auto) = app.recent_spawn_context(elsewhere.clone());
                assert_eq!(cwd, elsewhere);
                assert_eq!(group, (index == 0).then_some(pinned));
                assert!(auto.is_none());
            }
        });
    }

    #[gpui::test]
    fn recent_spawn_context_handles_ungrouped_and_missing_active_tabs(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
        let conversation = std::path::PathBuf::from("/scratch/demo");
        app.update_in(&mut vcx, |app, _, _cx| {
            let (cwd, group, auto) = app.recent_spawn_context(conversation.clone());
            assert_eq!(cwd, conversation);
            // A tab in no group hands its child none either.
            assert!(group.is_none());
            assert!(auto.is_none());
            // With no tab to file beside, the conversation still opens where it
            // was held; only the group is dropped.
            app.active = app.tabs.len();
            let (cwd, group, auto) = app.recent_spawn_context(conversation.clone());
            assert_eq!(cwd, conversation);
            assert!(group.is_none() && auto.is_none());
        });
    }

    #[gpui::test]
    fn managed_pi_command_waits_for_its_pending_slot_and_rejects_unknown_shell_once(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{Pane, PaneSlot, Tab};
        use crate::ui::pending_pane::{PendingPane, PendingSpawn};
        use gpui::AppContext as _;
        let (app, mut vcx, mut unrelated_stream) = super::test_window::harness_with_pane(cx);
        let (pending, view, mut target_stream) = app.update_in(&mut vcx, |app, window, cx| {
            let pending = cx.new(|cx| {
                PendingPane::new(
                    "fixture",
                    PendingSpawn {
                        workspace: None,
                        working_directory: None,
                        restore_pane: None,
                        shell: None,
                        agent: None,
                        agent_session_id: None,
                        agent_launch_argv: None,
                        owner: None,
                        font_size: 14.,
                    },
                    cx,
                )
            });
            let slot = PaneSlot::Connecting(pending.clone());
            app.tabs.push(Tab::new(Pane::leaf(slot.clone())));
            let launch = ManagedPiLaunch {
                cli: "C:/fixture app/tty7.exe".into(),
                args: vec![],
            };
            app.run_when_pane_lands(&slot, launch.clone(), window, cx);
            assert!(app.tabs[1].pane.terminals().is_empty(), "still connecting");
            assert_eq!(
                app.pending_pane_commands.get(&pending.entity_id()),
                Some(&launch)
            );
            let (view, stream) = crate::terminal::view::quiet_test_pane(99, window, cx);
            (pending, view, stream)
        });
        // The user switches back before shell arrival. The production landing
        // tail receives the slot identity, never the current tab/focus.
        app.update_in(&mut vcx, |app, window, cx| {
            app.active = 0;
            app.focus_active(window, cx);
            app.complete_pane_landing(pending.entity_id(), view.clone(), false, window, cx);
            assert_eq!(
                app.tabs[1].pane.terminals()[0].entity_id(),
                view.entity_id()
            );
            assert!(app.pending_pane_commands.is_empty());
            // Duplicate completion/retry cannot resend or touch the active pane.
            app.complete_pane_landing(pending.entity_id(), view.clone(), false, window, cx);
            assert_eq!(app.active, 0);
            // A completion for a closed slot consumes its launch without
            // redirecting it to a replacement or the currently focused pane.
            app.pending_pane_commands.insert(
                pending.entity_id(),
                ManagedPiLaunch {
                    cli: "C:/closed slot/tty7.exe".into(),
                    args: vec![],
                },
            );
            app.complete_pane_landing(pending.entity_id(), view.clone(), false, window, cx);
            assert!(app.pending_pane_commands.is_empty());
        });
        fn inputs(stream: &mut crate::daemon::transport::Stream) -> Vec<Vec<u8>> {
            stream
                .set_read_timeout(Some(std::time::Duration::from_millis(300)))
                .unwrap();
            let mut inputs = Vec::new();
            loop {
                match crate::daemon::protocol::ClientMsg::read(stream) {
                    Ok(crate::daemon::protocol::ClientMsg::Input(bytes)) => inputs.push(bytes),
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                        ) =>
                    {
                        break;
                    }
                    Err(error) => panic!("fixture transport: {error}"),
                }
            }
            inputs
        }
        assert!(
            inputs(&mut target_stream).is_empty(),
            "a pane with no known shell must not get a guessed command"
        );
        assert!(
            inputs(&mut unrelated_stream).is_empty(),
            "focused unrelated pane gets no command"
        );
    }

    #[test]
    fn all_managed_entries_use_the_same_explicit_cli_and_actual_shell() {
        use crate::core::cli_agent::CLIAgent;
        use crate::ui::recent_sessions::{RecentConversation, resume_arguments};
        let row = RecentConversation {
            agent: CLIAgent::Pi,
            session_id: "recent-id".into(),
            title: "Ignored prompt; $(bad)".into(),
            preview: None,
            kind: None,
            cwd: Some(std::path::PathBuf::from("/workspace")),
            updated_at: 0,
        };
        for args in [Vec::new(), resume_arguments(&row).unwrap()] {
            let launch = ManagedPiLaunch {
                cli: "C:/App O'Brien/tty7.exe".into(),
                args,
            };
            for shell in ["pwsh", "powershell.exe", "cmd.exe", "bash", "zsh", "fish"] {
                let command = launch.command(Some(shell), true).unwrap();
                assert!(command.contains("C:/App O"), "{command}");
                assert!(!command.starts_with("tty7"));
                assert!(!command.contains("Ignored prompt"));
                assert!(
                    launch.command(Some(shell), false).is_err(),
                    "remote/WSL rejected"
                );
            }
            assert!(launch.command(None, true).is_err());
            assert!(launch.command(Some("wsl.exe"), true).is_err());
        }
    }
}

fn pane_to_session(pane: &Pane, cx: &App) -> SessionPane {
    match pane {
        Pane::Leaf(PaneSlot::Connecting(pending)) => {
            let spawn = &pending.read(cx).spawn;
            SessionPane::Leaf {
                cwd: spawn.working_directory.clone(),
                pane_id: spawn.restore_pane,
                shell: spawn.shell.clone(),
                ssh_spec: None,
                agent: spawn.agent,
                agent_session_id: spawn.agent_session_id.clone(),
                agent_launch_argv: spawn.agent_launch_argv.clone(),
            }
        }
        Pane::Leaf(PaneSlot::Ready(view)) => {
            let view = view.read(cx);
            SessionPane::Leaf {
                cwd: view.spawnable_cwd(),
                pane_id: Some(view.pane_id),
                // `None` for a pane this window attached to rather than
                // spawned: it never knew what was on the other end. The tree
                // does — the daemon records it — and that is what a restore
                // reads, so the gap here costs nothing it can see.
                shell: view.shell_spec(),
                ssh_spec: view.ssh_spec(),
                agent: view.agent(),
                agent_session_id: view.agent_session().and_then(|s| s.session_id),
                agent_launch_argv: view.agent_session().and_then(|s| s.launch_argv),
            }
        }
        Pane::Split {
            axis, a, b, ratio, ..
        } => SessionPane::Split {
            axis: match axis {
                Axis::Horizontal => SessionAxis::Horizontal,
                Axis::Vertical => SessionAxis::Vertical,
            },
            ratio: ratio.get(),
            a: Box::new(pane_to_session(a, cx)),
            b: Box::new(pane_to_session(b, cx)),
        },
        Pane::Empty => SessionPane::Leaf {
            cwd: None,
            pane_id: None,
            shell: None,
            ssh_spec: None,
            agent: None,
            agent_session_id: None,
            agent_launch_argv: None,
        },
    }
}

/// The daemon's account of which panes are alive, or `None` when it could not
/// be asked at all.
///
/// The distinction is the point: a pane absent from a *successful* listing is
/// genuinely gone and may be respawned, while a failed `List` says nothing
/// about any pane. Flattening the failure into an empty map made one transient
/// RPC error read as "every pane is dead", and the restore then spawned fresh
/// shells over all of them — the same destruction-by-inference this file's
/// restore path is built to avoid.
pub(crate) fn alive_panes_on(
    route: &crate::terminal::PaneRoute,
) -> Option<std::collections::HashMap<u64, Option<String>>> {
    if !matches!(route, crate::terminal::PaneRoute::Local) {
        return Some(std::collections::HashMap::new());
    }
    match crate::terminal::RemoteTerminal::try_list_panes_on(route) {
        Ok(list) => Some(
            list.into_iter()
                .filter(|p| p.alive)
                .map(|p| (p.pane_id, p.owner))
                .collect(),
        ),
        Err(e) => {
            log::warn!("could not list panes ({e}); leaving each attach to decide");
            None
        }
    }
}

/// Whether this window may stand on `id` — as the pane it attaches to, or as
/// the dead predecessor whose screen a fresh pane opens showing.
///
/// Liveness deliberately does not come into it, and that is the whole point.
/// A pane missing from the listing is usually one whose daemon has just
/// restarted, which is exactly when its stored screen is worth asking for.
/// Ruling the id out there threw away the only thing that could ask: the
/// window spawned a pane that had never heard of a predecessor, so no attach
/// was tried, no restore was requested, and the screen the daemon still had on
/// disk was swept a tick later, unread.
///
/// There used to be a second predicate here that also required the id to be
/// listed, and the attach site consulted it. Nothing does now: the attach is
/// simply tried, and a pane that really is gone fails it and falls through to
/// the fresh spawn — the same outcome the listing was consulted to predict,
/// reached by asking the daemon instead of guessing ahead of it.
///
/// Ownership does come into it. Another workspace's pane is not this window's
/// to attach to, and its screen is not this window's to show.
fn pane_free_for(
    alive: Option<&std::collections::HashMap<u64, Option<String>>>,
    id: u64,
    owner: crate::core::session::WorkspaceId,
) -> bool {
    let Some(alive) = alive else {
        // No listing to consult. Attaching is the safe guess in both
        // directions: if the daemon is really unreachable the attach fails and
        // the pane falls to the fresh-spawn path anyway, while spawning fresh
        // on a hunch destroys a session that was merely hard to reach.
        return true;
    };
    match alive.get(&id) {
        None => true,
        Some(None) => true,
        Some(Some(recorded)) => {
            // Only a workspace id is a claim. Anything else is a client
            // stamping its own name — `tty7` before this release wrote a
            // literal "tty7-cli" — and refusing on it strands every pane the
            // CLI ever made, respawning over a live shell the tree just told
            // us belongs here.
            let Ok(recorded) = recorded.parse::<crate::core::session::WorkspaceId>() else {
                return true;
            };
            let ours = recorded == owner;
            if !ours {
                log::warn!(
                    "restore: pane {id} is owned by workspace {recorded}, not {owner}; \
                     spawning fresh instead of attaching to it"
                );
            }
            ours
        }
    }
}

fn tabs_from_session(
    workspace: Option<&crate::terminal::PaneWorkspace>,
    owner: WorkspaceId,
    session: Option<Session>,
    font_size: f32,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> (Vec<Tab>, usize, usize) {
    let Some(session) = session.filter(|s| !s.tabs.is_empty()) else {
        return (Vec::new(), 0, 0);
    };
    let alive = alive_panes_on(&crate::terminal::PaneRoute::for_workspace(workspace));
    let mut tabs: Vec<Tab> = Vec::with_capacity(session.tabs.len());
    let mut dropped = 0usize;
    let mut active = 0;
    let home = crate::ui::path_display::home_for_host(
        cx,
        workspace.map_or(HostId::LOCAL, |w| w.target.host_id()),
    );
    for (index, st) in session.tabs.iter().enumerate() {
        if index <= session.active {
            active = tabs.len();
        }
        // Even the saved active tab needs its entire sleeping layout. The
        // ordinary restore below may collapse a split when one leaf fails.
        if st.hibernated {
            tabs.push(asleep_tab(st, home.clone()));
            continue;
        }
        let Some(pane) = session_to_pane(
            workspace,
            owner,
            &st.pane,
            alive.as_ref(),
            font_size,
            window,
            cx,
        ) else {
            // The layout coming back is the product's headline claim, so a tab
            // that quietly does not is worth a sentence rather than a log line.
            log::error!("dropping a restored tab: no pane in it could be started");
            dropped += 1;
            continue;
        };
        tabs.push(Tab {
            pane,
            born: next_tab_born(),
            name: st.name.clone(),
            last_focused: None,
            zoomed: None,
            diff_overlay: None,
            code: None,
            overlay_top: OverlayTop::default(),
            document_layout: None,
            group: std::cell::Cell::new(st.group),
            // The hint the tree kept: the tab is drawn in its auto group from
            // the first frame, not parked in Ungrouped until its probe lands.
            auto_group: std::cell::RefCell::new(st.last_auto.clone()),
            folder_watch: std::cell::Cell::new(crate::core::group_key::EntryWatch::baseline()),
            subagent_view: None,
            subagent_of: None,
            tree_id: std::cell::Cell::new(
                st.tree_id
                    .unwrap_or_else(tty7_core::core::machine::TabId::new),
            ),
            focus_origin: Default::default(),
            asleep: None,
        });
    }
    let mut active = active.min(tabs.len().saturating_sub(1));
    if tabs.get(active).is_some_and(Tab::is_asleep)
        && let Some(neighbor) = (0..tabs.len())
            .filter(|&i| !tabs[i].is_asleep())
            .min_by_key(|&i| i.abs_diff(active))
    {
        active = neighbor;
    }
    (tabs, active, dropped)
}

/// A failed leaf keeps its slot number. No one-sided split is ever published.
fn stage_wake(
    layout: &SessionPane,
    candidates: &mut Vec<Option<PaneSlot>>,
    mut dial: impl FnMut(&SessionPane, Option<&PaneSlot>) -> Option<PaneSlot>,
) -> Option<Pane> {
    fn walk(
        layout: &SessionPane,
        leaf: &mut impl FnMut(&SessionPane) -> Option<Pane>,
    ) -> Option<Pane> {
        match layout {
            SessionPane::Leaf { .. } => leaf(layout),
            SessionPane::Split { axis, ratio, a, b } => {
                let (a, b) = (walk(a, leaf), walk(b, leaf));
                Some(Pane::split_node(
                    match axis {
                        SessionAxis::Vertical => Axis::Vertical,
                        SessionAxis::Horizontal => Axis::Horizontal,
                    },
                    *ratio,
                    a?,
                    b?,
                ))
            }
        }
    }
    let mut index = 0;
    walk(layout, &mut |leaf| {
        if candidates.len() == index {
            candidates.push(None);
        }
        let entry = &mut candidates[index];
        index += 1;
        *entry = dial(leaf, entry.as_ref());
        entry
            .as_ref()
            .filter(|slot| matches!(slot, PaneSlot::Ready(_)))
            .cloned()
            .map(Pane::leaf)
    })
}

fn fill_sleep_shells(layout: &mut SessionPane, records: &[tty7_core::core::machine::PaneRecord]) {
    match layout {
        SessionPane::Leaf {
            pane_id: Some(id),
            shell,
            ..
        } if shell.is_none() => {
            *shell = records
                .iter()
                .find(|r| r.id == *id)
                .and_then(|r| r.shell.clone());
        }
        SessionPane::Split { a, b, .. } => {
            fill_sleep_shells(a, records);
            fill_sleep_shells(b, records);
        }
        _ => (),
    }
}

/// A tab restored asleep: its place, its name and its group, and nothing
/// running behind them.
fn asleep_tab(st: &SessionTab, home: Option<std::path::PathBuf>) -> Tab {
    let mut tab = Tab::new(Pane::Empty);
    tab.name = st.name.clone();
    tab.group.set(st.group);
    *tab.auto_group.borrow_mut() = st.last_auto.clone();
    if let Some(id) = st.tree_id {
        tab.tree_id.set(id);
    }
    tab.asleep = Some(Asleep {
        candidates: Vec::new(),
        layout: st.pane.clone(),
        view: st
            .asleep_view
            .clone()
            .unwrap_or_else(|| view_of_layout(tab.tree_id.get(), &st.pane)),
        home,
    });
    tab
}

/// What to call a sleeping tab when the tree had nothing better to say: the
/// first directory in its layout, and the agent in it if there was one.
fn view_of_layout(
    id: tty7_core::core::machine::TabId,
    layout: &SessionPane,
) -> tty7_core::core::tab_view::TabView {
    fn leaves<'a>(pane: &'a SessionPane, out: &mut Vec<&'a SessionPane>) {
        match pane {
            SessionPane::Leaf { .. } => out.push(pane),
            SessionPane::Split { a, b, .. } => {
                leaves(a, out);
                leaves(b, out);
            }
        }
    }
    let mut all = Vec::new();
    leaves(layout, &mut all);
    let cwd = all.iter().find_map(|leaf| match leaf {
        SessionPane::Leaf { cwd, .. } => cwd.as_ref().map(|p| p.display().to_string()),
        SessionPane::Split { .. } => None,
    });
    let agent = all.iter().find_map(|leaf| match leaf {
        SessionPane::Leaf { agent, .. } => *agent,
        SessionPane::Split { .. } => None,
    });
    tty7_core::core::tab_view::TabView {
        id,
        name: None,
        title: String::new(),
        osc_title: None,
        task_title: None,
        cwd,
        agent,
        status: None,
        live: false,
        panes: all.len(),
    }
}

/// A sleeping layout as a wake should read it: a native SSH pane dials its
/// host again rather than standing on its old id. That id belongs to a pane
/// whose connection is gone, and the restore reading it would put a local
/// shell in its place.
fn redial_native_ssh(layout: &SessionPane) -> SessionPane {
    match layout {
        SessionPane::Leaf {
            ssh_spec: Some(_), ..
        } => {
            let mut leaf = layout.clone();
            if let SessionPane::Leaf { pane_id, .. } = &mut leaf {
                *pane_id = None;
            }
            leaf
        }
        SessionPane::Leaf { .. } => layout.clone(),
        SessionPane::Split { axis, ratio, a, b } => SessionPane::Split {
            axis: *axis,
            ratio: *ratio,
            a: Box::new(redial_native_ssh(a)),
            b: Box::new(redial_native_ssh(b)),
        },
    }
}

fn leaf_shares_the_window_daemon(window_is_remote: bool, leaf_is_native_ssh: bool) -> bool {
    !(window_is_remote && leaf_is_native_ssh)
}

/// A name the user gave this pane outlives the window that typed it, keyed by
/// its machine and daemon pane id. Only a pane that actually came back under
/// that id takes it; a fresh spawn may be issued an id a closed pane once had,
/// so it clears the name instead of inheriting it.
fn restore_pane_title(
    cx: &mut Context<Tty7App>,
    owner: WorkspaceId,
    terminal: &Entity<TerminalView>,
) {
    let (host, pane, restored) = {
        let view = terminal.read(cx);
        (view.host_id(), view.pane_id, view.restored())
    };
    if restored {
        if let Some(title) = crate::core::session::WorkspaceStore::pane_title(cx, owner, host, pane)
        {
            terminal.update(cx, |view, cx| view.set_custom_title(Some(title), cx));
        }
    } else if crate::core::session::WorkspaceStore::pane_title(cx, owner, host, pane).is_some() {
        crate::core::session::WorkspaceStore::remember_pane_title(cx, owner, host, pane, None);
    }
}

/// A pane that could not come back under its old id is a new process with a
/// new pane id. The user's name follows the pane, not the id, so it is moved
/// to the id the view now has.
fn carry_pane_title(
    cx: &mut Context<Tty7App>,
    owner: WorkspaceId,
    old_pane: u64,
    terminal: &Entity<TerminalView>,
) {
    let host = terminal.read(cx).host_id();
    let Some(title) = crate::core::session::WorkspaceStore::pane_title(cx, owner, host, old_pane)
    else {
        return;
    };
    let new_pane = terminal.read(cx).pane_id;
    if new_pane == old_pane {
        return;
    }
    terminal.update(cx, |view, cx| {
        view.set_custom_title(Some(title.clone()), cx)
    });
    crate::core::session::WorkspaceStore::remember_pane_title(cx, owner, host, old_pane, None);
    crate::core::session::WorkspaceStore::remember_pane_title(
        cx,
        owner,
        host,
        new_pane,
        Some(title),
    );
}

fn session_to_pane(
    workspace: Option<&crate::terminal::PaneWorkspace>,
    owner: WorkspaceId,
    sp: &SessionPane,
    alive: Option<&std::collections::HashMap<u64, Option<String>>>,
    font_size: f32,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> Option<Pane> {
    match sp {
        SessionPane::Leaf {
            cwd,
            pane_id,
            shell,
            ssh_spec,
            agent,
            agent_session_id,
            agent_launch_argv,
        } => {
            let same_daemon =
                leaf_shares_the_window_daemon(workspace.is_some(), ssh_spec.is_some());
            let restore = match workspace.is_some() {
                true => (*pane_id).filter(|_| same_daemon),
                // Not `pane_attachable`: a dead pane's id is what the restore
                // is keyed on, so it has to survive being dead. The attach is
                // still attempted first and still gives way to a fresh spawn.
                false => (*pane_id).filter(|id| same_daemon && pane_free_for(alive, *id, owner)),
            };
            if restore.is_none() {
                if let Some(spec) = ssh_spec.clone() {
                    let resolved = crate::ui::ssh_connect::resolve_persisted_ssh_spec(spec, cx);
                    match new_terminal_native(font_size, cwd.clone(), resolved, window, cx) {
                        Ok(view) => {
                            restore_pane_title(cx, owner, &view);
                            if let Some(old) = *pane_id {
                                carry_pane_title(cx, owner, old, &view);
                            }
                            return Some(Pane::leaf(PaneSlot::Ready(view)));
                        }
                        Err(e) => log::error!("restoring native SSH pane failed: {e}"),
                    }
                }
            }
            let shell = shell.clone().or_else(|| {
                (*agent == Some(crate::core::cli_agent::CLIAgent::Pi) && workspace.is_none())
                    .then(|| managed_pi_default_shell(cx))
            });
            let view = match new_terminal(
                workspace.cloned(),
                Some(owner),
                font_size,
                cwd.clone(),
                restore,
                shell,
                window,
                cx,
            ) {
                Ok(view) => view,
                Err(e) => {
                    log::error!("restoring pane failed: {e}");
                    return None;
                }
            };
            if let PaneSlot::Ready(terminal) = &view {
                restore_pane_title(cx, owner, terminal);
            }
            match &view {
                PaneSlot::Ready(terminal) if !terminal.read(cx).restored() => {
                    if let Some(cmd) = agent_resume_command(
                        agent,
                        agent_session_id.as_deref(),
                        agent_launch_argv.as_deref(),
                        cx,
                    ) {
                        terminal.read(cx).run_command_line(&cmd);
                    }
                }
                PaneSlot::Ready(_) => {}
                PaneSlot::Connecting(pending) => {
                    pending.update(cx, |pending, _| {
                        pending.spawn.agent = *agent;
                        pending.spawn.agent_session_id = agent_session_id.clone();
                        pending.spawn.agent_launch_argv = agent_launch_argv.clone();
                    });
                }
            }
            Some(Pane::leaf(view))
        }
        SessionPane::Split { axis, ratio, a, b } => {
            let axis = match axis {
                SessionAxis::Horizontal => Axis::Horizontal,
                SessionAxis::Vertical => Axis::Vertical,
            };
            match (
                session_to_pane(workspace, owner, a, alive, font_size, window, cx),
                session_to_pane(workspace, owner, b, alive, font_size, window, cx),
            ) {
                (Some(a), Some(b)) => Some(Pane::split_node(axis, *ratio, a, b)),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            }
        }
    }
}

pub(crate) fn new_terminal(
    workspace: Option<crate::terminal::PaneWorkspace>,
    owner: Option<WorkspaceId>,
    font_size: f32,
    working_directory: Option<std::path::PathBuf>,
    restore_pane: Option<u64>,
    shell: Option<ShellSpec>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> anyhow::Result<PaneSlot> {
    if matches!(
        crate::terminal::PaneRoute::for_workspace(workspace.as_ref()),
        crate::terminal::PaneRoute::Local
    ) {
        let parts = TerminalView::spawn_shell_terminal_in(
            workspace,
            working_directory,
            restore_pane,
            shell,
            owner,
        )?;
        return Ok(PaneSlot::Ready(build_terminal_view(
            parts, font_size, window, cx,
        )));
    }

    let spawn = crate::ui::pending_pane::PendingSpawn {
        workspace,
        working_directory,
        restore_pane,
        shell,
        agent: None,
        agent_session_id: None,
        agent_launch_argv: None,
        owner,
        font_size,
    };
    // The same leak the reconnect banner had: this name is read out as
    // "Connecting to {machine}…" and "Could not reach {machine}", and a
    // `Profile` target spells itself as its config UUID (#485). The pane's own
    // notifications already resolve it through the live config.
    let machine = spawn
        .workspace
        .as_ref()
        .map(|w| crate::ui::remote_connect::target_label(cx, &w.target))
        .unwrap_or_else(|| t(L10nKey::AppLocalServerName).to_string());
    let pending = cx.new(|cx| crate::ui::pending_pane::PendingPane::new(machine, spawn, cx));
    cx.subscribe_in(
        &pending,
        window,
        |_app, pending, _: &crate::ui::pending_pane::RetryRequested, window, cx| {
            start_pane_spawn(pending.clone(), window, cx);
        },
    )
    .detach();
    let handle = pending.read(cx).focus_handle.clone();
    watch_pane_focus(&handle, pending.entity_id(), window, cx);
    start_pane_spawn(pending.clone(), window, cx);
    Ok(PaneSlot::Connecting(pending))
}

#[cfg(test)]
#[derive(Default)]
struct HeldPaneSpawns(Vec<Entity<crate::ui::pending_pane::PendingPane>>);
#[cfg(test)]
impl gpui::Global for HeldPaneSpawns {}

fn start_pane_spawn(
    pending: Entity<crate::ui::pending_pane::PendingPane>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) {
    #[cfg(test)]
    if cx.has_global::<HeldPaneSpawns>() {
        cx.global_mut::<HeldPaneSpawns>().0.push(pending);
        return;
    }
    let spawn = pending.read(cx).spawn.clone();
    let slot_id = pending.entity_id();
    let font_size = spawn.font_size;
    cx.spawn_in(window, async move |this, cx| {
        let parts = cx
            .background_executor()
            .spawn(async move {
                TerminalView::spawn_shell_terminal_in(
                    spawn.workspace.clone(),
                    spawn.working_directory.clone(),
                    spawn.restore_pane,
                    spawn.shell.clone(),
                    spawn.owner,
                )
                .map_err(|e| format!("{e:#}"))
            })
            .await;
        let _ = this.update_in(cx, |app, window, cx| {
            app.land_pane(slot_id, &pending, parts, font_size, window, cx);
        });
    })
    .detach();
}

fn build_terminal_view(
    parts: crate::terminal::view::ShellParts,
    font_size: f32,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> Entity<TerminalView> {
    let view = cx.new(|cx| {
        let mut view = TerminalView::from_shell_parts(parts, window, cx);
        view.font_size = px(font_size);
        view
    });
    cx.subscribe_in(&view, window, |app, view, _: &ChildExited, window, cx| {
        app.on_child_exited(view.clone(), window, cx);
    })
    .detach();
    cx.subscribe_in(
        &view,
        window,
        |app, _view, _: &crate::terminal::view::AgentSessionChanged, _window, cx| {
            app.save_session(cx);
            app.invalidate_recent_sessions(cx);
            cx.notify();
        },
    )
    .detach();
    cx.subscribe_in(
        &view,
        window,
        |app, _view, _: &crate::terminal::view::EffectiveCwdChanged, _window, cx| {
            app.refresh_recent_sessions(cx);
        },
    )
    .detach();
    cx.subscribe_in(
        &view,
        window,
        |app, view, _: &crate::terminal::view::AuthPromptReady, window, cx| {
            app.on_auth_prompt_ready(view.clone(), window, cx);
        },
    )
    .detach();
    watch_subagent_updates(&view, window, cx);
    watch_open_file_requests(&view, window, cx);
    let handle = view.read(cx).focus_handle.clone();
    watch_pane_focus(&handle, view.entity_id(), window, cx);
    view
}

fn kill_pane_off_thread(route: crate::terminal::PaneRoute, pane_id: u64, cx: &mut App) {
    cx.background_executor()
        .spawn(async move { crate::terminal::RemoteTerminal::kill_pane_on(&route, pane_id) })
        .detach();
}

/// Routes the file links clicked in a pane to whatever the app opens files
/// with. Every pane needs this, however it was spawned — a link in an SSH pane
/// is the same click as a link in a local one.
fn watch_subagent_updates(
    view: &Entity<TerminalView>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) {
    let weak_app = cx.weak_entity();
    // The emitting view is taken from the handler parameter, never captured
    // from outside: a strong `Entity` held by a callback that is itself stored
    // on that entity is a reference cycle, and the terminal (and its polling
    // task) would never be dropped.
    let source = view.downgrade();
    cx.subscribe_in(
        view,
        window,
        move |app, view, _: &crate::terminal::view::SubagentsChanged, window, cx| {
            app.refresh_subagents(&view, cx);
            // `SubagentsChanged` is emitted from the terminal's frame prep,
            // inside render. Spawning a PTY there would re-enter drawing, so
            // let the frame finish before opening child terminals.
            let source = source.clone();
            let weak_app = weak_app.clone();
            window.defer(cx, move |window, cx| {
                let Some(app) = weak_app.upgrade() else {
                    return;
                };
                let Some(source) = source.upgrade() else {
                    return;
                };
                app.update(cx, |app, cx| {
                    app.auto_open_subagent_terminals(&source, window, cx);
                });
            });
            cx.notify();
        },
    )
    .detach();
}

fn watch_open_file_requests(
    view: &Entity<TerminalView>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) {
    cx.subscribe_in(
        view,
        window,
        |app, _view, ev: &crate::terminal::view::OpenFileRequested, window, cx| {
            app.open_linked_file(&ev.path, ev.line, ev.column, ev.is_dir, window, cx);
        },
    )
    .detach();
}

/// Record `leaf` as the pane the tab holding it comes back to.
///
/// Which tab that is gets asked of the layout rather than assumed to be the
/// active one: a pane dragged into another tab takes focus with it, and it is
/// the tab holding it now whose memory the arrival should change. A leaf no
/// tab holds — one that has just closed, or arrived after its slot went away —
/// is recorded nowhere.
fn remember_leaf_in(tabs: &mut [Tab], leaf: gpui::EntityId) {
    let held = tabs
        .iter_mut()
        .find(|tab| tab.pane.leaves().iter().any(|l| l.entity_id() == leaf));
    if let Some(tab) = held {
        tab.last_focused = Some(leaf);
    }
}

/// Put `new` where the slot `old` named stood, carrying that tab's focus
/// memory across with it.
///
/// The memory has to move because the id it holds does not survive the swap.
/// Focus arriving in a pane that is still coming up is recorded against the
/// *pending* slot — that is why connecting slots are watched at all — and that
/// slot's id dies the moment the pane lands. Left behind, the memory names an
/// entity no tab holds, `focus_target` falls through `leaf_matching_or_first`,
/// and the tab comes back to its first leaf: #843 again, one landing later.
///
/// Nothing else writes the answer down in that case. `land_pane` re-focuses
/// the pane it built only when the pending slot still held focus, and with
/// focus off the panes the switch-away sample has nothing to read either.
fn replace_leaf_in(tabs: &mut [Tab], old: gpui::EntityId, new: PaneSlot) {
    for tab in tabs.iter_mut() {
        if tab.pane.replace_leaf(old, new.clone()) {
            if tab.last_focused == Some(old) {
                tab.last_focused = Some(new.entity_id());
            }
            break;
        }
    }
}

/// Repaint the chrome that marks the focused pane, and record the leaf as the
/// one its tab returns to (#843).
///
/// Every leaf is watched, connecting slots included: a pane can be focused
/// while it is still coming up, and if the tab is left in that moment the
/// answer has to already be written down.
fn watch_pane_focus(
    handle: &gpui::FocusHandle,
    leaf: gpui::EntityId,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) {
    let app = cx.weak_entity();
    window
        .on_focus_in(handle, cx, move |_window, cx| {
            if let Some(app) = app.upgrade() {
                app.update(cx, |app, cx| {
                    app.remember_focused_leaf(leaf);
                    cx.notify();
                });
            }
        })
        .detach();
}

pub(crate) fn new_terminal_native(
    font_size: f32,
    working_directory: Option<std::path::PathBuf>,
    spec: Box<crate::daemon::protocol::NativeSshSpec>,
    window: &mut Window,
    cx: &mut Context<Tty7App>,
) -> anyhow::Result<Entity<TerminalView>> {
    let parts = TerminalView::spawn_native_ssh_terminal(spec, working_directory)?;
    let view = cx.new(|cx| {
        let mut view = TerminalView::from_native_ssh_parts(parts, window, cx);
        view.font_size = px(font_size);
        view
    });
    cx.subscribe_in(&view, window, |app, view, _: &ChildExited, window, cx| {
        app.on_child_exited(view.clone(), window, cx);
    })
    .detach();
    cx.subscribe_in(
        &view,
        window,
        |app, view, _: &crate::terminal::view::AuthPromptReady, window, cx| {
            app.on_auth_prompt_ready(view.clone(), window, cx);
        },
    )
    .detach();
    watch_subagent_updates(&view, window, cx);
    watch_open_file_requests(&view, window, cx);
    let handle = view.read(cx).focus_handle.clone();
    watch_pane_focus(&handle, view.entity_id(), window, cx);
    Ok(view)
}

/// Reads the Settings "Shell Arguments" field as a command line (#551).
///
/// The field is one line of text standing in for the `shell.args` array, so
/// this and [`join_shell_args`] have to be exact inverses of each other — the
/// field is refilled from the array every time Settings opens, and committed
/// back on every blur. Quoting rules are the smallest set that can spell any
/// argv: single quotes take everything literally, double quotes take everything
/// literally except `\"` and `\\`, and whitespace outside quotes separates
/// words.
///
/// A lone backslash outside quotes is *not* an escape, unlike a POSIX shell:
/// these arguments are handed to the process as argv without a shell in
/// between, and `--dir C:\Users\me` has to keep its backslashes on the platform
/// where that is how a path is spelled. `#` starts no comment here either, for
/// the same reason: nothing in an argv list is a comment, and swallowing the
/// rest of the line would be the silent rewrite this whole change exists to
/// stop.
///
/// Returns `Err` when a quote never closes: that text names no argv at all.
pub(crate) fn split_shell_args(input: &str) -> Result<Vec<String>, ()> {
    let mut words = Vec::new();
    let mut current = String::new();
    // A word can be empty and still be a word — `''` is a real argument that
    // whitespace splitting cannot spell, so emptiness alone cannot end one.
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            // Only inside double quotes, and only for the two characters that
            // would otherwise be unspellable there.
            (Some('"'), '\\') => match chars.clone().next() {
                Some(next @ ('"' | '\\')) => {
                    chars.next();
                    current.push(next);
                }
                _ => current.push('\\'),
            },
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(ch);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(());
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

/// Writes an argv array back into the Settings "Shell Arguments" field (#551).
///
/// The exact inverse of [`split_shell_args`], and quotes only what it must:
/// `join(" ")` cannot spell an argument that contains a space, so a legal
/// `"args": ["-c", "echo hi"]` used to refill as three words and re-commit as
/// three argv on the next blur. Arguments that need no quoting are written
/// bare, so the common `--login --color=auto` still reads as the user typed it.
pub(crate) fn join_shell_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote_shell_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_shell_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '"')
    {
        return arg.to_string();
    }
    // Single quotes need no escapes at all, so they are the first choice; an
    // argument containing one falls back to double quotes, which can escape.
    if !arg.contains('\'') {
        return format!("'{arg}'");
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// The one rule the "Start in" custom path lives by (#601): empty means unset
/// and saves; anything else must name a directory that exists, because the
/// daemon's picker skips a path that is not one and every new pane then
/// silently starts somewhere else. Settings refuses to save such a value and
/// marks it red — both decide through this, so the red line and the not-saved
/// config always agree. Local on purpose: this is the local daemon's config.
pub(crate) fn wd_path_saveable(path: &str) -> bool {
    let path = path.trim();
    path.is_empty() || std::path::Path::new(path).is_dir()
}

pub(crate) fn parse_ssh_option_words(input: &str) -> Result<Vec<String>, ()> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), '\\') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => quote = Some(ch),
            (None, c) if c.is_whitespace() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            (None, c) => current.push(c),
        }
    }
    if quote.is_some() {
        return Err(());
    }
    if !current.is_empty() {
        words.push(current);
    }
    Ok(words)
}

pub(crate) struct ParsedSshConnect {
    pub profile: crate::core::ssh_profile::SshProfile,
    pub proxy_jump: Option<String>,
}

pub(crate) fn parse_ssh_connect_input(input: &str) -> Result<ParsedSshConnect, String> {
    use crate::core::ssh_profile::{SshProfile, parse_quick_connect};

    let mut words = parse_ssh_option_words(input)
        .map_err(|_| t(L10nKey::AppSshParseUnbalancedQuotes).to_string())?;
    if words.first().is_some_and(|word| word == "ssh") {
        words.remove(0);
    }

    let mut target: Option<String> = None;
    let mut user: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut identities: Vec<String> = Vec::new();
    let mut jump: Option<String> = None;

    let mut i = 0;
    while i < words.len() {
        let word = words[i].clone();
        if word == "--" {
            return Err(t(L10nKey::AppSshParseNoRemoteCommands).to_string());
        }
        if let Some((flag, attached)) = ssh_short_flag(&word) {
            let value = if ssh_option_takes_value(flag) {
                if !attached.is_empty() {
                    attached
                } else {
                    i += 1;
                    match words.get(i) {
                        Some(v) => v.clone(),
                        None => {
                            return Err(t_fmt(
                                L10nKey::AppSshParseFlagNeedsValue,
                                &[("flag", &flag.to_string())],
                            ));
                        }
                    }
                }
            } else {
                String::new()
            };
            match flag {
                'p' => {
                    port = Some(
                        value
                            .parse::<u16>()
                            .ok()
                            .filter(|&p| p != 0)
                            .ok_or_else(|| {
                                t_fmt(L10nKey::AppSshParseInvalidPort, &[("value", &value)])
                            })?,
                    )
                }
                'l' => user = Some(value),
                'i' => identities.push(value),
                'J' => jump = Some(value),
                'o' => apply_ssh_o_option(&value, &mut user, &mut port, &mut jump)?,
                _ => {}
            }
        } else if word.starts_with('-') {
            return Err(t_fmt(
                L10nKey::AppSshParseUnsupportedOption,
                &[("option", &word)],
            ));
        } else if target.is_none() {
            target = Some(word);
        } else {
            return Err("Remote commands aren't supported here".to_string());
        }
        i += 1;
    }

    let target = target.ok_or_else(|| t(L10nKey::AppSshParseEnterHost).to_string())?;
    let qc = parse_quick_connect(&target)
        .ok_or_else(|| t_fmt(L10nKey::AppSshParseBadHost, &[("host", &target)]))?;

    let mut profile = SshProfile::new(qc.host.clone());
    profile.host = qc.host;
    profile.port = port.or(qc.port).unwrap_or(22);
    if let Some(user) = user.or(qc.user) {
        profile.user = user;
    }
    profile.identity_files = identities;

    Ok(ParsedSshConnect {
        profile,
        proxy_jump: jump,
    })
}

fn ssh_short_flag(word: &str) -> Option<(char, String)> {
    let rest = word.strip_prefix('-')?;
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut chars = rest.chars();
    let flag = chars.next()?;
    Some((flag, chars.as_str().to_string()))
}

fn apply_ssh_o_option(
    value: &str,
    user: &mut Option<String>,
    port: &mut Option<u16>,
    jump: &mut Option<String>,
) -> Result<(), String> {
    let Some((name, val)) = value.split_once('=') else {
        return Ok(());
    };
    match name.to_ascii_lowercase().as_str() {
        "user" => *user = Some(val.to_string()),
        "port" => {
            *port = Some(
                val.parse::<u16>()
                    .ok()
                    .filter(|&p| p != 0)
                    .ok_or_else(|| t_fmt(L10nKey::AppSshParseInvalidPort, &[("value", val)]))?,
            )
        }
        "proxyjump" => *jump = Some(val.to_string()),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod window_drag_tests {
    use gpui::{
        Context, InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent,
        MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, PlatformInput, Point, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    struct Host;
    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(super::title_bar_drag(
                div().id("stand-in-title-bar").w_full().h(px(40.)),
                "stand-in-title-bar",
                window,
                cx,
            ))
        }
    }

    struct HandleOverRow {
        occluded: bool,
    }
    impl Render for HandleOverRow {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let handle = div()
                .absolute()
                .top_0()
                .left(px(296.))
                .w(px(8.))
                .h_full()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, |_, window, _| window.refresh());
            let handle = if self.occluded {
                handle.occlude()
            } else {
                handle
            };
            div()
                .relative()
                .size_full()
                .child(super::title_bar_drag(
                    div().id("stand-in-title-bar").w_full().h(px(40.)),
                    "stand-in-title-bar",
                    window,
                    cx,
                ))
                .child(handle)
        }
    }

    struct PerFrameCellHost;
    impl Render for PerFrameCellHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let should_move = Rc::new(Cell::new(false));
            div().size_full().child(
                div()
                    .id("per-frame-cell")
                    .w_full()
                    .h(px(40.))
                    .on_mouse_down(MouseButton::Left, {
                        let should_move = should_move.clone();
                        move |_, _, _| should_move.set(true)
                    })
                    .on_mouse_move(move |_, window, _| {
                        if should_move.replace(false) {
                            window.start_window_move();
                        }
                    }),
            )
        }
    }

    fn down(at: Point<Pixels>) -> PlatformInput {
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        })
    }

    fn up(at: Point<Pixels>) -> PlatformInput {
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
        })
    }

    fn moved(at: Point<Pixels>, held: bool) -> PlatformInput {
        PlatformInput::MouseMove(MouseMoveEvent {
            position: at,
            pressed_button: held.then_some(MouseButton::Left),
            modifiers: Modifiers::none(),
        })
    }

    const ON_ROW: Point<Pixels> = Point {
        x: px(300.),
        y: px(20.),
    };

    fn drifted(at: Point<Pixels>) -> Point<Pixels> {
        point(at.x + px(12.), at.y + px(3.))
    }

    fn press_repaint_move(vcx: &mut VisualTestContext, at: Point<Pixels>) {
        vcx.update(|window, cx| {
            window.dispatch_event(moved(at, false), cx);
            window.dispatch_event(down(at), cx);
        });
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.dispatch_event(moved(drifted(at), true), cx);
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    #[should_panic(expected = "not implemented")]
    fn the_arm_survives_a_repaint_between_press_and_move(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Host);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        press_repaint_move(&mut vcx, ON_ROW);
    }

    #[gpui::test]
    fn a_per_frame_cell_loses_the_arm_to_the_same_repaint(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| PerFrameCellHost);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        press_repaint_move(&mut vcx, ON_ROW);
    }

    #[gpui::test]
    fn a_press_alone_does_not_move_the_window(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Host);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.dispatch_event(moved(ON_ROW, false), cx);
            window.dispatch_event(down(ON_ROW), cx);
            window.dispatch_event(up(ON_ROW), cx);
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn a_release_disarms_so_a_later_hover_does_not_drag(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Host);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.dispatch_event(moved(ON_ROW, false), cx);
            window.dispatch_event(down(ON_ROW), cx);
            window.dispatch_event(up(ON_ROW), cx);
        });
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.dispatch_event(moved(drifted(ON_ROW), false), cx);
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn a_press_on_a_resize_handle_does_not_move_the_window(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| HandleOverRow { occluded: true });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        press_repaint_move(&mut vcx, ON_ROW);
    }

    #[gpui::test]
    #[should_panic(expected = "not implemented")]
    fn a_handle_without_a_blocking_hitbox_hands_the_press_to_the_row(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| HandleOverRow { occluded: false });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        press_repaint_move(&mut vcx, ON_ROW);
    }

    #[gpui::test]
    fn two_rows_on_screen_keep_separate_arms(cx: &mut TestAppContext) {
        struct TwoRows;
        impl Render for TwoRows {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(super::title_bar_drag(
                        div().id("row-a").w_full().h(px(40.)),
                        "row-a",
                        window,
                        cx,
                    ))
                    .child(super::title_bar_drag(
                        div().id("row-b").w_full().h(px(40.)),
                        "row-b",
                        window,
                        cx,
                    ))
            }
        }

        let window = cx.add_window(|_, _| TwoRows);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.dispatch_event(moved(point(px(300.), px(20.)), false), cx);
            window.dispatch_event(down(point(px(300.), px(20.))), cx);
        });
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.dispatch_event(moved(point(px(312.), px(60.)), false), cx);
        });
        vcx.run_until_parked();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CloseReason, CloseTarget, DOCUMENT_MIN_W, Dir, Pane, Rename, TERMINAL_MIN_W,
        TITLE_BAR_HEIGHT, Tab, TabAgentSession, clear_window_override_values, close_hint,
        document_column_px, join_shell_args, leaf_shares_the_window_daemon, pane_free_for,
        parse_ssh_connect_input, parse_ssh_option_words, rename_outcome, side_panel_max,
        split_shell_args, step_in_order, strip_band, wd_path_saveable,
    };
    use crate::core::config::{Config, TabBarPosition};
    use crate::ui::i18n::{L10nKey, t};
    use gpui::{Edges, point, px, size};

    #[test]
    fn a_rename_box_left_alone_is_not_a_rename() {
        // The box opens holding the label already on screen, and `Blur`
        // commits — so this is what happens when the user opens it, thinks
        // better of it, and clicks away.
        assert_eq!(
            rename_outcome("api", "api"),
            Rename::Unchanged,
            "an untouched box asked for nothing"
        );
        assert_eq!(
            rename_outcome("  api  ", "api"),
            Rename::Unchanged,
            "whitespace either side is not an edit"
        );
    }

    #[test]
    fn an_emptied_rename_box_gives_the_tab_back_to_its_pane() {
        // The only way to remove a name once set, so it has to survive the
        // comparison above.
        assert_eq!(rename_outcome("", "api"), Rename::Cleared);
        assert_eq!(rename_outcome("   ", "api"), Rename::Cleared);
    }

    #[test]
    fn a_typed_rename_box_names_the_tab() {
        assert_eq!(
            rename_outcome("billing", "api"),
            Rename::Named("billing".into())
        );
        assert_eq!(
            rename_outcome("  billing  ", "api"),
            Rename::Named("billing".into()),
            "the name is stored trimmed"
        );
    }

    const SIDEBAR_MIN: f32 = crate::ui::tab_sidebar::MIN_SIDEBAR_WIDTH;
    const PANEL_MIN: f32 = crate::ui::right_panel::MIN_WIDTH;

    /// #738: which pane a directional move came from is remembered against the
    /// pane it landed on, not against the direction alone.
    ///
    /// One slot per direction is enough for a single move and back, but the
    /// second step of a walk overwrites the first: left off `3` onto `2` and
    /// left again onto `1` would leave only `1 -> 2`, and the second move back
    /// right — the one out of `2` — would be handed no origin and fall to the
    /// geometry that sent the user to the wrong pane in the first place.
    #[test]
    fn each_pane_remembers_the_move_that_landed_on_it() {
        fn id(n: u64) -> gpui::EntityId {
            gpui::EntityId::from(n)
        }
        let mut tab = Tab::new(Pane::Empty);
        let live = [id(1), id(2), id(3)];

        tab.remember_focus_origin(id(3), id(2), Dir::Left, &live);
        tab.remember_focus_origin(id(2), id(1), Dir::Left, &live);

        // Walking back retraces both steps rather than only the last one.
        assert_eq!(tab.focus_origin(id(1), Dir::Right), Some(id(2)));
        assert_eq!(tab.focus_origin(id(2), Dir::Right), Some(id(3)));
        // Nothing is claimed about a direction no move went in, or about a pane
        // no move has landed on.
        assert_eq!(tab.focus_origin(id(2), Dir::Left), None);
        assert_eq!(tab.focus_origin(id(3), Dir::Right), None);

        // A pane the tab no longer holds takes its entries with it, on either
        // side: with `3` closed, `2` no longer remembers having come from it,
        // and the move back out of `2` is left to geometry.
        tab.remember_focus_origin(id(1), id(2), Dir::Right, &[id(1), id(2)]);
        assert_eq!(tab.focus_origin(id(2), Dir::Right), None);
        assert_eq!(tab.focus_origin(id(2), Dir::Left), Some(id(1)));
    }

    /// #679: the band now starts at the frame padding rather than at the
    /// window's corner, and off Linux CSD there is no padding to start at —
    /// `window_paddings` answers `Edges::all(0)` under server-side decorations,
    /// which is what macOS, Windows and a bare X session all report.
    #[test]
    fn an_undecorated_frame_leaves_the_strips_drop_band_where_it_was() {
        let band = strip_band(size(px(1200.), px(800.)), Edges::all(px(0.)));
        assert_eq!(band.origin, point(px(0.), px(0.)));
        assert_eq!(band.size, size(px(1200.), px(TITLE_BAR_HEIGHT)));
    }

    /// The viewport measures the whole surface, shadow included, so the band
    /// has to lose one padding at each end — not one twice over, and not none.
    /// Getting it wrong puts the outermost chips outside the band drawn to hold
    /// them, and a drop on them reads as a drop on nothing.
    #[test]
    fn a_client_side_frame_pulls_the_drop_band_in_by_the_shadow_on_both_sides() {
        let viewport = size(px(1200.), px(800.));
        let pad = Edges::all(px(12.));
        let band = strip_band(viewport, pad);

        assert_eq!(band.origin, point(pad.left, pad.top));
        assert_eq!(
            band.origin.x + band.size.width,
            viewport.width - pad.right,
            "the band must reach the far edge of the frame, not of the surface"
        );
        assert_eq!(band.size.height, px(TITLE_BAR_HEIGHT));
    }

    /// Fullscreen takes the window buttons and nothing else: the strip keeps
    /// its row, and the room reserved for the buttons at its end comes back.
    /// macOS never had any to take.
    #[test]
    fn fullscreen_drops_the_window_buttons_but_not_their_row() {
        assert!(!super::window_controls_drawn(true));
        assert_eq!(super::window_controls_w(true), 0.);
        assert_eq!(
            super::window_controls_drawn(false),
            !cfg!(target_os = "macos")
        );
        assert_eq!(super::window_controls_w(false), super::WINDOW_CONTROLS_W);
        let tiles = 3.;
        assert_eq!(
            crate::ui::tab_strip::trailing_chrome_w(true, tiles),
            crate::ui::tab_strip::trailing_chrome_tiles_w(tiles)
        );
    }

    /// A surface narrower than its own shadow is only reachable mid-resize, but
    /// a negative width would make `Bounds::contains` answer for a rectangle
    /// that is inside out.
    #[test]
    fn a_drop_band_narrower_than_its_frame_collapses_instead_of_inverting() {
        let band = strip_band(size(px(10.), px(800.)), Edges::all(px(12.)));
        assert_eq!(band.size.width, px(0.));
    }

    /// Two panels that each cap themselves at half the window leave the
    /// terminal nothing when both are open, so the cap is what is left after
    /// the terminal's floor and the *other* panel's floor — or half the window,
    /// whichever binds harder.
    #[test]
    fn the_terminal_is_spoken_for_before_either_panel_is() {
        // Mid width: the reservation binds, and a panel dragged to it with the
        // other at its floor leaves the terminal exactly its floor. Two halves
        // left it nothing.
        let mid = 900.;
        let sidebar = side_panel_max(mid, SIDEBAR_MIN, PANEL_MIN);
        assert_eq!(sidebar, mid - TERMINAL_MIN_W - PANEL_MIN);
        assert_eq!(mid - sidebar - PANEL_MIN, TERMINAL_MIN_W);

        // With nothing on the other side, half the window already leaves the
        // terminal the other half, so the older cap is the one that binds and
        // a lone panel behaves exactly as it always did.
        assert_eq!(side_panel_max(mid, SIDEBAR_MIN, 0.), mid / 2.);
    }

    /// A docked document is a third column in the same budget, so it has to be
    /// reserved by the two panels the way they already reserve each other —
    /// otherwise a panel dragged to its old limit takes the width out of the
    /// document, which then has nowhere to take it from but the terminal.
    #[test]
    fn a_docked_document_is_reserved_by_the_panels_too() {
        let wide = 1440.;
        let max = side_panel_max(wide, PANEL_MIN, SIDEBAR_MIN + DOCUMENT_MIN_W);
        assert_eq!(
            wide - SIDEBAR_MIN - DOCUMENT_MIN_W - max,
            TERMINAL_MIN_W,
            "a panel at its cap, with both other columns at their floors,              leaves the terminal exactly its floor"
        );
        assert!(
            max < side_panel_max(wide, PANEL_MIN, SIDEBAR_MIN),
            "the reservation only ever takes width away"
        );
    }

    /// The floors are not what the panels are actually drawn at. Both are
    /// draggable and both persist, so the budget has to be fed the live widths
    /// or a widened sidebar is width the terminal silently loses.
    #[test]
    fn widened_panels_still_leave_the_terminal_its_floor() {
        let viewport = 1440.;
        // Both dragged well past their floors, and the document asked for the
        // widest named share there is.
        let body = viewport - 400. - 320.;
        let document = document_column_px(body, 2. / 3.).expect("720 points seats both");
        assert!(
            body - document >= TERMINAL_MIN_W,
            "terminal got {}",
            body - document
        );

        // Squeezed further, the document is the one that gives up first — and
        // then stops existing rather than dropping under its own floor.
        let squeezed = viewport - 600. - 400.;
        assert_eq!(document_column_px(squeezed, 0.5), None);
    }

    /// The reservation must only ever take width away from a panel. On a wide
    /// window it works out *larger* than the half-window cap that was already
    /// there, and letting it win would widen the ceiling instead.
    #[test]
    fn a_wide_window_still_stops_a_panel_at_half_of_it() {
        let wide = 1440.;
        assert!(
            wide - TERMINAL_MIN_W - PANEL_MIN > wide / 2.,
            "otherwise this test is not testing the case it names"
        );
        assert_eq!(side_panel_max(wide, SIDEBAR_MIN, PANEL_MIN), wide / 2.);
        assert_eq!(side_panel_max(wide, PANEL_MIN, SIDEBAR_MIN), wide / 2.);
    }

    /// Below the width where everything fits, the floor wins over the
    /// reservation: a cap under a panel's own minimum would be a panel drawn
    /// narrower than it can be read at, and the terminal — which can reflow —
    /// takes the shortfall instead.
    #[test]
    fn a_window_too_narrow_for_all_three_falls_back_to_the_floors() {
        let narrow = 720.;
        assert_eq!(side_panel_max(narrow, SIDEBAR_MIN, PANEL_MIN), SIDEBAR_MIN);
        assert_eq!(side_panel_max(narrow, PANEL_MIN, SIDEBAR_MIN), PANEL_MIN);
        // Both panels pinned to their floors leaves the terminal the rest —
        // less than its floor, but more than the 260-odd points two saved
        // widths used to leave it.
        assert!(narrow - SIDEBAR_MIN - PANEL_MIN >= 300.);
    }

    #[test]
    fn a_start_in_path_saves_only_when_it_names_a_real_directory() {
        // Empty is "unset", not a broken path.
        assert!(wd_path_saveable(""));
        assert!(wd_path_saveable("   "));
        let real = std::env::temp_dir();
        let real = real.to_str().expect("temp dir is utf-8 here");
        assert!(wd_path_saveable(real), "{real} exists");
        assert!(
            wd_path_saveable(&format!("  {real}  ")),
            "the commit trims, so the check trims too"
        );
        assert!(!wd_path_saveable("/definitely/not/a/real/dir"));
        // A file is not a directory the shell can start in.
        let file = std::env::temp_dir().join("tty7-wd-saveable-probe");
        std::fs::write(&file, b"x").expect("write probe file");
        assert!(!wd_path_saveable(file.to_str().expect("utf-8")));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn the_inline_close_hint_names_what_it_will_end() {
        use crate::terminal::view::PaneBusy;
        crate::ui::i18n::set_locale("en");

        let command = close_hint(&CloseReason::Busy(PaneBusy::Command("cargo build".into())));
        assert!(command.contains("cargo build"));
        assert!(!command.contains("{what}"));
        let agent = close_hint(&CloseReason::Busy(PaneBusy::Agent("Claude Code")));
        assert!(agent.contains("Claude Code"));
        assert!(!agent.contains("{agent}"));
        assert_ne!(close_hint(&CloseReason::LiveSsh), command);
        assert!(close_hint(&CloseReason::PiSession).contains("Pi session"));
    }

    #[gpui::test]
    fn hidden_sidebar_uses_a_visible_close_prompt(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Top;
            let id = app.tabs[0].tree_id.get();
            app.ask_before_closing(CloseTarget::Tab(id), CloseReason::PiSession, window, cx);
            assert!(app.sidebar_close_confirm.is_none());
            assert!(app.close_prompt_open);
        });
        assert!(vcx.has_pending_prompt());
        vcx.simulate_prompt_answer(t(L10nKey::Keep));
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs.len(), 1);
            assert!(!app.close_prompt_open);
        });
    }

    #[gpui::test]
    fn close_prompt_targets_the_original_pane_after_focus_changes(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 2);
        let survivor = app.update_in(&mut vcx, |app, window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Top;
            let target = app.tabs[0].tree_id.get();
            let leaf = app.tabs[0].pane.first_leaf().unwrap().entity_id();
            let survivor = app.tabs[1].tree_id.get();
            app.ask_before_closing(
                CloseTarget::Pane { tab: target, leaf },
                CloseReason::PiSession,
                window,
                cx,
            );
            app.active = 1;
            survivor
        });
        assert!(vcx.has_pending_prompt());
        vcx.simulate_prompt_answer(t(L10nKey::Close));
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), survivor);
        });
    }

    #[gpui::test]
    fn close_prompt_does_not_close_a_replacement_pane(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 2);
        let survivor = app.update_in(&mut vcx, |app, window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Top;
            let target = app.tabs[0].tree_id.get();
            let leaf = app.tabs[0].pane.first_leaf().unwrap().entity_id();
            let survivor = app.tabs[1].tree_id.get();
            app.ask_before_closing(
                CloseTarget::Pane { tab: target, leaf },
                CloseReason::PiSession,
                window,
                cx,
            );
            app.close_tab_inner(0, true, window, cx);
            survivor
        });
        assert!(vcx.has_pending_prompt());
        vcx.simulate_prompt_answer(t(L10nKey::Close));
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), survivor);
        });
    }

    #[gpui::test]
    fn confirming_a_background_pane_preserves_active_tab_zoom(cx: &mut gpui::TestAppContext) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx, mut streams) = super::test_window::harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            for index in 0..2 {
                let (other, stream) = quiet_test_pane(index as u64 + 90, window, cx);
                streams.push(stream);
                let first = app.tabs[index].pane.first_leaf().expect("tab has a pane");
                app.tabs[index].pane = Pane::split_node(
                    gpui::Axis::Horizontal,
                    0.5,
                    Pane::leaf(first),
                    Pane::leaf(PaneSlot::Ready(other)),
                );
            }
            let target = app.tabs[0].tree_id.get();
            let leaf = app.tabs[0].pane.first_leaf().unwrap().entity_id();
            app.active = 1;
            app.maximized = app.tabs[1]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned());
            assert!(app.tab_is_zoomed(1));
            app.ask_before_closing(
                CloseTarget::Pane { tab: target, leaf },
                CloseReason::PiSession,
                window,
                cx,
            );
            app.confirm_sidebar_tab_close(target, window, cx);
            assert!(app.tab_is_zoomed(1));
            assert_eq!(app.tabs[0].pane.leaves().len(), 1);
            assert_eq!(app.tabs[1].pane.leaves().len(), 2);
        });
    }

    #[gpui::test]
    fn recent_rows_open_only_when_they_name_a_session_and_a_workspace(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::cli_agent::CLIAgent;
        use crate::ui::recent_sessions::RecentConversation;
        let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            let mut orphan = RecentConversation {
                agent: CLIAgent::Pi,
                session_id: "orphan-session".into(),
                title: "No workspace".into(),
                preview: None,
                kind: None,
                cwd: None,
                updated_at: 2,
            };
            let valid = RecentConversation {
                agent: CLIAgent::Claude,
                session_id: "known-session".into(),
                title: "Known".into(),
                preview: None,
                kind: None,
                cwd: Some(std::path::PathBuf::from("/workspace")),
                updated_at: 1,
            };
            app.show_recent_conversations(vec![valid.clone(), orphan.clone()], cx);
            assert!(valid.can_open());
            assert!(!orphan.can_open());
            let tab_count = app.tabs.len();
            // A row whose log never recorded a workspace has nowhere to open.
            app.open_recent_session(orphan.key(), window, cx);
            assert_eq!(app.tabs.len(), tab_count);
            // A row whose id would not survive a shell round-trip is refused
            // even when a cwd is present.
            orphan.cwd = Some(std::path::PathBuf::from("/workspace"));
            orphan.session_id = "not a session id".into();
            app.show_recent_conversations(vec![orphan.clone()], cx);
            assert!(!orphan.can_open());
            app.open_recent_session(orphan.key(), window, cx);
            assert_eq!(app.tabs.len(), tab_count);
            // An unknown key is not a request to open whatever is nearby.
            app.open_recent_session("claude:missing-session".into(), window, cx);
            assert_eq!(app.tabs.len(), tab_count);
        });
    }

    #[gpui::test]
    fn recent_selection_and_open_lookup_distinguish_agents_sharing_a_session_id(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::cli_agent::CLIAgent;
        use crate::ui::recent_sessions::{RecentConversation, resume_arguments};
        let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            let first = RecentConversation {
                agent: CLIAgent::Pi,
                session_id: "shared_id".into(),
                title: "Pi held this id".into(),
                preview: None,
                kind: None,
                cwd: Some(std::path::PathBuf::from("/workspace")),
                updated_at: 1,
            };
            let second = RecentConversation {
                agent: CLIAgent::Claude,
                title: "Claude held the same id".into(),
                updated_at: 2,
                ..first.clone()
            };
            assert_ne!(first.key(), second.key());
            app.show_recent_conversations(vec![first.clone(), second.clone()], cx);
            for row in [&first, &second] {
                app.select_recent_session(row.key(), cx);
                assert_eq!(app.recent_selected.as_deref(), Some(row.key().as_str()));
                // Double-click opens via this same lookup, so the id alone must
                // not be able to reach the other agent's log.
                let target = app.recent_conversation(&row.key()).unwrap();
                assert_eq!(&target, row);
                assert_eq!(
                    resume_arguments(&target).unwrap(),
                    match row.agent {
                        CLIAgent::Pi => vec!["--session", "shared_id"],
                        _ => vec!["--resume", "shared_id"],
                    }
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
                );
            }
            // Re-sorting the list keeps the mark on the same conversation.
            app.show_recent_conversations(vec![second.clone(), first.clone()], cx);
            assert_eq!(app.recent_selected.as_deref(), Some(second.key().as_str()));
            // The row goes away; so does the mark.
            app.show_recent_conversations(vec![first.clone()], cx);
            assert!(app.recent_selected.is_none());
            let tab_count = app.tabs.len();
            app.open_recent_session(second.key(), window, cx);
            app.open_recent_session("claude:nobody".into(), window, cx);
            assert_eq!(app.tabs.len(), tab_count);
        });
    }

    #[gpui::test]
    fn recent_invalidation_drops_the_cached_scan(cx: &mut gpui::TestAppContext) {
        use crate::core::cli_agent::CLIAgent;
        use crate::ui::recent_sessions::RecentConversation;
        let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.recent_cache = Some((
                std::time::Instant::now(),
                vec![RecentConversation {
                    agent: CLIAgent::Pi,
                    session_id: "cached".into(),
                    title: "Cached".into(),
                    preview: None,
                    kind: None,
                    cwd: Some(std::path::PathBuf::from("/workspace")),
                    updated_at: 1,
                }],
            ));
            // A resume invalidates the list so the conversation it just
            // continued moves to the top on the next read.
            app.invalidate_recent_sessions(cx);
            assert!(app.recent_cache.is_none());
        });
    }

    #[test]
    fn continuing_jumps_only_while_the_turn_is_still_in_flight() {
        use crate::core::cli_agent::AgentStatus;
        for (status, jumps) in [
            (AgentStatus::Working, true),
            (AgentStatus::Waiting, true),
            (AgentStatus::Done, false),
            (AgentStatus::Error, false),
            (AgentStatus::Idle, false),
        ] {
            assert_eq!(super::continue_jumps(status), jumps, "{status:?}");
        }
    }

    #[gpui::test]
    fn a_conversation_is_live_only_when_a_tab_names_its_session(cx: &mut gpui::TestAppContext) {
        use crate::core::cli_agent::CLIAgent;
        let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, _window, cx| {
            // A shell pane holds no session, so nothing on the page reads as
            // running until a tab reports the very id the row names.
            assert_eq!(app.live_session(CLIAgent::Pi, "known-session", cx), None);
            assert_eq!(app.live_session(CLIAgent::Claude, "", cx), None);
        });
    }

    #[test]
    fn a_layout_that_came_back_short_says_how_short() {
        crate::ui::i18n::set_locale("en");
        for n in [1usize, 2, 9] {
            let text =
                crate::ui::i18n::t_plural(crate::ui::i18n::L10nKey::AppTabsNotRestored, n, &[]);
            assert!(text.contains(&n.to_string()), "{n}: {text}");
            assert!(!text.contains("{count}"), "the placeholder leaked: {text}");
        }
        // Singular is not "1 tabs".
        let one = crate::ui::i18n::t_plural(crate::ui::i18n::L10nKey::AppTabsNotRestored, 1, &[]);
        assert!(one.contains("1 tab "), "{one}");
    }

    #[test]
    fn non_windows_reset_preserves_the_synced_windows_backdrop() {
        let mut config = crate::core::config::Config::default();
        config.window_opacity = Some(0.8);
        config.window_blur = Some(true);
        config.window_backdrop = crate::core::config::WindowBackdrop::Mica;

        clear_window_override_values(&mut config, false);

        assert_eq!(config.window_opacity, None);
        assert_eq!(config.window_blur, None);
        assert_eq!(
            config.window_backdrop,
            crate::core::config::WindowBackdrop::Mica,
            "an inert synchronized backdrop is not a local override to reset"
        );
    }

    #[test]
    fn windows_reset_clears_the_local_backdrop_override() {
        let mut config = crate::core::config::Config::default();
        config.window_backdrop = crate::core::config::WindowBackdrop::Acrylic;

        clear_window_override_values(&mut config, true);

        assert_eq!(
            config.window_backdrop,
            crate::core::config::WindowBackdrop::Auto
        );
    }

    #[test]
    fn stepping_through_tabs_follows_the_strip_and_wraps() {
        let order = [0, 1, 2];
        assert_eq!(step_in_order(&order, 0, true), Some(1));
        assert_eq!(step_in_order(&order, 2, true), Some(0));
        assert_eq!(step_in_order(&order, 0, false), Some(2));
        assert_eq!(step_in_order(&order, 1, false), Some(0));
        // Pressing it again keeps going rather than bouncing between the
        // last two tabs (#867).
        let mut at = 0;
        let seen: Vec<usize> = (0..4)
            .map(|_| {
                at = step_in_order(&order, at, true).unwrap();
                at
            })
            .collect();
        assert_eq!(seen, vec![1, 2, 0, 1]);
    }

    #[test]
    fn stepping_follows_the_grouped_sidebar_order_not_the_index() {
        // Sidebar groups reorder the rows: index 2 is shown second.
        let order = [0, 2, 1, 3];
        assert_eq!(step_in_order(&order, 0, true), Some(2));
        assert_eq!(step_in_order(&order, 2, true), Some(1));
        assert_eq!(step_in_order(&order, 3, true), Some(0));
        assert_eq!(step_in_order(&order, 0, false), Some(3));
    }

    #[test]
    fn stepping_has_nowhere_to_go_with_one_tab() {
        assert_eq!(step_in_order(&[], 0, true), None);
        assert_eq!(step_in_order(&[0], 0, true), None);
        assert_eq!(step_in_order(&[0], 0, false), None);
    }

    #[test]
    fn restore_only_attaches_panes_the_workspace_owns_or_nobody_claims() {
        let ours = crate::core::session::WorkspaceId::new();
        let theirs = crate::core::session::WorkspaceId::new();
        let alive: std::collections::HashMap<u64, Option<String>> = [
            (1, Some(ours.to_string())),
            (2, Some(theirs.to_string())),
            (3, None),
            (5, Some("tty7-cli".to_string())),
        ]
        .into_iter()
        .collect();

        assert!(
            pane_free_for(Some(&alive), 1, ours),
            "our own pane attaches"
        );
        assert!(
            !pane_free_for(Some(&alive), 2, ours),
            "another workspace's pane must spawn fresh instead"
        );
        assert!(
            pane_free_for(Some(&alive), 3, ours),
            "an unowned pane is legacy"
        );
        assert!(
            pane_free_for(Some(&alive), 5, ours),
            "an owner that names no workspace is not a rival's claim: older CLIs \
             wrote their own name there, and respawning strands the live pane"
        );
        assert!(
            pane_free_for(None, 4, ours),
            "a failed List says nothing about pane 4; the attach itself must decide, \
             because respawning on a transient RPC error destroys a live session"
        );
    }

    #[test]
    fn a_dead_pane_keeps_its_id_so_its_screen_can_be_asked_for() {
        let ours = crate::core::session::WorkspaceId::new();
        let theirs = crate::core::session::WorkspaceId::new();
        let alive: std::collections::HashMap<u64, Option<String>> =
            [(1, Some(ours.to_string())), (2, Some(theirs.to_string()))]
                .into_iter()
                .collect();

        // The restart case: every pane the window held is missing from the new
        // daemon's listing. Their ids are the only handle on the screens it
        // still has stored, so being dead must not erase them — this is what
        // made a restarted server come back to a row of blank shells.
        assert!(
            pane_free_for(Some(&alive), 4, ours),
            "a dead pane's id has to survive; the restore is keyed on it"
        );

        // What being free does not mean: helping yourself to a pane that is
        // alive and belongs to another workspace, whose screen is not this
        // window's to show either.
        assert!(
            !pane_free_for(Some(&alive), 2, ours),
            "another workspace's pane is not ours to restore from"
        );
        assert!(pane_free_for(Some(&alive), 1, ours), "our own pane is ours");
    }

    #[test]
    fn a_native_ssh_leaf_in_a_remote_window_is_not_looked_up_in_the_remote_daemon() {
        assert!(!leaf_shares_the_window_daemon(true, true));
        assert!(leaf_shares_the_window_daemon(true, false));
        assert!(leaf_shares_the_window_daemon(false, true));
        assert!(leaf_shares_the_window_daemon(false, false));
    }

    #[test]
    fn a_fork_needs_a_command_an_id_and_a_local_pane() {
        let session = |fork_label, session_id: Option<&str>, remote| TabAgentSession {
            fork_label,
            session_id: session_id.map(str::to_string),
            remote,
        };
        assert!(session(Some("Fork Session"), Some("abc"), false).forkable());
        assert!(
            !session(None, Some("abc"), false).forkable(),
            "an agent with no fork command is never forkable"
        );
        assert!(
            !session(Some("Fork Session"), None, false).forkable(),
            "no session id yet — the hooks haven't reported one"
        );
        assert!(
            !session(Some("Fork Session"), Some("abc"), true).forkable(),
            "a remote pane would fork the wrong machine's session"
        );
    }

    #[gpui::test]
    fn a_connecting_pane_saves_the_agent_it_is_rebuilding(cx: &mut gpui::TestAppContext) {
        use crate::core::cli_agent::CLIAgent;
        use crate::core::session::SessionPane;
        use crate::ui::pane::{Pane, PaneSlot};
        use crate::ui::pending_pane::{PendingPane, PendingSpawn};
        use gpui::AppContext as _;

        cx.update(|cx| {
            let pending = cx.new(|cx| {
                PendingPane::new(
                    "build-box",
                    PendingSpawn {
                        workspace: None,
                        working_directory: Some(std::path::PathBuf::from("/work")),
                        restore_pane: Some(7),
                        shell: None,
                        agent: Some(CLIAgent::Claude),
                        agent_session_id: Some("sid-abc".to_string()),
                        agent_launch_argv: Some(vec!["claude".to_string()]),
                        owner: None,
                        font_size: 14.0,
                    },
                    cx,
                )
            });
            let saved = super::pane_to_session(&Pane::leaf(PaneSlot::Connecting(pending)), cx);
            let SessionPane::Leaf {
                pane_id,
                agent,
                agent_session_id,
                agent_launch_argv,
                ..
            } = saved
            else {
                panic!("a leaf saves as a leaf");
            };
            assert_eq!(pane_id, Some(7), "the id it is re-attaching to");
            assert_eq!(agent, Some(CLIAgent::Claude));
            assert_eq!(agent_session_id.as_deref(), Some("sid-abc"));
            assert_eq!(agent_launch_argv, Some(vec!["claude".to_string()]));
        });
    }

    #[test]
    fn attention_counts_only_unread_attention_across_panes() {
        use crate::core::cli_agent::AgentStatus::{Done, Error, Idle, Waiting, Working};
        let panes = [
            (Some(Waiting), true),
            (Some(Error), true),
            (Some(Done), true),
            (Some(Waiting), false),
            (Some(Working), true),
            (Some(Idle), true),
        ];
        assert_eq!(super::attention_count(panes.into_iter()), 3);
        assert_eq!(
            super::attention_count([(Some(Waiting), false)].into_iter()),
            0
        );
    }

    #[test]
    fn unread_status_prefers_ask_then_done_then_error() {
        use crate::core::cli_agent::AgentStatus::{Done, Error, Waiting, Working};
        let status = |panes: &[_]| super::attention_unread_status(panes.iter().copied());
        assert_eq!(
            status(&[(Some(Error), true), (Some(Done), true)]),
            Some(Done)
        );
        assert_eq!(
            status(&[(Some(Done), true), (Some(Waiting), true)]),
            Some(Waiting)
        );
        assert_eq!(
            status(&[(Some(Waiting), false), (Some(Error), true)]),
            Some(Error)
        );
        assert_eq!(status(&[(Some(Working), true), (None, true)]), None);
    }

    #[test]
    fn parses_ssh_option_words_with_quotes() {
        assert_eq!(
            parse_ssh_option_words("-p 2222 -J 'jump host' -o \"User=dev\"").unwrap(),
            vec!["-p", "2222", "-J", "jump host", "-o", "User=dev"]
        );
    }

    #[test]
    fn rejects_unclosed_ssh_option_quote() {
        assert!(parse_ssh_option_words("-J 'jump").is_err());
    }

    #[test]
    fn parses_typed_connect_into_native_profile() {
        let p = parse_ssh_connect_input("ssh deploy@10.0.0.5:2222").unwrap();
        assert_eq!(p.profile.host, "10.0.0.5");
        assert_eq!(p.profile.user, "deploy");
        assert_eq!(p.profile.port, 2222);
        assert!(p.proxy_jump.is_none());
    }

    #[test]
    fn parses_typed_connect_flags_and_jump() {
        let p =
            parse_ssh_connect_input("ssh -p 2222 -l dev -i ~/.ssh/id_ed25519 -J 'jump host' host")
                .unwrap();
        assert_eq!(p.profile.host, "host");
        assert_eq!(p.profile.user, "dev");
        assert_eq!(p.profile.port, 2222);
        assert_eq!(
            p.profile.identity_files,
            vec!["~/.ssh/id_ed25519".to_string()]
        );
        assert_eq!(p.proxy_jump.as_deref(), Some("jump host"));

        let p = parse_ssh_connect_input("host -p2222 -o User=deploy -o Port=2200").unwrap();
        assert_eq!(p.profile.user, "deploy");
        assert_eq!(p.profile.port, 2200);
    }

    #[test]
    fn explicit_flags_override_target_userhost() {
        let p = parse_ssh_connect_input("ssh me@host:22 -l other -p 2200").unwrap();
        assert_eq!(p.profile.user, "other");
        assert_eq!(p.profile.port, 2200);
    }

    #[test]
    fn rejects_bad_typed_connect_lines() {
        assert!(parse_ssh_connect_input("ssh -p 2222").is_err());
        assert!(parse_ssh_connect_input("ssh dev uptime").is_err());
        assert!(parse_ssh_connect_input("ssh -- dev").is_err());
        assert!(parse_ssh_connect_input("ssh 'host").is_err());
        assert!(parse_ssh_connect_input("ssh host -p 0").is_err());
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    /// The invariant #551 is fixed with: what `build_shell_inputs` writes into
    /// the Arguments field must parse back to exactly the argv it came from, so
    /// that opening Settings and clicking away cannot rewrite `config.json`.
    #[test]
    fn shell_arguments_round_trip_between_field_text_and_argv() {
        for case in [
            &["-l"][..],
            &["-c", "echo hi"],
            // A space-join cannot even spell these three.
            &[""],
            &["don't"],
            &["--say", "it's \"quoted\""],
            // Backslashes are how a path is spelled on Windows, and the field
            // has to be able to carry one either bare or inside quotes.
            &[r"--dir", r"C:\Users\me"],
            &[r"--dir", r"C:\Program Files\tty7"],
            &["--tag", "#1"],
        ] {
            let argv = argv(case);
            let field_text = join_shell_args(&argv);
            assert_eq!(
                split_shell_args(&field_text).expect("tty7's own refill must parse"),
                argv,
                "round trip through {field_text:?}"
            );
        }
        // Nothing that does not need quoting acquires any: the everyday field
        // still reads exactly like the user typed it.
        assert_eq!(
            join_shell_args(&argv(&["-l", "--color=auto", r"C:\Users\me", "#1"])),
            r"-l --color=auto C:\Users\me #1"
        );
        assert_eq!(join_shell_args(&[]), "");
    }

    /// What the user types has to reach argv meaning what it says: quoted text
    /// is one argument, and nothing outside quotes is an escape or a comment.
    #[test]
    fn shell_arguments_split_the_way_the_field_promises() {
        assert_eq!(
            split_shell_args("--login -c \"echo hi\"").expect("balanced quotes parse"),
            argv(&["--login", "-c", "echo hi"])
        );
        assert_eq!(
            split_shell_args("-c 'echo  hi'").expect("single quotes parse"),
            argv(&["-c", "echo  hi"])
        );
        // A backslash outside quotes is a character, not an escape: there is no
        // shell between this field and argv, and POSIX rules would quietly turn
        // a Windows path into `C:Usersme`.
        assert_eq!(
            split_shell_args(r"--dir C:\Users\me").expect("a bare path parses"),
            argv(&["--dir", r"C:\Users\me"])
        );
        // `#` starts no comment either — swallowing the rest of the line is the
        // silent rewrite this change exists to stop.
        assert_eq!(
            split_shell_args("--tag #1 --verbose").expect("a hash parses"),
            argv(&["--tag", "#1", "--verbose"])
        );
        // Inside double quotes, and only there, `\"` and `\\` stand for
        // themselves — that is how `join_shell_args` spells an argument that
        // carries both kinds of quote.
        assert_eq!(
            split_shell_args("\"it's \\\"quoted\\\"\"").expect("escapes parse"),
            argv(&["it's \"quoted\""])
        );
        assert_eq!(
            split_shell_args("'' -l").expect("an empty argument parses"),
            argv(&["", "-l"])
        );
    }

    /// The other half of the #551 contract: a value that cannot become argv is
    /// refused, not shredded into fragments that happen to contain quotes.
    #[test]
    fn unbalanced_quotes_are_refused_not_shredded() {
        assert!(split_shell_args("-c \"echo hi").is_err());
        assert!(split_shell_args("--name 'tty7").is_err());
        assert!(split_shell_args("\"a\\\"").is_err());
    }
}

#[cfg(test)]
pub(crate) mod test_window {
    use crate::core::config::Config;
    use crate::core::session::Session;
    use crate::ui::app::Tty7App;
    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};

    pub(crate) fn harness(cx: &mut TestAppContext) -> (Entity<Tty7App>, VisualTestContext) {
        crate::core::config::pin_test_config_dir();

        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Config::default());
            crate::ui::keymap::init(cx);
            #[cfg(target_os = "windows")]
            crate::ui::agent_ask_center::init(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| Tty7App::with_session(None, Some(Session::default()), window, cx));
            gpui_component::Root::new(app, window, cx)
        });
        window
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.background_executor.run_until_parked();
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<Tty7App>()
                    .ok()
                    .expect("window root wraps a Tty7App")
            })
            .unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        (app, vcx)
    }

    /// Draw the window the way the platform's frame loop does.
    ///
    /// The test platform never asks for a frame of its own, so anything the
    /// app defers to "the next draw" — the terminal handover a tab switch owes
    /// — is delivered here. A `update_in` call already draws the frame that
    /// frame-owed work counts from; this draws the ones after it.
    pub(crate) fn draw_frames(vcx: &mut VisualTestContext, frames: usize) {
        for _ in 0..frames {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
    }

    /// A window carrying `n` quiet tabs, active on the first.
    pub(crate) fn harness_with_tabs(
        cx: &mut TestAppContext,
        n: usize,
    ) -> (
        Entity<Tty7App>,
        VisualTestContext,
        Vec<crate::daemon::transport::Stream>,
    ) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = false;
            cx.set_global(cfg);
        });
        let streams = app.update_in(&mut vcx, |app, window, cx| {
            let mut streams = Vec::new();
            for i in 0..n {
                let (view, stream) = quiet_test_pane(i as u64 + 1, window, cx);
                app.tabs
                    .push(super::Tab::new(Pane::leaf(PaneSlot::Ready(view))));
                streams.push(stream);
            }
            app.active = 0;
            cx.notify();
            streams
        });
        vcx.background_executor.run_until_parked();
        (app, vcx, streams)
    }

    pub(crate) fn harness_with_pane(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Tty7App>,
        VisualTestContext,
        crate::daemon::transport::Stream,
    ) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = false;
            cx.set_global(cfg);
        });
        let stream = app.update_in(&mut vcx, |app, window, cx| {
            let (view, stream) = quiet_test_pane(1, window, cx);
            app.tabs
                .push(super::Tab::new(Pane::leaf(PaneSlot::Ready(view))));
            app.active = 0;
            cx.notify();
            stream
        });
        vcx.background_executor.run_until_parked();
        (app, vcx, stream)
    }

    /// A 待办 task with a two-line note, so a card has the height a real one
    /// has. Tests that need inbox rows seed these instead of reading the
    /// machine's own `~/.emma/ideas`, which would make them depend on whatever
    /// the developer happens to have filed.
    pub(crate) fn inbox_task(id: &str) -> crate::ui::inbox_tasks::Task {
        use crate::ui::ideas::{IdeaEntry, IdeaKind, IdeaStatus};
        crate::ui::inbox_tasks::Task {
            idea: IdeaEntry {
                id: id.into(),
                title: "修一行很长的标题让它占两行".into(),
                original: "修一行很长的标题让它占两行".into(),
                understanding: "说明也会占两行，卡片才有真实的高度。".into(),
                status: IdeaStatus::Pending,
                kind: Some(IdeaKind::Bug),
                priority: None,
                created_at: 0,
                project_path: None,
                project_name: Some("tty7".into()),
            },
            stage: crate::ui::inbox_tasks::Stage::Todo,
            record: None,
            report: None,
            prd: None,
            updated_at: 0,
        }
    }

    /// The Inbox workbench, opened on `view` with `tasks` seeded after the
    /// first poll has landed (that poll reads the real idea store).
    pub(crate) fn inbox_workbench(
        cx: &mut TestAppContext,
        view: crate::ui::inbox_tasks::ViewMode,
        tasks: Vec<crate::ui::inbox_tasks::Task>,
    ) -> (
        Entity<Tty7App>,
        VisualTestContext,
        Vec<crate::daemon::transport::Stream>,
    ) {
        let (app, mut vcx, streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            app.todo_ui.tasks = tasks;
            app.todo_set_view(view, cx);
        });
        vcx.run_until_parked();
        (app, vcx, streams)
    }

    /// Wait until the window has actually stopped drawing — which is not the
    /// same as having reached the state a test was waiting for.
    ///
    /// Called both after a settle and at the top of `draws_while_idle`: a test
    /// that reaches its state, asserts a few things about it and only then
    /// measures has given the setup more time to land, but not necessarily
    /// enough, and the measurement is the place that cannot afford to be
    /// wrong.
    ///
    /// Both of a `render_idle` test's clocks have to be pumped here, and they
    /// are pumped differently.
    ///
    /// The pane runs its own git pipeline, separate from whatever panel is on
    /// screen, and it hangs off a 300ms timer on the *virtual* clock — so it
    /// never starts at all unless a test advances that clock. It used to be
    /// `draws_while_idle`'s own `advance_clock` that started it, which put the
    /// pane's first real `git` run, and the repaint it lands with, inside the
    /// window being counted. Whether that repaint arrived before or after the
    /// count then came down to how fast git ran, which is why these tests were
    /// green here and red on a loaded CI runner (issue #523).
    ///
    /// What that repaint sets off in turn is timed on the *real* clock: the
    /// landing opens a `GIT_WATCH_DEBOUNCE` burst, and closing the burst costs
    /// another frame 250ms later. So the sleep below is load-bearing too, and
    /// a round that drew nothing is not on its own enough to stop on — a burst
    /// still open is a frame already owed.
    pub(crate) fn quiesce(vcx: &mut VisualTestContext, cwd: Option<&std::path::Path>) {
        use crate::terminal::git_data::ScmData;
        use crate::terminal::git_status::GitStatusCache;
        use crate::ui::app::render_probe;
        use crate::ui::host_ops::HostId;

        /// How long quiet has to hold before it counts as quiet.
        ///
        /// Real time, and the only defence against the third clock in play:
        /// the kernel's. The file tree keeps a real `inotify`/`FSEvents`
        /// watch, and the writes a test makes while setting up its repository
        /// are still being delivered long after every future the test can wait
        /// on has resolved. They arrive on the channel, sit in a 200ms debounce
        /// on the virtual clock, and are released by the next `advance_clock`
        /// — which, without this, was the measurement's own. Any delivery
        /// restarts the hold, so the wait is as long as the runner needs and
        /// no longer.
        const QUIET_HOLD: std::time::Duration = std::time::Duration::from_millis(400);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut quiet_since: Option<std::time::Instant> = None;
        loop {
            render_probe::arm(u64::MAX);
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            vcx.background_executor.run_until_parked();
            let quiet = render_probe::draws() == 0
                && vcx.update(|_, cx| {
                    let owed = cx
                        .try_global::<ScmData>()
                        .is_some_and(ScmData::is_debouncing);
                    let answered = cwd.is_none_or(|cwd| {
                        cx.try_global::<GitStatusCache>()
                            .and_then(|cache| cache.known_repo_for(HostId::LOCAL, cwd))
                            .is_some()
                    });
                    !owed && answered
                });
            match quiet {
                false => quiet_since = None,
                true => {
                    let since = *quiet_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= QUIET_HOLD {
                        return;
                    }
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the window never stopped drawing"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod appearance_gpui_tests {
    use super::{AppearanceMode, test_window::harness};
    use crate::core::config::Config;
    use crate::ui::theme::{effective_preset_id, system_dark};
    use gpui::TestAppContext;

    #[gpui::test]
    fn the_appearance_tile_moves_between_the_three_modes(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::Light);
            {
                let cfg = cx.global_mut::<Config>();
                cfg.theme_follow_system = true;
                cfg.theme_preset_light = "one_light".into();
                cfg.theme_preset_dark = "dracula".into();
            }
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::System);

            // A confirmed mode must survive closing the theme preview picker.
            app.theme_preview_restore = Some("light".into());
            app.set_appearance_mode(AppearanceMode::Dark, window, cx);
            app.cancel_preset_preview(window, cx);
            assert!(app.theme_preview_restore.is_none());
            assert!(!cx.global::<Config>().theme_follow_system);
            assert_eq!(cx.global::<Config>().theme_preset, "dracula");
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::Dark);
            assert_eq!(effective_preset_id(cx), "dracula");

            app.set_appearance_mode(AppearanceMode::Light, window, cx);
            assert!(!cx.global::<Config>().theme_follow_system);
            assert_eq!(cx.global::<Config>().theme_preset, "one_light");
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::Light);
            assert_eq!(cx.global::<Config>().theme_preset_light, "one_light");
            assert_eq!(cx.global::<Config>().theme_preset_dark, "dracula");

            app.set_appearance_mode(AppearanceMode::System, window, cx);
            assert!(cx.global::<Config>().theme_follow_system);
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::System);
            assert_eq!(
                effective_preset_id(cx),
                if system_dark(cx) {
                    "dracula"
                } else {
                    "one_light"
                }
            );

            // Re-selecting System still remembers the manual preset in its slot.
            cx.global_mut::<Config>().theme_preset_light = "light".into();
            app.set_appearance_mode(AppearanceMode::System, window, cx);
            assert_eq!(cx.global::<Config>().theme_preset_light, "one_light");
            assert_eq!(cx.global::<Config>().theme_preset_dark, "dracula");
        });
    }

    #[gpui::test]
    fn appearance_uses_preset_polarity_not_slot_or_id(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            cx.global_mut::<Config>().theme_preset_dark = "one_light".into();
            app.set_appearance_mode(AppearanceMode::Dark, window, cx);
            assert_eq!(effective_preset_id(cx), "one_light");
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::Light);

            cx.global_mut::<Config>().theme_preset = "missing-preset".into();
            assert_eq!(AppearanceMode::current(cx), AppearanceMode::Light);
            assert_eq!(cx.global::<Config>().theme_preset, "missing-preset");
        });
    }
}

#[cfg(test)]
mod cursor_blink_gpui_tests {
    use super::test_window::harness;
    use crate::core::config::Config;
    use crate::terminal::view::quiet_test_pane;
    use crate::ui::pane::{Pane, PaneSlot};
    use gpui::TestAppContext;

    #[gpui::test]
    fn only_the_focused_pane_advances_its_blink_phase(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = true;
            cx.set_global(cfg);
        });

        let (left, right, _streams) = app.update_in(&mut vcx, |app, window, cx| {
            let (left, left_stream) = quiet_test_pane(1, window, cx);
            let (right, right_stream) = quiet_test_pane(2, window, cx);
            app.tabs.push(super::Tab::new(Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(PaneSlot::Ready(left.clone())),
                Pane::leaf(PaneSlot::Ready(right.clone())),
            )));
            app.active = 0;
            let left_focus = left.read(cx).focus_handle.clone();
            left_focus.focus(window, cx);
            cx.notify();
            (left, right, (left_stream, right_stream))
        });
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |_, window, cx| {
            assert!(left.read(cx).focus_handle.is_focused(window));
            assert!(!right.read(cx).focus_handle.is_focused(window));
            assert!(left.read(cx).cursor_visible);
            assert!(right.read(cx).cursor_visible);
        });

        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(530));
        vcx.background_executor.run_until_parked();

        app.update(&mut vcx, |_, cx| {
            assert!(!left.read(cx).cursor_visible, "the focused cursor blinks");
            assert!(
                right.read(cx).cursor_visible,
                "the unfocused cursor must keep a steady phase"
            );
        });
    }
}

#[cfg(test)]
mod ssh_rebuild_gpui_tests {
    use super::test_window::harness_with_pane;
    use crate::core::session::{
        RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
    };
    use crate::ui::pane::{Pane, PaneSlot};
    use gpui::TestAppContext;
    use tty7_core::core::machine::{LayoutDelta, PaneNode, Tab as TreeTab};

    #[gpui::test]
    fn a_tree_rebuild_keeps_the_native_ssh_split_a_remote_tab_holds(cx: &mut TestAppContext) {
        let (app, mut vcx, _remote_pane_stream) = harness_with_pane(cx);

        let remote = WindowView::on_remote(RemoteRef::new(
            RemoteTarget::Alias {
                alias: "build-box".into(),
            },
            WorkspaceId::new(),
        ));
        let remote_id = remote.id;
        let _ssh_stream = app.update_in(&mut vcx, |app, window, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            app.workspace = remote_id;
            let (ssh_view, stream) = crate::terminal::view::quiet_test_ssh_pane(2, window, cx);
            let existing = std::mem::replace(&mut app.tabs[0].pane, Pane::Empty);
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                existing,
                Pane::leaf(PaneSlot::Ready(ssh_view)),
            );
            stream
        });

        let applied = app.update_in(&mut vcx, |app, window, cx| {
            let tab = TreeTab {
                id: app.tabs[0].tree_id.get(),
                name: None,
                group: None,
                last_auto: None,
                root: PaneNode::Leaf { pane: 1 },
                hibernated: false,
            };
            app.apply_layout_delta(
                &LayoutDelta::TabRestructured { tab, pane: None },
                window,
                cx,
            )
        });
        assert!(
            applied,
            "the delta must apply without falling back to a resync"
        );

        app.update_in(&mut vcx, |app, _, cx| {
            let leaves = app.tabs[0].pane.leaves();
            assert_eq!(leaves.len(), 2, "the ssh split must survive the rebuild");
            assert!(
                leaves.iter().any(|slot| match slot {
                    PaneSlot::Ready(view) => view.read(cx).ssh_spec().is_some(),
                    _ => false,
                }),
                "one leaf is still the native-SSH pane"
            );
            assert!(
                leaves.iter().any(|slot| match slot {
                    PaneSlot::Ready(view) => {
                        let view = view.read(cx);
                        view.ssh_spec().is_none() && view.pane_id == 1
                    }
                    _ => false,
                }),
                "the remote pane's existing view is reused, not re-attached"
            );
        });
    }

    /// Two tabs on pane 1 and pane 2, with the window's sync primed on them the
    /// way a landed pull leaves it.
    fn primed_two_tab_window(
        cx: &mut TestAppContext,
    ) -> (
        gpui::Entity<super::Tty7App>,
        gpui::VisualTestContext,
        Vec<crate::daemon::transport::Stream>,
    ) {
        let (app, mut vcx, first) = harness_with_pane(cx);
        let second = app.update_in(&mut vcx, |app, window, cx| {
            let (view, stream) = crate::terminal::view::quiet_test_pane(2, window, cx);
            app.tabs
                .push(super::Tab::new(Pane::leaf(PaneSlot::Ready(view))));
            let tabs = app
                .tabs
                .iter()
                .zip([1u64, 2])
                .map(|(tab, pane)| TreeTab {
                    hibernated: false,
                    id: tab.tree_id.get(),
                    name: None,
                    group: None,
                    last_auto: None,
                    root: PaneNode::Leaf { pane },
                })
                .collect();
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![WindowView {
                        id: app.workspace,
                        ..WindowView::default()
                    }],
                    active: None,
                },
            );
            crate::ui::tree_sync::prime_for_test(cx, app.workspace, tabs);
            stream
        });
        (app, vcx, vec![first, second])
    }

    fn queued_closes(
        app: &super::Tty7App,
        cx: &mut gpui::App,
    ) -> Vec<tty7_core::core::machine::TabId> {
        use tty7_core::daemon::control::ControlRequest;
        crate::ui::tree_sync::queued_for_test(cx, app.workspace)
            .into_iter()
            .filter_map(|op| match op {
                ControlRequest::TabClose { tab, .. } => Some(tab),
                _ => None,
            })
            .collect()
    }

    /// Restart Server empties the window and waits out the handoff, and every
    /// delta that lands meanwhile syncs the emptied window. A window missing
    /// its tabs is not a user closing them.
    #[gpui::test]
    fn emptying_the_window_closes_nothing_on_the_machine(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = primed_two_tab_window(cx);
        let closes = app.update_in(&mut vcx, |app, _, cx| {
            app.tabs.clear();
            app.save_session(cx);
            queued_closes(app, cx)
        });
        assert!(
            closes.is_empty(),
            "this is the regression: Restart Server closed all sixteen tabs of a workspace, \
             unremembered, and left their shells running with no tab to hold them"
        );
    }

    #[gpui::test]
    fn closing_a_tab_closes_it_and_only_it_on_the_machine(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = primed_two_tab_window(cx);
        let (closed, closes) = app.update_in(&mut vcx, |app, window, cx| {
            let closed = app.tabs[1].tree_id.get();
            app.close_tab_inner(1, true, window, cx);
            (closed, queued_closes(app, cx))
        });
        assert_eq!(closes, vec![closed]);
    }

    /// A closed chip is drawn once more, shrinking out of the row, so the strip
    /// closes the gap instead of snapping it shut. It leaves with the width it
    /// had on its last painted frame — the model forgets the tab immediately.
    #[gpui::test]
    fn a_closed_chip_leaves_on_the_spring_and_is_dropped_after_the_beat(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = primed_two_tab_window(cx);
        // Chips are only drawn with the bar along the top; with the rail up the
        // strip is the sidebar's and has nothing of its own to measure.
        vcx.update(|_, cx| {
            cx.global_mut::<crate::core::config::Config>()
                .tab_bar_position = crate::core::config::TabBarPosition::Top;
        });
        vcx.run_until_parked();

        let drawn = app.update_in(&mut vcx, |app, _, _| {
            app.strip_slots
                .borrow()
                .get(1)
                .map(|bounds| f32::from(bounds.size.width))
                .unwrap_or(0.)
        });
        assert!(drawn > 0., "the strip drew no chip to measure: {drawn}");

        let exit = app.update_in(&mut vcx, |app, window, cx| {
            app.chip_motion_for_test.set(Some(true));
            app.close_tab_inner(1, true, window, cx);
            assert_eq!(app.tabs.len(), 1, "the tab itself is gone at once");
            app.chip_exit.as_ref().map(|exit| (exit.index, exit.width))
        });
        assert_eq!(
            exit,
            Some((1, drawn)),
            "the chip should still be drawn, at the width it left with"
        );
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("chip-exit").is_some(),
            "the last chip of the row has nowhere to be pushed from, but it is still drawn"
        );

        cx.executor()
            .advance_clock(std::time::Duration::from_millis(
                crate::ui::tab_strip::CHIP_OUT_MS + 16,
            ));
        cx.run_until_parked();
        let left_over = app.update_in(&mut vcx, |app, _, _| app.chip_exit.is_some());
        assert!(
            !left_over,
            "the chip should be dropped once the beat is over"
        );
        assert!(
            vcx.debug_bounds("chip-exit").is_none(),
            "and it should stop being drawn, not just stop being remembered"
        );
    }

    /// A chip closed from the middle of the row is still drawn, in the place
    /// it held, so the chips after it close the gap by laying out again rather
    /// than by each of them running a slide of its own.
    #[gpui::test]
    fn a_chip_closed_from_the_middle_is_still_drawn_in_its_place(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 3);
        vcx.update(|_, cx| {
            cx.global_mut::<crate::core::config::Config>()
                .tab_bar_position = crate::core::config::TabBarPosition::Top;
        });
        vcx.run_until_parked();

        let (before, exit) = app.update_in(&mut vcx, |app, window, cx| {
            let before = app
                .strip_slots
                .borrow()
                .get(1)
                .map(|bounds| (f32::from(bounds.origin.x), f32::from(bounds.size.width)));
            app.chip_motion_for_test.set(Some(true));
            app.close_tab_inner(1, true, window, cx);
            assert_eq!(app.tabs.len(), 2);
            let exit = app.chip_exit.as_ref().map(|exit| (exit.index, exit.width));
            (before, exit)
        });
        let Some((was_at, was_wide)) = before else {
            panic!("the strip drew no chip to measure");
        };
        assert_eq!(
            exit,
            Some((1, was_wide)),
            "the chip that left is the one the row just closed, at its own width"
        );
        vcx.run_until_parked();

        let ghost = vcx
            .debug_bounds("chip-exit")
            .expect("a chip closed from the middle is drawn in the gap it left");
        assert!(
            (ghost.origin.x.as_f32() - was_at).abs() < 0.5,
            "the ghost stands where the chip stood: {} vs {was_at}",
            ghost.origin.x
        );
    }

    /// Two closes in one update — two shells exiting together, both reached
    /// through `on_child_exited` — are each drawn with their own width. The
    /// second close indexes the row the first one just shortened, so it reads
    /// a slot the first chip is still standing in unless the slot goes with it.
    #[gpui::test]
    fn two_chips_closed_in_one_update_each_leave_with_their_own_width(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 4);
        vcx.update(|_, cx| {
            cx.global_mut::<crate::core::config::Config>()
                .tab_bar_position = crate::core::config::TabBarPosition::Top;
        });
        // The two chips can only be told apart by their width, so one of them
        // is given a label the others cannot wear.
        app.update_in(&mut vcx, |app, _, cx| {
            app.tabs[2].name = Some("a name long enough to widen the chip it names".into());
            cx.notify();
        });
        vcx.run_until_parked();

        let (first, second) = app.update_in(&mut vcx, |app, _, _| {
            let slots = app.strip_slots.borrow();
            let width = |index: usize| {
                slots
                    .get(index)
                    .map(|bounds| f32::from(bounds.size.width))
                    .unwrap_or(0.)
            };
            (width(1), width(2))
        });
        assert!(
            first > 0. && second > 0.,
            "the strip drew no chips: {first}, {second}"
        );
        assert_ne!(
            first, second,
            "the two chips have to differ in width for this to prove anything"
        );

        let exit = app.update_in(&mut vcx, |app, window, cx| {
            app.chip_motion_for_test.set(Some(true));
            // The tab at 2 moves to 1 when the one before it goes, which is
            // the index `on_child_exited` closes by on its way round.
            app.close_tab_inner(1, true, window, cx);
            app.close_tab_inner(1, true, window, cx);
            assert_eq!(app.tabs.len(), 2);
            app.chip_exit.as_ref().map(|exit| (exit.index, exit.width))
        });
        assert_eq!(
            exit,
            Some((1, second)),
            "the second chip leaves at its own width, not at the width of the one that went before it"
        );
    }

    /// Closing a chip from under the pointer keeps the surface the pointer was
    /// asking for. An inactive chip is clear until it is hovered, and the × that
    /// closes it sits inside the chip: a ghost that went clear on the frame the
    /// pointer is still standing on it would read as two motions, not one.
    #[gpui::test]
    fn a_chip_closed_under_the_pointer_keeps_its_hover_surface(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 3);
        vcx.update(|_, cx| {
            cx.global_mut::<crate::core::config::Config>()
                .tab_bar_position = crate::core::config::TabBarPosition::Top;
        });
        vcx.run_until_parked();

        let on_chip = app
            .update_in(&mut vcx, |app, _, _| {
                app.strip_slots
                    .borrow()
                    .get(1)
                    .map(|bounds| bounds.center())
            })
            .expect("the strip drew no chip to hover");
        vcx.simulate_mouse_move(on_chip, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        let exit = app.update_in(&mut vcx, |app, window, cx| {
            app.chip_motion_for_test.set(Some(true));
            app.close_tab_inner(1, true, window, cx);
            app.chip_exit
                .as_ref()
                .map(|exit| (exit.active, exit.hovered))
        });
        assert_eq!(
            exit,
            Some((false, true)),
            "an inactive chip closed under the pointer keeps its hover surface"
        );

        // The pointer away from the row: the same chip leaves clear.
        vcx.simulate_mouse_move(
            gpui::point(gpui::px(1.), gpui::px(1.)),
            None,
            gpui::Modifiers::none(),
        );
        vcx.run_until_parked();
        let exit = app.update_in(&mut vcx, |app, window, cx| {
            app.close_tab_inner(1, true, window, cx);
            app.chip_exit
                .as_ref()
                .map(|exit| (exit.active, exit.hovered))
        });
        assert_eq!(
            exit,
            Some((false, false)),
            "a chip closed with the pointer elsewhere has no surface to keep"
        );
    }

    #[gpui::test]
    fn a_pure_native_ssh_tab_is_invisible_to_the_tree_not_held(cx: &mut TestAppContext) {
        let (app, mut vcx, _remote_pane_stream) = harness_with_pane(cx);

        let remote = WindowView::on_remote(RemoteRef::new(
            RemoteTarget::Alias {
                alias: "build-box".into(),
            },
            WorkspaceId::new(),
        ));
        let remote_id = remote.id;
        let _ssh_stream = app.update_in(&mut vcx, |app, window, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            app.workspace = remote_id;
            let (ssh_view, stream) = crate::terminal::view::quiet_test_ssh_pane(2, window, cx);
            app.tabs
                .push(super::Tab::new(Pane::leaf(PaneSlot::Ready(ssh_view))));
            stream
        });

        let (desired, _active, held) = app.update_in(&mut vcx, |app, _, cx| {
            crate::ui::tree_sync::desired_tabs(app, cx)
        });
        assert_eq!(
            desired.len(),
            1,
            "only the remote-backed tab can be named in the machine's tree"
        );
        assert!(
            held.is_empty(),
            "the pure-SSH tab is permanently invisible, not held — holding it \
             would freeze ordering and active-tab sync for the whole window"
        );
    }
}

#[cfg(test)]
mod keybinding_gpui_tests {
    use super::test_window::harness;
    use crate::core::config::Config;
    use crate::ui::app::Tty7App;
    use crate::ui::settings::SettingsSection;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn begin_capture(app: &Entity<Tty7App>, vcx: &mut VisualTestContext, action: &str) {
        let action = action.to_string();
        app.update_in(vcx, |app, window, cx| {
            app.toggle_settings(window, cx);
            app.select_settings_section(SettingsSection::Keybindings, cx);
            app.start_recording_key(action, window, cx);
        });
    }

    /// Waits for `action`'s entry in config to read `expected` — compared as the
    /// JSON the file gets, since that is what the reader of `config.json` sees.
    fn wait_for_binding(vcx: &mut VisualTestContext, action: &str, expected: serde_json::Value) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.background_executor.run_until_parked();
            let got = vcx.update(|_, cx| {
                serde_json::to_value(cx.global::<Config>().keybindings.get(action))
                    .expect("a binding serializes")
            });
            if got == expected {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "binding for {action} never became {expected:?} (last {got:?})"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[gpui::test]
    fn recording_a_shortcut_writes_the_override_and_ends_capture(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        begin_capture(&app, &mut vcx, "NewTab");
        vcx.simulate_keystrokes("secondary-shift-n");
        // A list, because recording a shortcut on the Settings page *sets* it:
        // the row showed one chord and now shows another. A bare string in
        // config adds a chord beside the default (#868), which is not what
        // the person at the row just did.
        wait_for_binding(&mut vcx, "NewTab", serde_json::json!(["secondary-shift-n"]));

        let recording = app.update_in(&mut vcx, |app, _, _| {
            app.active_settings().map(|s| s.recording.is_some())
        });
        assert_eq!(
            recording,
            Some(false),
            "capture should end after committing"
        );
    }

    #[gpui::test]
    fn recording_a_two_chord_sequence_writes_the_full_spec(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        begin_capture(&app, &mut vcx, "CloseActiveTab");
        vcx.simulate_keystrokes("secondary-b");
        vcx.simulate_keystrokes("x");
        wait_for_binding(
            &mut vcx,
            "CloseActiveTab",
            serde_json::json!(["secondary-b x"]),
        );
    }

    #[gpui::test]
    fn recording_a_chord_another_action_also_has_takes_only_that_chord(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().keybindings = serde_json::from_value(serde_json::json!({
                "NextTab": ["ctrl-tab", "secondary-alt-n"],
            }))
            .expect("the binding loads");
            crate::ui::keymap::rebind(cx);
        });
        begin_capture(&app, &mut vcx, "NewTab");
        vcx.simulate_keystrokes("secondary-alt-n");
        wait_for_binding(&mut vcx, "NewTab", serde_json::json!(["secondary-alt-n"]));
        // Emptying the other action was right when an action had one chord.
        // With two, it would take Ctrl+Tab away as well, for a keystroke that
        // was never on it.
        wait_for_binding(&mut vcx, "NextTab", serde_json::json!(["ctrl-tab"]));
    }

    #[gpui::test]
    fn recording_an_extra_default_chord_displaces_its_owner(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        begin_capture(&app, &mut vcx, "NewTab");
        vcx.simulate_keystrokes("alt-enter");
        wait_for_binding(&mut vcx, "NewTab", serde_json::json!(["alt-enter"]));
        wait_for_binding(&mut vcx, "InsertNewline", serde_json::json!([]));

        let note = app.update_in(&mut vcx, |app, _, _| {
            app.active_settings().and_then(|s| s.rebinding_note.clone())
        });
        assert!(
            note.as_deref()
                .is_some_and(|n| n.contains("Insert Newline")),
            "the takeover note must name the action that lost the chord (got {note:?})"
        );
    }

    /// #901, the half that happens in the UI: Alt+1…9 belongs to vim, and the
    /// only gesture in the app that looks like "take this shortcut away" used
    /// to *reset* the row instead — a no-op on a row nobody had overridden,
    /// so the default appeared to restore itself however many times it was
    /// pressed.
    #[gpui::test]
    fn backspace_on_a_row_unbinds_the_action_rather_than_restoring_its_default(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx) = harness(cx);
        let shipped = vcx
            .update(|_, cx| crate::ui::keymap::effective_key("ActivateTab1", cx))
            .expect("Go to Tab 1 ships with a chord");

        begin_capture(&app, &mut vcx, "ActivateTab1");
        vcx.simulate_keystrokes("backspace");
        wait_for_binding(&mut vcx, "ActivateTab1", serde_json::json!([]));

        vcx.update(|_, cx| {
            assert_eq!(
                crate::ui::keymap::effective_key("ActivateTab1", cx),
                None,
                "the row has no chord left to show"
            );
            let typed = [gpui::Keystroke::parse(&shipped).expect("the chord parses")];
            let context = [gpui::KeyContext::parse("Terminal").expect("the context parses")];
            assert!(
                cx.key_bindings()
                    .borrow()
                    .bindings_for_input(&typed, &context)
                    .0
                    .is_empty(),
                "{shipped} must reach the terminal now, not the tab switcher"
            );
        });

        // Reversible, and by the button that is already on the row: an
        // overridden action — unbound counts — shows **Reset**.
        app.update_in(&mut vcx, |app, _, cx| {
            app.reset_keybinding("ActivateTab1".to_string(), cx)
        });
        vcx.update(|_, cx| {
            assert_eq!(
                crate::ui::keymap::effective_key("ActivateTab1", cx).as_deref(),
                Some(shipped.as_str()),
                "Reset is the way back to the shipped chord"
            );
        });
    }

    #[gpui::test]
    fn escape_cancels_capture_without_writing(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_settings(window, cx);
            app.select_settings_section(SettingsSection::Keybindings, cx);
            app.start_recording_key("NewTab".to_string(), window, cx);
        });
        vcx.simulate_keystrokes("escape");
        vcx.background_executor.run_until_parked();

        let stored = vcx.update(|_, cx| cx.global::<Config>().keybindings.contains_key("NewTab"));
        assert!(!stored, "Esc must not persist a binding");
        let recording = app.update_in(&mut vcx, |app, _, _| {
            app.active_settings().map(|s| s.recording.is_some())
        });
        assert_eq!(recording, Some(false));
    }
}

#[cfg(test)]
mod ui_font_gpui_tests {
    use super::test_window::harness;
    use crate::core::config::Config;
    use crate::ui::settings::ui_font_default_label;
    use gpui::TestAppContext;
    use gpui_component::Theme;

    /// Picking a face and picking Default back are the same rule read in both
    /// directions. Only one of them used to be spelled: the chrome took the
    /// pick, but clearing it wrote `None` to `config.json` and left the window
    /// in the old face until the next launch — a saved setting that looked
    /// like it had applied instantly and had not.
    #[gpui::test]
    fn clearing_the_interface_font_puts_the_stock_face_back(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        let stock = vcx.update(|_, cx| Theme::global(cx).font_family.clone());

        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_ui_font_family("Courier".to_string(), window, cx);
        });
        vcx.update(|_, cx| {
            assert_eq!(
                cx.global::<Config>().ui_font_family.as_deref(),
                Some("Courier")
            );
            assert_eq!(Theme::global(cx).font_family.as_ref(), "Courier");
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_ui_font_family(ui_font_default_label().to_string(), window, cx);
        });
        vcx.update(|_, cx| {
            assert_eq!(cx.global::<Config>().ui_font_family, None);
            assert_eq!(
                Theme::global(cx).font_family,
                stock,
                "Default has to hand the interface back to the system face"
            );
        });
    }
}

#[cfg(test)]
mod sidebar_font_gpui_tests {
    use super::test_window::harness;
    use crate::core::config::Config;
    use crate::ui::settings::ui_font_default_label;
    use gpui::TestAppContext;
    use gpui_component::Theme;

    #[gpui::test]
    fn sidebar_edits_and_reset_leave_interface_terminal_and_rem_untouched(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        let (stock, rem, terminal, terminal_size) = app.update_in(&mut vcx, |app, window, cx| {
            (
                crate::ui::theme::stock_ui_font(cx),
                window.rem_size(),
                app.font_family.clone(),
                app.font_size,
            )
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_sidebar_font_family("Courier New".into(), cx);
            app.set_sidebar_font_size(24., cx);
            assert_eq!(window.rem_size(), rem);
            assert_eq!(Theme::global(cx).font_family, stock);
            assert_eq!(app.font_family, terminal);
            assert_eq!(app.font_size, terminal_size);
            app.commit_ui_font_family("Arial".into(), window, cx);
            app.set_ui_font_size(20., cx);
            assert_eq!(
                cx.global::<Config>().sidebar_font_family.as_deref(),
                Some("Courier New")
            );
            assert_eq!(app.sidebar_font_size(cx), 24.);
            assert_eq!(crate::ui::theme::stock_ui_font(cx), stock);
            app.commit_sidebar_font_family(ui_font_default_label().into(), cx);
            app.reset_sidebar_font_size(cx);
            assert_eq!(cx.global::<Config>().sidebar_font_family, None);
            assert_eq!(app.sidebar_font_size(cx), 16.);
            assert_eq!(Theme::global(cx).font_family.as_ref(), "Arial");
            assert_eq!(app.ui_font_size(cx), 20.);
        });
    }

    #[gpui::test]
    fn sidebar_settings_are_shared_by_two_windows(cx: &mut TestAppContext) {
        let (first, mut first_cx) = harness(cx);
        let (second, mut second_cx) = harness(cx);
        first.update_in(&mut first_cx, |app, _, cx| {
            app.commit_sidebar_font_family("Courier New".into(), cx);
            app.set_sidebar_font_size(23., cx);
        });
        second_cx.run_until_parked();
        second.update_in(&mut second_cx, |app, _, cx| {
            assert_eq!(app.sidebar_font_size(cx), 23.);
            assert_eq!(
                cx.global::<Config>().sidebar_font_family.as_deref(),
                Some("Courier New")
            );
            app.reset_sidebar_font_size(cx);
        });
        first_cx.run_until_parked();
        first.update_in(&mut first_cx, |app, _, cx| {
            assert_eq!(app.sidebar_font_size(cx), 16.)
        });
    }
}

#[cfg(test)]
mod restart_server_gpui_tests {
    use crate::core::config::Config;
    use crate::core::session::Session;
    use crate::ui::app::Tty7App;
    use gpui::{AppContext, TestAppContext};

    /// Clicking Restart Server made the whole app disappear.
    ///
    /// The work that puts the window back together after the restart ends by
    /// rebuilding every local window from the machine tree, and the first thing
    /// that rebuild asks each window is which tabs it is showing — which it
    /// reads back out of the window registry. Run from inside `update_in` on
    /// this window's own entity, the first window it reaches for is the one the
    /// closure already holds leased, and gpui answers a double lease by
    /// panicking, which on the main thread is the process.
    ///
    /// Driven through `settle_after_restart` with a restart that "succeeded",
    /// because the crash is in the part that runs either way, not in the
    /// restart itself.
    #[gpui::test]
    async fn settling_after_a_restart_does_not_lease_the_window_twice(cx: &mut TestAppContext) {
        crate::core::config::pin_test_config_dir();
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Config::default());
            crate::ui::keymap::init(cx);
            crate::ui::windows::WindowRegistry::init(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| Tty7App::with_session(None, Some(Session::default()), window, cx));
            gpui_component::Root::new(app, window, cx)
        });
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<Tty7App>()
                    .ok()
                    .expect("window root wraps a Tty7App")
            })
            .unwrap();

        // Registered the way an opened window registers itself: without this
        // the rebuild finds no window to ask and never reaches for the entity,
        // which is the whole thing under test.
        let handle = window.into();
        let weak = app.downgrade();
        app.update(cx, |app, cx| {
            crate::ui::windows::WindowRegistry::register(cx, app.workspace, handle, weak);
        });

        Tty7App::settle_after_restart(app.downgrade(), Ok(()), &mut cx.to_async()).await;

        assert!(
            app.update(cx, |app, _| app.startup_error.is_none()),
            "a restart reported as successful must not leave an error banner"
        );
    }
}

#[cfg(test)]
mod shell_menu_gpui_tests {
    use crate::core::config::Config;
    use crate::core::session::{
        RemoteRef, RemoteTarget, Session, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
    };
    use crate::ui::app::Tty7App;
    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};

    fn harness(cx: &mut TestAppContext) -> (Entity<Tty7App>, VisualTestContext) {
        crate::core::config::pin_test_config_dir();
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Config::default());
            crate::ui::keymap::init(cx);
            crate::ui::windows::WindowRegistry::init(cx);
            #[cfg(target_os = "windows")]
            crate::ui::agent_ask_center::init(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| Tty7App::with_session(None, Some(Session::default()), window, cx));
            gpui_component::Root::new(app, window, cx)
        });
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<Tty7App>()
                    .ok()
                    .expect("window root wraps a Tty7App")
            })
            .unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        (app, vcx)
    }

    fn pump_until(
        app: &Entity<Tty7App>,
        vcx: &mut VisualTestContext,
        done: impl Fn(&Tty7App) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            vcx.background_executor.run_until_parked();
            if app.update(vcx, |app, _| done(app)) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn a_local_window_lists_this_computers_shells(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        assert!(
            pump_until(&app, &mut vcx, |app| !app.shells.shells.is_empty()),
            "the local probe never landed"
        );
        app.update(&mut vcx, |app, _| {
            assert!(app.shells_host.is_local());
            assert!(
                !app.shells.default_name.is_empty(),
                "the menu has no default to tag"
            );
        });
    }

    #[gpui::test]
    fn an_unreachable_remote_window_offers_no_local_shells(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        assert!(
            pump_until(&app, &mut vcx, |app| !app.shells.shells.is_empty()),
            "the local probe never landed"
        );

        let remote = WindowView::on_remote(RemoteRef::new(
            RemoteTarget::Alias {
                alias: "build-box".into(),
            },
            WorkspaceId::new(),
        ));
        let remote_id = remote.id;
        app.update_in(&mut vcx, |app, window, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            app.switch_workspace(Some(remote_id), window, cx);
        });

        assert!(
            pump_until(&app, &mut vcx, |app| !app.shells_host.is_local()),
            "the window never rebound to the remote machine"
        );
        app.update(&mut vcx, |app, _| {
            assert!(
                app.shells.shells.is_empty(),
                "a remote window must not offer this computer's shells: {:?}",
                app.shells.shells
            );
        });
    }
}

#[cfg(test)]
mod rename_gpui_tests {
    use gpui::TestAppContext;

    use crate::core::session::{WindowView, WindowViews, WorkspaceStore};
    use crate::ui::app::test_window::harness_with_tabs;

    #[gpui::test]
    fn a_rename_box_opens_with_the_caret_after_the_name(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| app.start_rename(0, window, cx));
        vcx.background_executor.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let input = app
                .renaming
                .as_ref()
                .expect("the rename box is up")
                .input
                .clone();
            let state = input.read(cx);
            let value = state.value().to_string();
            assert!(!value.is_empty(), "the box starts on the current name");
            let end = value.len();
            assert_eq!(
                state.selected_range(),
                end..end,
                "typing has to continue {value:?}, not land in front of it"
            );
        });
    }
    #[gpui::test]
    fn a_rename_rides_out_other_tabs_closing_and_the_strip_reordering(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

        app.update_in(&mut vcx, |app, window, cx| {
            app.start_rename(2, window, cx);
            let target = app.tabs[2].tree_id.get();
            let input = app.renaming.as_ref().expect("the box is up").input.clone();
            input.update(cx, |s, cx| s.set_value("mine", window, cx));

            // An unrelated close used to throw the half-typed name away
            // (#598).
            app.close_tab_inner(0, true, window, cx);
            assert!(
                app.renaming.is_some(),
                "closing another tab keeps the rename box"
            );

            // So did a drag-reorder — and the index the commit once landed
            // on had by then drifted onto a different tab.
            let order: Vec<usize> = (0..app.tabs.len()).rev().collect();
            app.apply_tab_order(&order, cx);
            assert!(app.renaming.is_some(), "a reorder keeps the rename box");

            app.commit_rename(window, cx);
            let named: Vec<_> = app
                .tabs
                .iter()
                .filter(|t| t.name.as_deref() == Some("mine"))
                .collect();
            assert_eq!(named.len(), 1, "the name landed on exactly one tab");
            assert_eq!(
                named[0].tree_id.get(),
                target,
                "and that tab is the one the box was opened on"
            );
        });

        // Closing the renaming tab itself still ends the rename.
        app.update_in(&mut vcx, |app, window, cx| {
            app.start_rename(0, window, cx);
            assert!(app.renaming.is_some());
            app.close_tab_inner(0, true, window, cx);
            assert!(app.renaming.is_none(), "losing its own tab closes the box");
        });
    }

    /// In a one-pane tab the header *is* the tab's title, so a pane name left
    /// over from a split is superseded by the tab's name — including when the
    /// box is emptied, which has to hand the header back to its program.
    #[gpui::test]
    fn clearing_a_single_pane_tabs_name_also_clears_the_panes_own(cx: &mut TestAppContext) {
        // Remembering a name saves, and a test has no business writing the
        // real views file.
        let _ = tty7_core::core::config::set_config_dir(
            std::env::temp_dir().join(format!("tty7-rename-test-{}", std::process::id())),
        );
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let (pane, workspace, pane_id) = app.read_with(&vcx, |app, cx| {
            let pane = app.tabs[0]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned())
                .expect("the tab has a live pane");
            (pane.clone(), app.workspace, pane.read(cx).pane_id)
        });
        app.update(&mut vcx, |app, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![WindowView {
                        id: workspace,
                        ..WindowView::default()
                    }],
                    active: Some(workspace),
                },
            );
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.start_pane_rename(0, pane.entity_id(), "old".into(), window, cx);
            let input = app.renaming.as_ref().expect("the box is up").input.clone();
            input.update(cx, |state, cx| state.set_value("backend", window, cx));
            app.commit_rename(window, cx);
            assert_eq!(pane.read(cx).custom_title(), Some("backend"));
            assert_eq!(
                WorkspaceStore::pane_title(cx, workspace, tty7_core::host::HostId::LOCAL, pane_id)
                    .as_deref(),
                Some("backend"),
                "the name is remembered for the pane it was typed over"
            );
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.start_rename(0, window, cx);
            let input = app.renaming.as_ref().expect("the box is up").input.clone();
            input.update(cx, |state, cx| state.set_value("", window, cx));
            app.commit_rename(window, cx);
        });

        app.update(&mut vcx, |app, cx| {
            assert_eq!(
                pane.read(cx).custom_title(),
                None,
                "an emptied box clears the pane name the header was showing"
            );
            assert!(app.tabs[0].name.is_none());
            assert_eq!(
                WorkspaceStore::pane_title(cx, workspace, tty7_core::host::HostId::LOCAL, pane_id),
                None,
                "and the remembered copy goes with it"
            );
        });
    }

    /// One tab prints its name in the strip, the rail and the single pane's
    /// header. The rename box belongs only to the surface that opened it.
    #[gpui::test]
    fn only_the_opening_surface_owns_the_rename_box(cx: &mut TestAppContext) {
        use super::RenameSurface;

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let pane = app.read_with(&vcx, |app, _| {
            app.tabs[0].pane.first_leaf().expect("pane").entity_id()
        });
        app.update_in(&mut vcx, |app, window, cx| {
            let tab = app.tabs[0].tree_id.get();

            app.start_rename(0, window, cx);
            let r = app.renaming.as_ref().expect("strip rename");
            assert!(r.on_tab_strip());
            assert!(!r.on_sidebar());
            assert!(!r.on_pane_header(tab, pane, true, false));

            app.start_rename_on(0, RenameSurface::Sidebar, "rail".into(), window, cx);
            let r = app.renaming.as_ref().expect("sidebar rename");
            assert!(r.on_sidebar());
            assert!(!r.on_tab_strip());
            assert!(!r.on_pane_header(tab, pane, true, false));

            app.start_rename_on(
                0,
                RenameSurface::PaneHeader(pane),
                "header".into(),
                window,
                cx,
            );
            let r = app.renaming.as_ref().expect("header rename");
            assert!(r.on_pane_header(tab, pane, true, false));
            assert!(!r.on_pane_header(tab, pane, true, true));
            assert!(!r.on_sidebar());

            app.start_pane_rename(0, pane, "pane".into(), window, cx);
            let r = app.renaming.as_ref().expect("split pane rename");
            assert!(r.on_pane_header(tab, pane, true, true));
            assert!(!r.on_tab_strip());
            assert!(!r.on_sidebar());
        });
    }

    /// The rail row and the single pane's header must not disagree by one
    /// keystroke: both print the draft while it is still being typed.
    #[gpui::test]
    fn a_draft_name_prints_on_both_surfaces(cx: &mut TestAppContext) {
        use super::RenameSurface;

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.start_rename_on(0, RenameSurface::Sidebar, "seed".into(), window, cx);
            let input = app.renaming.as_ref().expect("the box is up").input.clone();
            input.update(cx, |state, cx| state.set_value("api", window, cx));

            let slot = app.tabs[0].pane.first_leaf().expect("pane");
            assert_eq!(app.sidebar_titles(window, cx)[0].0, "api");
            assert_eq!(app.pane_header_title(&slot, 0, false, cx), "api");

            app.commit_rename(window, cx);
            assert_eq!(app.tabs[0].name.as_deref(), Some("api"));
            assert_eq!(app.sidebar_titles(window, cx)[0].0, "api");
            assert_eq!(app.pane_header_title(&slot, 0, false, cx), "api");
        });
    }
}

// The output gate: a pane repaints on PTY output only while it is on screen.
// `Tty7App::render` declares the terminal tab's panes displayed each frame and
// everything else hidden; a pane nobody has declared — or whose id nobody
// registered — must err toward displayed, because the failure direction that
// matters is a visible pane that stops repainting.
#[cfg(test)]
mod displayed_gpui_tests {
    use gpui::TestAppContext;

    use crate::terminal::view::{declare_displayed, displayed_for_test, quiet_test_pane};
    use crate::ui::app::test_window::{draw_frames, harness_with_tabs};

    fn pane_id(app: &super::Tty7App, tab: usize) -> gpui::EntityId {
        app.tabs[tab]
            .pane
            .first_leaf()
            .expect("tab has a pane")
            .entity_id()
    }

    #[gpui::test]
    fn the_output_gate_follows_the_terminal_after_the_selection_frame(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update_in(&mut vcx, |app, window, cx| {
            let (front, back) = (pane_id(app, 0), pane_id(app, 1));

            app.declare_displayed_panes(cx);
            assert_eq!(
                displayed_for_test(cx, front),
                Some(true),
                "the active tab's pane repaints on output"
            );
            assert_eq!(
                displayed_for_test(cx, back),
                Some(false),
                "a background tab's pane stays out of the frame loop"
            );

            app.activate(1, window, cx);
            // The click's frame is the selection's: the outgoing terminal is
            // still the one on screen, so it is still the one being fed.
            app.declare_displayed_panes(cx);
            assert_eq!(app.active, 1, "the selection moved on the click");
            assert_eq!(app.terminal_tab_index(), 0, "the grid did not");
            assert_eq!(
                displayed_for_test(cx, front),
                Some(true),
                "the frame the click is owed still draws the old grid"
            );
            assert_eq!(displayed_for_test(cx, back), Some(false));
        });

        // One frame later the handover completes: the gate and the grid move
        // together, and the tab that was clicked is the one that paints.
        draw_frames(&mut vcx, 2);
        app.update(&mut vcx, |app, cx| {
            let (front, back) = (pane_id(app, 0), pane_id(app, 1));
            assert_eq!(app.terminal_tab_index(), 1, "the terminal followed");
            app.declare_displayed_panes(cx);
            assert_eq!(displayed_for_test(cx, front), Some(false));
            assert_eq!(
                displayed_for_test(cx, back),
                Some(true),
                "the new tab owns the frame loop once it is on screen"
            );
        });
    }

    #[gpui::test]
    fn returning_to_the_visible_terminal_still_queues_the_tail(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(1, window, cx);
        });
        draw_frames(&mut vcx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.terminal_tab_index(), 1);
            app.activate(0, window, cx);
            app.activate(1, window, cx);
        });
        draw_frames(&mut vcx, 1);
        app.update_in(&mut vcx, |app, _, _| {
            assert_eq!(app.terminal_tab_index(), 1);
            assert!(app.activate_tail_pending);
        });
    }

    /// A burst of clicks lands on the tab chosen last, and costs one handover:
    /// every click restarts the same one-frame countdown instead of queueing a
    /// terminal switch of its own.
    #[gpui::test]
    fn a_burst_of_clicks_hands_over_only_the_last_tab(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        vcx.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(1, window, cx);
            app.activate(2, window, cx);
            app.activate(1, window, cx);
            assert_eq!(app.active, 1, "the last click holds the selection");
            assert_eq!(
                app.terminal_tab_index(),
                0,
                "and no terminal has been built for any of them yet"
            );
            assert_eq!(app.terminal_activation_frames_left, Some(1));
        });

        draw_frames(&mut vcx, 2);
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.active, 1);
            assert_eq!(
                app.terminal_tab_index(),
                1,
                "only the tab the user stopped on was handed over"
            );
            assert_eq!(app.terminal_activation_frames_left, None);
        });
    }

    /// A click on a tab owes the frame its highlight and nothing else. The
    /// terminal's grid is the next frame's; the work that can be slower still
    /// — the diff overlay, the history, the file tree's roots, the session
    /// write — waits for the frame after the terminal.
    #[gpui::test]
    fn activating_a_tab_leaves_its_slow_work_for_after_the_handover(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(1, window, cx);
            assert_eq!(app.active, 1, "the highlight is this frame's");
            assert_eq!(
                app.terminal_activation_frames_left,
                Some(1),
                "the terminal is the next frame's"
            );
            assert!(
                !app.activate_tail_pending,
                "and the slow half has not been queued at all yet"
            );
        });

        draw_frames(&mut vcx, 1);
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.terminal_tab_index(), 1, "the handover landed");
            assert_eq!(app.terminal_activation_frames_left, None);
            assert!(
                app.activate_tail_pending,
                "and the rest is waiting on the frame after the terminal"
            );
        });
    }

    #[gpui::test]
    fn a_pane_nobody_declared_counts_as_displayed(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let _orphan = app.update_in(&mut vcx, |app, window, cx| {
            // A pane that exists but sits in no tab — the shape of every
            // "path that never declares": it registers as displayed and a
            // declaration pass over the app's own tabs leaves it alone.
            let (view, stream) = quiet_test_pane(99, window, cx);
            let orphan = view.entity_id();
            assert_eq!(
                displayed_for_test(cx, orphan),
                Some(true),
                "a fresh pane defaults to displayed"
            );

            app.declare_displayed_panes(cx);
            assert_eq!(
                displayed_for_test(cx, orphan),
                Some(true),
                "declaring only speaks about panes the app holds"
            );

            // An id nobody registered is declared into the void, not
            // inserted: the registry only ever holds live panes' flags.
            let ghost = gpui::EntityId::from(u64::MAX);
            declare_displayed(cx, [(ghost, false)]);
            assert_eq!(displayed_for_test(cx, ghost), None);

            (view, stream)
        });
    }

    #[gpui::test]
    fn a_released_pane_leaves_the_registry(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let back = app.update_in(&mut vcx, |app, _window, _cx| {
            let back = pane_id(app, 1);
            app.tabs.remove(1);
            back
        });
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(
                displayed_for_test(cx, back),
                None,
                "a closed pane's flag does not outlive it"
            );
        });
    }
}

// Zoom is a tab's view state: it rides with the tab across a switch, while a
// layout change (drag, split, close) still clears it.
#[cfg(test)]
mod zoom_gpui_tests {
    use gpui::TestAppContext;

    use crate::ui::app::test_window::harness_with_tabs;

    #[gpui::test]
    fn a_tabs_zoom_survives_a_round_trip_to_another_tab(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update_in(&mut vcx, |app, window, cx| {
            let leaf = app.tabs[0]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned())
                .expect("tab 0 has a pane");
            app.maximized = Some(leaf.clone());

            app.activate(1, window, cx);
            assert!(app.maximized.is_none(), "tab 1 never zoomed anything");

            app.activate(0, window, cx);
            assert_eq!(
                app.maximized.as_ref().map(|l| l.entity_id()),
                Some(leaf.entity_id()),
                "tab 0's zoom is still where it was left (#599)"
            );

            // A zoom stashed for a pane that is no longer in the tab does not
            // come back — it exited (or was closed) while the tab was away.
            app.maximized = Some(leaf.clone());
            app.activate(1, window, cx);
            app.tabs[0].zoomed = Some(leaf);
            app.tabs[0].pane =
                crate::ui::pane::Pane::leaf(app.tabs[1].pane.first_leaf().expect("a donor leaf"));
            app.activate(0, window, cx);
            assert!(
                app.maximized.is_none(),
                "a stashed zoom whose pane is gone stays gone"
            );
        });
    }

    /// The mark the chrome wears (#752) has to go out again by every road the
    /// zoom itself leaves by, and it has to name the right tab while several
    /// tabs are each holding one.
    #[gpui::test]
    fn the_zoom_mark_is_on_whichever_tabs_are_hiding_panes(cx: &mut TestAppContext) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

        app.update_in(&mut vcx, |app, window, cx| {
            // A zoom only hides something where there is a sibling to hide, so
            // tabs 0 and 1 get a second pane and tab 2 stays single.
            let mut held = Vec::new();
            for tab in 0..2 {
                let (view, stream) = quiet_test_pane(90 + tab as u64, window, cx);
                held.push(stream);
                let first = app.tabs[tab].pane.first_leaf().expect("tab has a pane");
                app.tabs[tab].pane = Pane::split_node(
                    gpui::Axis::Horizontal,
                    0.5,
                    Pane::leaf(first),
                    Pane::leaf(PaneSlot::Ready(view)),
                );
            }

            for i in 0..app.tabs.len() {
                assert!(!app.tab_is_zoomed(i), "nothing is zoomed yet");
            }

            // Zooming marks the tab it happened in, and only that one.
            app.toggle_maximize(window, cx);
            assert!(app.tab_is_zoomed(0), "the zoomed tab wears the mark");
            assert!(!app.tab_is_zoomed(1));
            assert!(!app.tab_is_zoomed(2));

            // And un-zooming takes it away again.
            app.toggle_maximize(window, cx);
            assert!(!app.tab_is_zoomed(0), "un-zooming clears the mark");

            // The mark rides with its tab across a switch (#599) — an inactive
            // tab holding a zoom still wears it — and two tabs can wear one at
            // the same time, each reading its own handle.
            app.toggle_maximize(window, cx);
            app.activate(1, window, cx);
            assert!(app.tab_is_zoomed(0), "the parked zoom is still a zoom");
            assert!(!app.tab_is_zoomed(1));
            app.toggle_maximize(window, cx);
            assert!(app.tab_is_zoomed(0) && app.tab_is_zoomed(1));
            assert!(!app.tab_is_zoomed(2), "a single-pane tab hides nothing");

            // A parked zoom naming a pane that has since left the tab is no
            // zoom: it would not come back on a switch, so it is not marked.
            let parked = app.tabs[0].zoomed.clone().expect("tab 0 parked a zoom");
            let elsewhere = app.tabs[2]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned());
            app.tabs[0].zoomed = elsewhere;
            assert!(
                !app.tab_is_zoomed(0),
                "a zoom over a pane this tab does not hold is not marked"
            );
            app.tabs[0].zoomed = Some(parked.clone());
            assert!(app.tab_is_zoomed(0));

            // Nor is a zoom over the last pane standing: its siblings closed
            // while the tab was away, and the tab now looks like — and draws
            // as — an ordinary single pane.
            app.tabs[0].pane = Pane::leaf(PaneSlot::Ready(parked));
            assert!(
                !app.tab_is_zoomed(0),
                "a zoom that covers nothing stops being marked"
            );

            assert!(!app.tab_is_zoomed(9), "there is no tab 9 to mark");
            drop(held);
        });
    }
}

// A test window has no daemon behind it — its socket path is under the pinned
// test config dir and nothing is listening on it — so every forward request
// fails. That is exactly the case these are about: what the panel and the form
// are left holding when the far side does not answer.
#[cfg(test)]
mod managed_forward_gpui_tests {
    use gpui::{Focusable as _, TestAppContext};
    use gpui_component::input::InputState;

    use crate::daemon::protocol::{ForwardStatus, ManagedForward, SshForwardKind};
    use crate::ui::app::test_window::harness_with_tabs;

    fn listening(id: u64) -> ManagedForward {
        ManagedForward {
            id,
            pane_id: 1,
            kind: SshForwardKind::Local,
            bind_host: "127.0.0.1".to_string(),
            bind_port: 8080,
            target_host: "10.0.0.5".to_string(),
            target_port: 80,
            description: None,
            status: ForwardStatus::Listening,
        }
    }

    /// The form had no keyboard contract at all: no Return, no Escape, and it
    /// opened cold, with the caret still in the terminal behind it. Every
    /// sibling form in the app has all three.
    ///
    /// Escape is a `on_key_down` on the form itself and only fires while
    /// something inside it holds focus, so the focus below is what makes both
    /// halves work; the subscriptions are what answer Return. Asserting on
    /// both together is the point — arming one without the other is the state
    /// this test exists to catch.
    #[gpui::test]
    fn opening_the_forward_form_arms_the_keyboard_and_closing_disarms_it(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            assert!(
                app.loopback_panel.mf_subs.is_empty(),
                "nothing is listening before the form is up"
            );

            app.toggle_managed_forward_form(1, window, cx);

            assert_eq!(
                app.loopback_panel.form_pane_id,
                Some(1),
                "the form is up for the pane that asked"
            );
            assert_eq!(
                app.loopback_panel.mf_subs.len(),
                5,
                "Return has to be answered on every box, not just the first"
            );
            assert!(
                app.loopback_panel
                    .mf_bind_host
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "the form opens with the caret in Bind, so Escape reaches it too"
            );

            app.close_managed_forward_form(window, cx);

            assert_eq!(app.loopback_panel.form_pane_id, None);
            assert!(
                app.loopback_panel.mf_subs.is_empty(),
                "a live subscription on a box nothing is showing would answer \
                 Return for a form that is gone"
            );
        });
    }

    #[gpui::test]
    fn an_add_that_never_reaches_the_session_leaves_the_panel_as_it_was(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            app.loopback_panel.managed = vec![listening(1)];
            app.loopback_panel.form_pane_id = Some(1);
            // These three fields are the long form's; without this the short
            // form would read them as the one number it asks for.
            app.loopback_panel.mf_advanced = true;
            let typed: [(&gpui::Entity<InputState>, &str); 3] = [
                (&app.loopback_panel.mf_bind_port, "9000"),
                (&app.loopback_panel.mf_target_host, "127.0.0.1"),
                (&app.loopback_panel.mf_target_port, "22"),
            ];
            for (input, value) in typed {
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }

            app.add_managed_forward(1, window, cx);

            assert_eq!(
                app.loopback_panel.managed.len(),
                1,
                "a request that failed says nothing about the forwards that are up"
            );
            assert!(
                app.loopback_panel.mf_error.is_some(),
                "and the form has to say why the Add did nothing"
            );
            assert_eq!(
                app.loopback_panel.form_pane_id,
                Some(1),
                "the form stays open on what was typed"
            );
        });
    }

    #[gpui::test]
    fn a_save_that_cannot_be_made_leaves_the_rule_it_would_replace_alone(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            app.loopback_panel.managed = vec![listening(1)];
            app.loopback_panel.form_pane_id = Some(1);
            app.loopback_panel.mf_editing = Some(listening(1));
            app.loopback_panel.mf_advanced = true;
            let typed: [(&gpui::Entity<InputState>, &str); 3] = [
                (&app.loopback_panel.mf_bind_port, "8080"),
                (&app.loopback_panel.mf_target_host, "10.0.0.6"),
                (&app.loopback_panel.mf_target_port, "80"),
            ];
            for (input, value) in typed {
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }

            app.add_managed_forward(1, window, cx);

            assert_eq!(
                app.loopback_panel.managed,
                vec![listening(1)],
                "the rule being edited must survive an edit that could not be made"
            );
            assert!(
                app.loopback_panel.mf_editing.is_some(),
                "the form is still editing it"
            );
            assert!(app.loopback_panel.mf_error.is_some());
        });
    }
}

#[cfg(test)]
#[path = "pane_header_tests.rs"]
mod pane_header_tests;

#[cfg(test)]
mod close_window_action_tests {
    use crate::core::actions::CloseWindow;
    use crate::core::config::Config;
    use crate::core::session::Session;
    use crate::ui::app::Tty7App;
    use crate::ui::windows::WindowRegistry;
    use gpui::{AppContext as _, TestAppContext, VisualTestContext};

    /// `CloseWindow` has to close the window, and close it the way the red
    /// button does.
    ///
    /// The action is otherwise all table entries — the `actions!` row, the
    /// keymap slot, the palette command, the Keybindings label — and every one
    /// of those can be in place while the action reaches nothing at all. So
    /// this drives the real dispatch path and then asks two separate
    /// questions: the window is gone from gpui, *and* it left the
    /// `WindowRegistry` on the way out. The second is what makes it the same
    /// close as the native one — `detach_workspace` is where the session is
    /// saved and the workspace is retired, and a `remove_window` that skipped
    /// it would still pass the first assertion while quietly dropping a
    /// window's tabs on the floor.
    #[gpui::test]
    fn dispatching_close_window_takes_the_window_down_with_its_registration(
        cx: &mut TestAppContext,
    ) {
        crate::core::config::pin_test_config_dir();
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_component::init(cx);
            cx.set_global(Config::default());
            crate::ui::keymap::init(cx);
            WindowRegistry::init(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| Tty7App::with_session(None, Some(Session::default()), window, cx));
            gpui_component::Root::new(app, window, cx)
        });
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<Tty7App>()
                    .ok()
                    .expect("window root wraps a Tty7App")
            })
            .unwrap();
        // Registered the way an opened window registers itself; the registry
        // is where the close has to show up, so an unregistered window would
        // make the assertion below pass for the wrong reason.
        let handle = window.into();
        let weak = app.downgrade();
        app.update(cx, |app, cx| {
            WindowRegistry::register(cx, app.workspace, handle, weak);
        });

        let mut vcx = VisualTestContext::from_window(handle, cx);
        vcx.background_executor.run_until_parked();
        assert_eq!(
            vcx.update(|_, cx| WindowRegistry::count(cx)),
            1,
            "the harness starts with exactly the one window"
        );

        vcx.dispatch_action(CloseWindow);
        drop(vcx);

        assert!(
            cx.update(|cx| cx.windows().is_empty()),
            "CloseWindow has to reach `remove_window`; the window is still open"
        );
        assert!(
            cx.update(|cx| WindowRegistry::open_windows(cx).is_empty()),
            "the close has to run the same cleanup the red button runs, \
             which is what takes the window out of the registry"
        );
    }
}

/// #843: which pane a tab comes back to.
#[cfg(test)]
mod tab_focus_memory_tests {
    use super::{Pane, PaneSlot, Tab, remember_leaf_in, replace_leaf_in};
    use crate::ui::pending_pane::{PendingPane, PendingSpawn};
    use gpui::{
        AppContext as _, Axis, BorrowAppContext as _, Context, Entity, IntoElement, Render,
        Styled as _, TestAppContext, Window, div,
    };

    /// A window has to exist for focus to live in, but nothing this file asks
    /// is about what a pane paints.
    struct Blank;
    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    /// A leaf that owns a real focus handle without owning a shell. Focus
    /// tracking asks the slot, not the terminal behind it, so a connecting
    /// pane answers every question here exactly as a running one would — and
    /// connecting panes are watched for focus now too, so this is not a
    /// stand-in for the case under test but one of its cases.
    fn leaf(cx: &mut Context<Blank>) -> Entity<PendingPane> {
        cx.new(|cx| {
            PendingPane::new(
                "test",
                PendingSpawn {
                    workspace: None,
                    working_directory: None,
                    restore_pane: None,
                    shell: None,
                    agent: None,
                    agent_session_id: None,
                    agent_launch_argv: None,
                    owner: None,
                    font_size: 14.,
                },
                cx,
            )
        })
    }

    fn two_pane_tab(a: &Entity<PendingPane>, b: &Entity<PendingPane>) -> Tab {
        Tab::new(Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::Leaf(PaneSlot::Connecting(a.clone())),
            Pane::Leaf(PaneSlot::Connecting(b.clone())),
        ))
    }

    fn one_pane_tab(a: &Entity<PendingPane>) -> Tab {
        Tab::new(Pane::Leaf(PaneSlot::Connecting(a.clone())))
    }

    /// The mechanism behind the report: `remember_active_pane`'s sample asks
    /// which leaf holds focus *at that instant*, and a switch begun with focus
    /// one handle away — the switcher's own search input, a palette closing,
    /// the tab strip — finds no leaf and has nothing to write. This is why the
    /// sample cannot be the only writer, and it is pinned here so that a change
    /// making `focused_leaf` tolerant would have to argue with a test rather
    /// than silently make this fix look unnecessary.
    #[gpui::test]
    fn a_switch_begun_off_the_panes_samples_nothing(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Blank);
        let (a, b, elsewhere) = window
            .update(cx, |_, _, cx| (leaf(cx), leaf(cx), cx.focus_handle()))
            .unwrap();
        let tab = two_pane_tab(&a, &b);

        window
            .update(cx, |_, window, cx| {
                let on_b = b.read(cx).focus_handle.clone();
                window.focus(&on_b, cx);
                assert_eq!(
                    tab.pane.focused_leaf(window, cx).map(|l| l.entity_id()),
                    Some(b.entity_id()),
                    "with focus in the pane the sample would have found it"
                );

                window.focus(&elsewhere, cx);
                assert!(
                    tab.pane.focused_leaf(window, cx).is_none(),
                    "one handle off the pane and the switch-away sample has \
                     nothing to write"
                );
            })
            .unwrap();
    }

    /// So focus-in writes instead, and the tab comes back to the pane focus
    /// was last in even though it had wandered off the panes before the switch
    /// ever started.
    #[gpui::test]
    fn a_tab_comes_back_to_the_pane_focus_was_last_in(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Blank);
        let (a, b) = window.update(cx, |_, _, cx| (leaf(cx), leaf(cx))).unwrap();
        let mut tabs = vec![two_pane_tab(&a, &b)];
        assert_eq!(
            tabs[0].focus_target().map(|l| l.entity_id()),
            Some(a.entity_id()),
            "a tab nobody has worked in yet still opens on its first leaf"
        );

        // The reader clicks into the right-hand pane: focus arrives, and that
        // is the moment the tab is told.
        remember_leaf_in(&mut tabs, b.entity_id());

        // Focus then leaves the panes — the switcher opens, a palette closes —
        // and the tab is switched away from. `remember_active_pane` finds no
        // focused leaf and writes nothing, which is now harmless.
        assert_eq!(
            tabs[0].focus_target().map(|l| l.entity_id()),
            Some(b.entity_id()),
            "#843: the tab has to come back to the pane the reader was in"
        );
    }

    /// A pane dragged into another tab is focused where it lands, so the
    /// arrival has to change that tab's memory and not the one it left — the
    /// reason the tab is found by the leaf rather than taken to be the active
    /// one.
    #[gpui::test]
    fn a_moved_pane_is_remembered_by_the_tab_that_holds_it_now(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Blank);
        let (a, b, c) = window
            .update(cx, |_, _, cx| (leaf(cx), leaf(cx), leaf(cx)))
            .unwrap();
        // Tab 0 is the active one and holds `a`; `b` and `c` live in tab 1.
        let mut tabs = vec![one_pane_tab(&a), two_pane_tab(&b, &c)];

        remember_leaf_in(&mut tabs, c.entity_id());

        assert_eq!(
            tabs[1].focus_target().map(|l| l.entity_id()),
            Some(c.entity_id()),
            "the tab holding the focused pane is the one that remembers it"
        );
        assert_eq!(
            tabs[0].focus_target().map(|l| l.entity_id()),
            Some(a.entity_id()),
            "and no other tab's memory is touched"
        );
    }

    /// A pane that arrives after its slot has gone — a spawn landing on a
    /// closed tab, a leaf killed mid-flight — belongs to no tab, and must not
    /// leave a memory behind for the first tab that happens to be looked at.
    #[gpui::test]
    fn a_leaf_no_tab_holds_is_recorded_nowhere(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Blank);
        let (a, b, gone) = window
            .update(cx, |_, _, cx| (leaf(cx), leaf(cx), leaf(cx)))
            .unwrap();
        let mut tabs = vec![two_pane_tab(&a, &b)];

        remember_leaf_in(&mut tabs, b.entity_id());
        remember_leaf_in(&mut tabs, gone.entity_id());

        assert_eq!(
            tabs[0].focus_target().map(|l| l.entity_id()),
            Some(b.entity_id()),
            "a stranger's arrival leaves the tab's own answer alone"
        );
    }

    /// A pane focused while it was still coming up is remembered under its
    /// *pending* slot, and that id dies the moment the pane lands in its
    /// place. The memory has to come along with the swap, or the landing is
    /// itself what puts the tab back on its first leaf.
    ///
    /// What lands here is another slot rather than a running pane: the swap has
    /// to move an id from one slot to another, and which kind of slot arrived
    /// is no part of the question.
    #[gpui::test]
    fn a_landing_pane_inherits_what_its_pending_slot_was_told(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Blank);
        let (a, connecting, landed, other) = window
            .update(cx, |_, _, cx| (leaf(cx), leaf(cx), leaf(cx), leaf(cx)))
            .unwrap();
        let mut tabs = vec![two_pane_tab(&a, &connecting)];

        // Focus arrives while the pane is still connecting, then the pane it
        // was waiting for lands in that slot.
        remember_leaf_in(&mut tabs, connecting.entity_id());
        replace_leaf_in(
            &mut tabs,
            connecting.entity_id(),
            PaneSlot::Connecting(landed.clone()),
        );

        assert_eq!(
            tabs[0].focus_target().map(|l| l.entity_id()),
            Some(landed.entity_id()),
            "#843: the memory follows the pane, not the slot it arrived in"
        );

        // A landing somewhere else in the tab is not an answer to this
        // question and does not touch it.
        replace_leaf_in(&mut tabs, a.entity_id(), PaneSlot::Connecting(other));
        assert_eq!(
            tabs[0].focus_target().map(|l| l.entity_id()),
            Some(landed.entity_id()),
            "another pane landing leaves the tab's answer alone"
        );
    }

    #[gpui::test]
    fn sidebar_preview_reads_the_remembered_pane_and_uses_its_full_title(cx: &mut TestAppContext) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::app::test_window::harness_with_tabs;

        let (app, mut vcx, _main_streams) = harness_with_tabs(cx, 1);
        let long_title = "Review the sidebar preview in the right split after switching tabs";
        let (id, _split_streams) = app.update_in(&mut vcx, |app, window, cx| {
            let (left, left_stream) = quiet_test_pane(2, window, cx);
            let (right, right_stream) = quiet_test_pane(3, window, cx);
            left.update(cx, |view, _| view.title = "left pane".to_string());
            right.update(cx, |view, _| view.title = long_title.to_string());
            let tab = Tab::new(Pane::split_node(
                Axis::Horizontal,
                0.5,
                Pane::leaf(PaneSlot::Ready(left)),
                Pane::leaf(PaneSlot::Ready(right.clone())),
            ));
            let id = tab.tree_id.get();
            app.tabs.push(tab);
            remember_leaf_in(&mut app.tabs, right.entity_id());
            cx.notify();
            (id, (left_stream, right_stream))
        });
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.active, 0);
            let card = app.preview_content(id, window, cx).unwrap();
            assert_eq!(card.title.as_ref(), long_title);
            assert_eq!(card.panes, 2);
        });
    }

    /// The wiring, end to end. `watch_pane_focus` is the subscription that
    /// writes the record, and a real round trip through `activate` has to come
    /// back to the pane focus last arrived in — with focus off the panes well
    /// before the switch was made, which is the moment the switch-away sample
    /// cannot see (#843).
    #[gpui::test]
    fn a_tab_switch_returns_to_the_pane_focus_arrived_in(cx: &mut TestAppContext) {
        use super::{test_window::harness, watch_pane_focus};
        use crate::terminal::view::quiet_test_pane;

        let (app, mut vcx) = harness(cx);
        let (left, right, elsewhere, _held) = app.update_in(&mut vcx, |app, window, cx| {
            let (left, left_stream) = quiet_test_pane(1, window, cx);
            let (right, right_stream) = quiet_test_pane(2, window, cx);
            let (only, only_stream) = quiet_test_pane(3, window, cx);
            app.tabs.push(Tab::new(Pane::split_node(
                Axis::Horizontal,
                0.5,
                Pane::leaf(PaneSlot::Ready(left.clone())),
                Pane::leaf(PaneSlot::Ready(right.clone())),
            )));
            app.tabs.push(Tab::new(Pane::leaf(PaneSlot::Ready(only))));
            app.active = 0;
            // The subscription every spawn path registers for the pane it
            // built.
            for view in [&left, &right] {
                let handle = view.read(cx).focus_handle.clone();
                watch_pane_focus(&handle, view.entity_id(), window, cx);
            }
            cx.notify();
            (
                left,
                right,
                cx.focus_handle(),
                (left_stream, right_stream, only_stream),
            )
        });
        vcx.background_executor.run_until_parked();

        // The reader clicks into the right-hand pane.
        app.update_in(&mut vcx, |_, window, cx| {
            let handle = right.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        });
        vcx.background_executor.run_until_parked();

        // Focus then leaves the panes altogether — a palette closing, the tab
        // strip, the switcher's own search input — before the tab is left.
        app.update_in(&mut vcx, |_, window, cx| elsewhere.focus(window, cx));
        vcx.background_executor.run_until_parked();

        // The keyboard follows the terminal, which the switch hands over on
        // the frame after the selection paints — so the frame has to be drawn.
        app.update_in(&mut vcx, |app, window, cx| app.activate(1, window, cx));
        super::test_window::draw_frames(&mut vcx, 1);
        app.update_in(&mut vcx, |app, window, cx| app.activate(0, window, cx));
        super::test_window::draw_frames(&mut vcx, 1);

        app.update_in(&mut vcx, |_, window, cx| {
            assert!(
                right.read(cx).focus_handle.is_focused(window),
                "#843: the tab has to come back to the pane the reader was in"
            );
            assert!(
                !left.read(cx).focus_handle.is_focused(window),
                "and not to the first leaf"
            );
        });
    }

    /// A split tab on screen with both panes watched the way every spawn path
    /// watches them, plus a handle off the panes for focus to wander to.
    #[allow(clippy::type_complexity)]
    fn watched_split(
        cx: &mut TestAppContext,
    ) -> (
        Entity<super::Tty7App>,
        gpui::VisualTestContext,
        Entity<crate::terminal::view::TerminalView>,
        Entity<crate::terminal::view::TerminalView>,
        gpui::FocusHandle,
        impl Sized,
    ) {
        use super::{test_window::harness, watch_pane_focus};
        use crate::terminal::view::quiet_test_pane;

        let (app, mut vcx) = harness(cx);
        let (left, right, elsewhere, held) = app.update_in(&mut vcx, |app, window, cx| {
            let (left, left_stream) = quiet_test_pane(1, window, cx);
            let (right, right_stream) = quiet_test_pane(2, window, cx);
            app.tabs.push(Tab::new(Pane::split_node(
                Axis::Horizontal,
                0.5,
                Pane::leaf(PaneSlot::Ready(left.clone())),
                Pane::leaf(PaneSlot::Ready(right.clone())),
            )));
            app.active = 0;
            for view in [&left, &right] {
                let handle = view.read(cx).focus_handle.clone();
                watch_pane_focus(&handle, view.entity_id(), window, cx);
            }
            cx.notify();
            (left, right, cx.focus_handle(), (left_stream, right_stream))
        });
        vcx.background_executor.run_until_parked();
        (app, vcx, left, right, elsewhere, held)
    }

    /// Zoom in on a pane, zoom back out, and the cursor is still in that pane
    /// (#869). The pane being un-zoomed is the answer outright — it is the one
    /// that was on screen to work in — so it is not a question for the tab's
    /// memory, which only focus-in writes and which nothing guarantees is
    /// current at the instant the toggle lands.
    #[gpui::test]
    fn unzooming_leaves_focus_in_the_pane_that_was_zoomed(cx: &mut TestAppContext) {
        let (app, mut vcx, left, right, _elsewhere, _held) = watched_split(cx);

        // Into the right-hand pane by keyboard, the road the report took.
        app.update_in(&mut vcx, |app, window, cx| {
            left.read(cx).focus_handle.clone().focus(window, cx);
            app.cycle_pane(true, window, cx);
        });
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_maximize(window, cx);
            assert_eq!(
                app.maximized.as_ref().map(|l| l.entity_id()),
                Some(right.entity_id()),
                "the pane focus is in is the one zoomed"
            );
            // Whatever the tab's memory says while zoomed — here the stale
            // answer the report found — must not decide where un-zooming goes.
            app.tabs[0].last_focused = Some(left.entity_id());
            app.toggle_maximize(window, cx);
        });
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            assert!(app.maximized.is_none());
            assert!(
                right.read(cx).focus_handle.is_focused(window),
                "#869: un-zooming keeps focus in the pane that was zoomed"
            );
            assert_eq!(
                app.tabs[0].last_focused,
                Some(right.entity_id()),
                "and the tab remembers it, so a switch away and back agrees"
            );
        });
    }

    /// Zooming with focus off the panes — a palette just closed, the tab strip
    /// clicked — zooms the pane the tab remembers, not whichever leaf happens
    /// to be first: the same pane switching back to the tab would focus.
    #[gpui::test]
    fn zooming_from_off_the_panes_zooms_the_remembered_pane(cx: &mut TestAppContext) {
        let (app, mut vcx, _left, right, elsewhere, _held) = watched_split(cx);

        app.update_in(&mut vcx, |_, window, cx| {
            right.read(cx).focus_handle.clone().focus(window, cx);
        });
        vcx.background_executor.run_until_parked();
        app.update_in(&mut vcx, |_, window, cx| elsewhere.focus(window, cx));
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_maximize(window, cx);
            assert_eq!(
                app.maximized.as_ref().map(|l| l.entity_id()),
                Some(right.entity_id()),
                "the zoom lands on the pane the reader was last in"
            );
            assert!(right.read(cx).focus_handle.is_focused(window));
        });
    }

    fn wait_for_snapshot(
        vcx: &mut gpui::VisualTestContext,
        view: &Entity<crate::terminal::view::TerminalView>,
        want: &str,
        predicate: impl Fn(&crate::terminal::published::PublishedSnapshot) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let seen = vcx.update(|_, app| {
                let snapshot = view.read(app).terminal.published.snapshot();
                (
                    predicate(&snapshot),
                    format!(
                        "ready={} history={} offset={} version={} selection={}",
                        snapshot.ready,
                        snapshot.history_size,
                        snapshot.display_offset,
                        snapshot.version,
                        snapshot.selection.is_some(),
                    ),
                )
            });
            if seen.0 {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the pane's publication did not advance ({want}): {}",
                seen.1
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A split must route the pointer by position: the wheel belongs to the
    /// pane under it, and a drag in that pane starts a selection there.
    #[gpui::test]
    fn a_wheel_and_a_drag_reach_the_pane_under_the_pointer(cx: &mut TestAppContext) {
        use alacritty_terminal::vte::ansi::Processor;
        use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, point};

        let (_app, mut vcx, left, right, _elsewhere, _held) = watched_split(cx);
        vcx.update(|_, cx| {
            cx.update_global::<crate::core::config::Config, _>(|cfg, _| cfg.smooth_scroll = false)
        });
        vcx.update(|_, cx| {
            right.update(cx, |view, _| {
                let mut parser: Processor = Processor::new();
                let mut term = view.terminal.term.lock();
                parser.advance(&mut *term, &b"history row\r\n".repeat(400));
                view.terminal.published.request_refresh();
            });
        });
        wait_for_snapshot(&mut vcx, &right, "history", |snapshot| {
            snapshot.history_size > 100
        });

        let selector: &'static str =
            format!("terminal-surface-{}", right.entity_id().as_u64()).leak();
        let bounds = vcx
            .debug_bounds(selector)
            .expect("the right pane is on screen");
        let center = bounds.center();
        vcx.simulate_mouse_move(center, None, Modifiers::none());
        vcx.simulate_event(ScrollWheelEvent {
            position: center,
            // Positive is wheel-up: into history, the direction that has
            // somewhere to go from the bottom.
            delta: ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        wait_for_snapshot(&mut vcx, &right, "offset", |snapshot| {
            snapshot.display_offset > 0
        });
        assert_eq!(
            vcx.update(|_, app| left.read(app).terminal.published.snapshot().display_offset),
            0,
            "only the pane under the pointer scrolls"
        );

        vcx.simulate_mouse_down(center, gpui::MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(
            point(center.x + gpui::px(40.), center.y),
            Some(gpui::MouseButton::Left),
            Modifiers::none(),
        );
        vcx.simulate_mouse_up(
            point(center.x + gpui::px(40.), center.y),
            gpui::MouseButton::Left,
            Modifiers::none(),
        );
        wait_for_snapshot(&mut vcx, &right, "selection", |snapshot| {
            snapshot.selection.is_some()
        });
        assert!(
            vcx.update(|_, app| left
                .read(app)
                .terminal
                .published
                .snapshot()
                .selection
                .is_none()),
            "the drag selects in the right pane only"
        );
    }

    /// Feed the pane's grid one line and wait for a publication past it, so an
    /// assertion made afterwards sees every mouse job queued before it.
    fn tick(vcx: &mut gpui::VisualTestContext, view: &Entity<crate::terminal::view::TerminalView>) {
        use alacritty_terminal::vte::ansi::Processor;

        let before = vcx.update(|_, app| view.read(app).terminal.published.snapshot().version);
        vcx.update(|_, app| {
            view.update(app, |view, _| {
                let mut parser: Processor = Processor::new();
                let mut term = view.terminal.term.lock();
                parser.advance(&mut *term, b"tick\r\n");
                drop(term);
                view.terminal.published.request_refresh();
            });
        });
        wait_for_snapshot(vcx, view, "tick", move |snapshot| {
            snapshot.version != before
        });
    }

    /// A program that turns mouse reporting on owns the mouse exactly like
    /// xterm: the wheel goes to it and a drag is its own, with tty7 painting
    /// no selection underneath. Shift is the escape hatch back to the pane's
    /// scrollback and its own selection.
    ///
    /// This is the shape of "the pane stopped scrolling while an agent TUI was
    /// running": Claude Code and Pi both ask for drag tracking, so without
    /// Shift the wheel and the drag are theirs.
    #[gpui::test]
    fn shift_is_the_way_back_when_the_program_reports_the_mouse(cx: &mut TestAppContext) {
        use alacritty_terminal::term::TermMode;
        use alacritty_terminal::vte::ansi::Processor;
        use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, point};

        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.update(|_, cx| {
            cx.update_global::<crate::core::config::Config, _>(|cfg, _| {
                cfg.smooth_scroll = false;
                cfg.mouse_reporting = true;
            })
        });
        let view = app.update(&mut vcx, |app, cx| {
            let view = app.tabs[0].pane.terminals().remove(0);
            view.update(cx, |view, _| {
                view.report_mouse = true;
                let mut parser: Processor = Processor::new();
                let mut term = view.terminal.term.lock();
                parser.advance(&mut *term, &b"history row\r\n".repeat(400));
                // Drag tracking and SGR encoding: what an agent TUI asks for.
                parser.advance(&mut *term, b"\x1b[?1002h\x1b[?1006h");
                drop(term);
                view.terminal.published.request_refresh();
            });
            view
        });
        wait_for_snapshot(&mut vcx, &view, "mouse mode", |snapshot| {
            snapshot.history_size > 100 && snapshot.mode.intersects(TermMode::MOUSE_MODE)
        });

        let selector: &'static str =
            format!("terminal-surface-{}", view.entity_id().as_u64()).leak();
        let bounds = vcx.debug_bounds(selector).expect("the pane is on screen");
        let center = bounds.center();
        vcx.simulate_mouse_move(center, None, Modifiers::none());

        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let wheel = |position, modifiers| ScrollWheelEvent {
            position,
            // Positive is wheel-up: into history, the direction with somewhere
            // to go from the bottom.
            delta: ScrollDelta::Lines(point(0., 3.)),
            modifiers,
            ..Default::default()
        };
        vcx.simulate_event(wheel(center, Modifiers::none()));
        tick(&mut vcx, &view);
        assert_eq!(
            vcx.update(|_, app| view.read(app).terminal.published.snapshot().display_offset),
            0,
            "a reporting program owns the wheel"
        );
        vcx.simulate_event(wheel(center, shift));
        wait_for_snapshot(&mut vcx, &view, "shift wheel", |snapshot| {
            snapshot.display_offset > 0
        });

        let drag = |vcx: &mut gpui::VisualTestContext, modifiers: Modifiers| {
            vcx.simulate_mouse_down(center, gpui::MouseButton::Left, modifiers);
            vcx.simulate_mouse_move(
                point(center.x + gpui::px(40.), center.y),
                Some(gpui::MouseButton::Left),
                modifiers,
            );
            vcx.simulate_mouse_up(
                point(center.x + gpui::px(40.), center.y),
                gpui::MouseButton::Left,
                modifiers,
            );
        };
        drag(&mut vcx, Modifiers::none());
        for _ in 0..5 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(20));
            vcx.run_until_parked();
        }
        tick(&mut vcx, &view);
        assert!(
            vcx.update(|_, app| view
                .read(app)
                .terminal
                .published
                .snapshot()
                .selection
                .is_none()),
            "the program's drag must not also become tty7's selection"
        );
        drag(&mut vcx, shift);
        wait_for_snapshot(&mut vcx, &view, "shift drag", |snapshot| {
            snapshot.selection.is_some()
        });
    }

    /// The alternate screen has no scrollback of its own: the grid the pane
    /// publishes is the swapped-in one, and alacritty builds it with zero
    /// history. So in a full-screen TUI (Claude Code, Pi, vim) there is
    /// nothing for Shift+wheel to reach — the wheel can only be the program's.
    #[gpui::test]
    fn the_alternate_screen_has_no_local_scrollback_for_the_wheel(cx: &mut TestAppContext) {
        use alacritty_terminal::term::TermMode;
        use alacritty_terminal::vte::ansi::Processor;
        use gpui::{Modifiers, ScrollDelta, ScrollWheelEvent, point};

        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.update(|_, cx| {
            cx.update_global::<crate::core::config::Config, _>(|cfg, _| {
                cfg.smooth_scroll = false;
                cfg.mouse_reporting = true;
            })
        });
        let view = app.update(&mut vcx, |app, cx| {
            let view = app.tabs[0].pane.terminals().remove(0);
            view.update(cx, |view, _| {
                view.report_mouse = true;
                let mut parser: Processor = Processor::new();
                let mut term = view.terminal.term.lock();
                parser.advance(&mut *term, &b"history row\r\n".repeat(400));
                parser.advance(&mut *term, b"\x1b[?1049h\x1b[?1002h\x1b[?1006h");
                drop(term);
                view.terminal.published.request_refresh();
            });
            view
        });
        wait_for_snapshot(&mut vcx, &view, "alternate screen", |snapshot| {
            snapshot.mode.contains(TermMode::ALT_SCREEN)
                && snapshot.mode.intersects(TermMode::MOUSE_MODE)
                && snapshot.history_size == 0
        });

        let selector: &'static str =
            format!("terminal-surface-{}", view.entity_id().as_u64()).leak();
        let center = vcx
            .debug_bounds(selector)
            .expect("the pane is on screen")
            .center();
        vcx.simulate_mouse_move(center, None, Modifiers::none());
        vcx.simulate_event(ScrollWheelEvent {
            position: center,
            delta: ScrollDelta::Lines(point(0., 3.)),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        });
        tick(&mut vcx, &view);
        assert_eq!(
            vcx.update(|_, app| view.read(app).terminal.published.snapshot().display_offset),
            0,
            "Shift has nowhere to scroll in the alternate screen"
        );
    }
}

#[cfg(test)]
mod todo_navigation_gpui_tests {
    use super::test_window::harness_with_tabs;
    use super::*;
    use crate::terminal::view::displayed_for_test;

    #[gpui::test]
    fn todo_preserves_panes_and_returns_to_the_selected_terminal(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            app.focus_active(window, cx);
            let pane = app.tabs[0].pane.terminals()[0].clone();
            let id = pane.entity_id();
            app.open_todo(window, cx);
            assert!(app.todo_focus.is_focused(window));
            assert!(app.focused_leaf(window, cx).is_none());
            app.declare_displayed_panes(cx);
            assert_eq!(displayed_for_test(cx, id), Some(false));
            app.activate(0, window, cx);
            assert!(!app.todo_open);
            assert!(pane.read(cx).focus_handle.is_focused(window));
            assert_eq!(app.tabs[0].pane.terminals()[0].entity_id(), id);
            app.declare_displayed_panes(cx);
            assert_eq!(displayed_for_test(cx, id), Some(true));

            app.open_todo(window, cx);
            app.activate(1, window, cx);
            assert!(!app.todo_open);
            assert_eq!(app.tabs.len(), 2);
        });
        // The keyboard arrives with the handover, one frame after the click.
        super::test_window::draw_frames(&mut vcx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            assert!(
                app.tabs[1].pane.terminals()[0]
                    .read(cx)
                    .focus_handle
                    .is_focused(window)
            );
        });
    }

    #[gpui::test]
    fn todo_ignores_hidden_terminal_commands(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            let id = app.tabs[0].pane.terminals()[0].entity_id();
            for command in [
                CommandKind::ClosePane,
                CommandKind::SplitRight,
                CommandKind::SplitDown,
                CommandKind::NextPane,
                CommandKind::PrevPane,
                CommandKind::FocusPaneLeft,
                CommandKind::ResizePaneRight,
                CommandKind::SwapPaneNext,
                CommandKind::ToggleMaximizePane,
                CommandKind::FindInTerminal,
                CommandKind::ClearTerminal,
            ] {
                app.run_command(command, window, cx);
            }
            assert!(app.todo_open);
            assert!(app.todo_focus.is_focused(window));
            assert!(app.maximized.is_none());
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].pane.leaves().len(), 1);
            assert_eq!(app.tabs[0].pane.terminals()[0].entity_id(), id);
        });
    }
}

#[cfg(test)]
mod attention_navigation_gpui_tests {
    use super::test_window::harness_with_tabs;
    use crate::core::actions::FocusNextAgentNeedingAttention;
    use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
    use crate::daemon::protocol::DaemonMsg;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn waiting(
        app: &Entity<super::Tty7App>,
        vcx: &mut VisualTestContext,
        streams: &mut [crate::daemon::transport::Stream],
        index: usize,
        since_ms: u64,
    ) {
        DaemonMsg::Agent(Some(CLIAgent::Pi))
            .encode(&mut streams[index])
            .unwrap();
        DaemonMsg::AgentStatus(Some(AgentSessionState {
            status: AgentStatus::Waiting,
            since_ms: Some(since_ms),
            rich: true,
            ..Default::default()
        }))
        .encode(&mut streams[index])
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(vcx, |app, _, cx| {
                app.tabs[index].pane.terminals()[0]
                    .read(cx)
                    .agent_session()
                    .is_some_and(|s| s.since_ms == Some(since_ms))
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn action_reaches_the_oldest_waiter_then_cycles(cx: &mut TestAppContext) {
        cx.update(crate::ui::windows::WindowRegistry::init);
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 3);
        waiting(&app, &mut vcx, &mut streams, 1, 100);
        waiting(&app, &mut vcx, &mut streams, 2, 200);
        app.update_in(&mut vcx, |app, window, cx| app.focus_active(window, cx));
        for expected in [1, 2, 1] {
            vcx.dispatch_action(FocusNextAgentNeedingAttention);
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, window, cx| {
                assert_eq!(app.active, expected);
                assert_eq!(
                    app.focused_leaf(window, cx).unwrap().entity_id(),
                    app.tabs[expected].pane.first_leaf().unwrap().entity_id()
                );
            });
        }
    }

    #[gpui::test]
    fn notification_reveal_selects_its_pane_and_ignores_a_closed_pane(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            let leaf = app.tabs[1].pane.first_leaf().unwrap().entity_id();
            app.handle_tray_action(
                crate::ui::tray::TrayAction::RevealPane {
                    leaf_id: leaf.as_u64(),
                },
                window,
                cx,
            );
            assert_eq!(app.active, 1);
            assert_eq!(app.focused_leaf(window, cx).unwrap().entity_id(), leaf);
            // Entity IDs are process-local and never reused. A retired pane's
            // ID must surface the window without focusing another pane.
            app.handle_tray_action(
                crate::ui::tray::TrayAction::RevealPane { leaf_id: u64::MAX },
                window,
                cx,
            );
            assert_eq!(app.active, 1);
            assert_eq!(app.focused_leaf(window, cx).unwrap().entity_id(), leaf);
        });
    }

    #[gpui::test]
    fn attention_action_without_candidates_stays_put(cx: &mut TestAppContext) {
        cx.update(crate::ui::windows::WindowRegistry::init);
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| app.focus_active(window, cx));
        vcx.dispatch_action(FocusNextAgentNeedingAttention);
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.active, 0);
            assert_eq!(
                app.focused_leaf(window, cx).unwrap().entity_id(),
                app.tabs[0].pane.first_leaf().unwrap().entity_id()
            );
        });
    }

    #[gpui::test]
    fn action_routes_to_another_registered_window(cx: &mut TestAppContext) {
        use crate::ui::windows::WindowRegistry;
        cx.update(WindowRegistry::init);
        let (first, mut first_cx, _first_streams) = harness_with_tabs(cx, 1);
        let (second, mut second_cx, mut streams) = harness_with_tabs(cx, 2);
        for (app, vcx) in [(&first, &mut first_cx), (&second, &mut second_cx)] {
            app.update_in(vcx, |app, window, cx| {
                let weak = cx.entity().downgrade();
                WindowRegistry::register(cx, app.workspace, window.window_handle(), weak);
                app.focus_active(window, cx);
            });
        }
        waiting(&second, &mut second_cx, &mut streams, 1, 100);
        first_cx.dispatch_action(FocusNextAgentNeedingAttention);
        first_cx.run_until_parked();
        second_cx.run_until_parked();
        second.update_in(&mut second_cx, |app, window, cx| {
            assert_eq!(app.active, 1);
            assert_eq!(
                app.focused_leaf(window, cx).unwrap().entity_id(),
                app.tabs[1].pane.first_leaf().unwrap().entity_id()
            );
        });
        first.update_in(&mut first_cx, |app, _, _| assert_eq!(app.active, 0));
    }
}

#[cfg(test)]
mod sidebar_width_gpui_tests {
    use super::test_window::harness_with_pane;
    use crate::core::config::{Config, TabBarPosition};
    use crate::ui::sidebar_motion::{MOVE_MS, STATE_MS};
    use gpui::{TestAppContext, px};
    use std::time::Duration;

    #[gpui::test]
    fn magnetic_drag_survives_repaint_and_saves_the_resting_width(cx: &mut TestAppContext) {
        use crate::ui::sidebar_width::magnetized;
        use gpui::{Modifiers, MouseButton, point};
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(300.);
            app.sidebar_motion_for_test.set(Some(true));
            cx.notify();
        });
        vcx.run_until_parked();
        let bounds = vcx
            .debug_bounds("sidebar-resize-handle")
            .expect("divider is drawn");
        let grab = bounds.center();
        vcx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let ideal = app.update_in(&mut vcx, |app, _, _| app.sidebar_ideal.get());
        // `raw` is the pointer's raw width; the magnet damps it into a target
        // and the width chases that target with a critically damped follower.
        let raw = ideal + 10.;
        let step = |vcx: &mut gpui::VisualTestContext, raw: f32| {
            vcx.simulate_mouse_move(
                point(grab.x + px(raw - 300.), grab.y),
                Some(MouseButton::Left),
                Modifiers::none(),
            );
            vcx.run_until_parked();
        };
        step(&mut vcx, raw);
        app.update_in(&mut vcx, |app, _, _| {
            assert!(
                app.sidebar_width_spring.borrow().is_none(),
                "a held drag runs on the follower, not on a snap spring"
            );
            let follower = app
                .sidebar_width_follow
                .borrow()
                .expect("the drag owns a follower");
            let drawn = app.sidebar_width.get();
            assert!(
                (follower.target() - magnetized(raw, ideal)).abs() < 0.5,
                "the magnet's curve did not aim the follower: {} vs raw {raw}",
                follower.target()
            );
            assert!(
                drawn > 290. && drawn < 310.,
                "the rail did not chase the magnet's target: {drawn}"
            );
            let gesture = app
                .sidebar_width_drag
                .get()
                .expect("gesture survives redraw");
            assert!(gesture.moved);
            // The listener runs once per dispatch phase; the capture pass must
            // not resample the same pointer and zero the release speed.
            assert!(gesture.speed.abs() > 1., "velocity survived the dispatch");
        });
        // The field slows the divider but never pins it: the width keeps
        // following the pointer to the other side of the centre.
        step(&mut vcx, ideal - 24.);
        app.update_in(&mut vcx, |app, _, _| {
            let drawn = app.sidebar_width.get();
            let follower = app
                .sidebar_width_follow
                .borrow()
                .expect("the drag still owns a follower");
            assert!(
                (follower.target() - magnetized(ideal - 24., ideal)).abs() < 0.5,
                "the magnet's curve did not aim the follower"
            );
            assert!(
                drawn > 265. && drawn < 310.,
                "a continuous drag stalled inside the field: {drawn}"
            );
            assert!(
                drawn < 310.,
                "the divider never followed the hand back: {drawn}"
            );
        });
        // Released on the magnet, the width glides the last few pixels onto
        // the fitted width.
        step(&mut vcx, ideal + 3.);
        vcx.simulate_mouse_up(
            point(grab.x + px(ideal + 3. - 300.), grab.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            assert!(!app.sidebar_dragging.get());
            assert!((cx.global::<Config>().sidebar_width - ideal).abs() < 0.1);
        });
    }

    /// The magnet is a detent, not a wall: a drag that goes past the field
    /// must stay where the pointer left it instead of being caught on release.
    #[gpui::test]
    fn a_drag_past_the_magnet_keeps_its_width(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, point};
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(300.);
            app.sidebar_motion_for_test.set(Some(false));
            cx.notify();
        });
        vcx.run_until_parked();
        let bounds = vcx
            .debug_bounds("sidebar-resize-handle")
            .expect("divider is drawn");
        let grab = bounds.center();
        vcx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let ideal = app.update_in(&mut vcx, |app, _, _| app.sidebar_ideal.get());
        let delta = ideal - 300. + 120.;
        vcx.simulate_mouse_move(
            point(grab.x + px(delta), grab.y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        vcx.run_until_parked();
        vcx.simulate_mouse_up(
            point(grab.x + px(delta), grab.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            assert!(!app.sidebar_dragging.get());
            assert!(
                (cx.global::<Config>().sidebar_width - ideal).abs() > 60.,
                "the magnet caught a drag that had left its field"
            );
        });
    }

    /// A saved width from a wider window (or from before the rail's cap) is
    /// drawn narrower than the cell holds. The grab has to start at the pixel
    /// the divider is painted on; seeding from the cell leaves a dead zone the
    /// width of the unpaintable overhang.
    #[gpui::test]
    fn a_saved_width_wider_than_the_rail_is_grabbed_where_it_is_drawn(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton};
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cfg.sidebar_width = 800.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(800.);
            app.sidebar_motion_for_test.set(Some(false));
            cx.notify();
        });
        vcx.run_until_parked();
        let drawn = app.update_in(&mut vcx, |app, window, cx| app.sidebar_px(window, cx));
        assert!(
            drawn < 799.,
            "the rail is drawn narrower than the stored width"
        );
        let bounds = vcx
            .debug_bounds("sidebar-resize-handle")
            .expect("divider is drawn");
        let grab = bounds.center();
        vcx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            let gesture = app.sidebar_width_drag.get().expect("gesture started");
            let expected = grab.x.as_f32() - drawn;
            assert!(
                (gesture.offset - expected).abs() < 1.5,
                "grab offset measured against an invisible width: {} vs {}",
                gesture.offset,
                expected
            );
        });
        vcx.simulate_mouse_up(grab, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }

    /// Dynamic titles move the magnet's centre; they must never move the rail.
    #[gpui::test]
    fn changing_a_title_moves_the_magnet_not_the_width(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cfg.sidebar_width = 300.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(300.);
            app.tabs[0].name = Some("short".into());
            app.sidebar_motion_for_test.set(Some(false));
            cx.notify();
        });
        vcx.run_until_parked();
        let before = app.update_in(&mut vcx, |app, _, _| {
            (app.sidebar_width.get(), app.sidebar_ideal.get())
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.tabs[0].name =
                Some("a much longer live session title that the agent just emitted".into());
            cx.notify();
        });
        vcx.run_until_parked();
        let after = app.update_in(&mut vcx, |app, _, _| {
            (app.sidebar_width.get(), app.sidebar_ideal.get())
        });
        assert!(
            after.1 > before.1 + 10.,
            "the magnet did not follow the longer title: {} -> {}",
            before.1,
            after.1
        );
        assert!(
            (after.0 - 300.).abs() < 0.1,
            "the rail followed the title instead of staying put: {}",
            after.0
        );
    }

    /// A double-click fits the width to the current titles once and saves the
    /// result; later title changes must leave that width alone.
    #[gpui::test]
    fn double_clicking_the_divider_fits_and_saves_once(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cfg.sidebar_width = 300.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(300.);
            app.tabs[0].name =
                Some("a much longer live session title that the agent just emitted".into());
            app.sidebar_motion_for_test.set(Some(false));
            cx.notify();
        });
        vcx.run_until_parked();
        let ideal = app.update_in(&mut vcx, |app, _, _| app.sidebar_ideal.get());
        let bounds = vcx
            .debug_bounds("sidebar-resize-handle")
            .expect("divider is drawn");
        let at = bounds.center();
        vcx.simulate_event(MouseDownEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(MouseUpEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            assert!(
                (app.sidebar_width.get() - ideal).abs() < 0.1,
                "double-click did not fit the rail: {} -> {}",
                300.,
                app.sidebar_width.get()
            );
            assert!(
                (cx.global::<Config>().sidebar_width - ideal).abs() < 0.1,
                "the fitted width was not saved"
            );
            app.sidebar_dragging.set(false);
        });
    }

    /// A config edit that has nothing to do with the rail must not yank the
    /// width out from under a drag that is still in progress.
    #[gpui::test]
    fn an_unrelated_config_change_does_not_yank_a_drag(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cfg.sidebar_width = 333.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(300.);
            app.sidebar_dragging.set(true);
            app.sidebar_motion_for_test.set(Some(false));
            cx.notify();
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = !cfg.cursor_blink;
            cx.set_global(cfg);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            assert!(
                (app.sidebar_width.get() - 300.).abs() < 0.1,
                "the rail jumped on an unrelated edit"
            );
            app.sidebar_dragging.set(false);
        });
    }

    /// The rail's width is a live value: while it closes the terminal takes
    /// the columns back frame by frame instead of waiting for the fade.
    #[gpui::test]
    fn the_grid_takes_columns_back_while_the_rail_closes(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_motion_for_test.set(Some(true));
            app.start_sidebar_motion(false, cx);
            if let Some(motion) = app.sidebar_motion.as_mut() {
                motion.backdate(Duration::from_millis(MOVE_MS));
            }
            cx.notify();
        });
        vcx.run_until_parked();
        let open = vcx
            .debug_bounds("terminal-workspace")
            .expect("the terminal is drawn")
            .size
            .width;

        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_collapsed = true;
            app.start_sidebar_motion(true, cx);
            if let Some(motion) = app.sidebar_motion.as_mut() {
                motion.backdate(Duration::from_millis(STATE_MS / 2));
            }
            cx.notify();
        });
        vcx.run_until_parked();
        let mid = vcx
            .debug_bounds("terminal-workspace")
            .expect("the terminal is still drawn")
            .size
            .width;
        assert!(
            mid > open + px(40.),
            "the grid should already have the rail's width back mid-close: {open} -> {mid}"
        );
    }

    /// Motion turning off mid-exit must settle the surface with the layout,
    /// not repaint the full-width rail over a grid that already took the
    /// columns back.
    #[gpui::test]
    fn turning_motion_off_mid_close_settles_the_surface(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = false;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_motion_for_test.set(Some(true));
            app.start_sidebar_motion(false, cx);
            if let Some(motion) = app.sidebar_motion.as_mut() {
                motion.backdate(Duration::from_millis(MOVE_MS));
            }
            cx.notify();
        });
        vcx.run_until_parked();
        let open = vcx
            .debug_bounds("tab-sidebar-surface")
            .expect("the rail is drawn")
            .size
            .width;
        assert!(open > px(100.), "the rail started at its settled width");

        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_collapsed = true;
            app.start_sidebar_motion(true, cx);
            if let Some(motion) = app.sidebar_motion.as_mut() {
                motion.backdate(Duration::from_millis(STATE_MS / 2));
            }
            // The OS switch flips off while the exit is still running.
            app.sidebar_motion_for_test.set(Some(false));
            cx.notify();
        });
        vcx.run_until_parked();
        let settled = vcx
            .debug_bounds("tab-sidebar-surface")
            .map(|bounds| bounds.size.width);
        assert!(
            settled.map_or(true, |width| width < px(1.)),
            "the surface must not repaint at full width: {settled:?}"
        );
    }

    /// Reopening a collapsed rail lands on the magnet, not on the width it
    /// happened to hold while it was icon-only.
    #[gpui::test]
    fn reopening_a_collapsed_sidebar_opens_on_the_magnet(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = true;
            cfg.sidebar_width = 300.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.sidebar_collapsed = true;
            app.sidebar_width.set(42.);
            app.sidebar_motion_for_test.set(Some(false));
            let magnet = app.sidebar_ideal_px(window, cx);
            app.toggle_left_panel(window, cx);
            assert!(!app.sidebar_collapsed, "the rail did not reopen");
            assert!(
                (app.sidebar_width.get() - magnet).abs() < 0.1,
                "the rail reopened at {} instead of the magnet {magnet}",
                app.sidebar_width.get()
            );
            assert!(
                (cx.global::<Config>().sidebar_width - magnet).abs() < 0.1,
                "the reopened width was not saved"
            );
        });
    }

    /// Only a rail left narrower than the magnet is refitted on open. A width
    /// the user dragged wider is theirs, whichever door open the rail came
    /// through.
    #[gpui::test]
    fn opening_the_rail_keeps_a_width_wider_than_the_magnet(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Top;
            cfg.sidebar_collapsed = false;
            cfg.sidebar_width = 400.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.sidebar_width.set(400.);
            app.sidebar_ideal.set(260.);
            app.sidebar_motion_for_test.set(Some(false));
            app.toggle_left_panel(window, cx);
            assert!(!app.sidebar_collapsed, "the rail did not open");
            assert!(
                (app.sidebar_width.get() - 400.).abs() < 0.5,
                "opening the rail moved the saved width to {}",
                app.sidebar_width.get()
            );
            assert!((cx.global::<Config>().sidebar_width - 400.).abs() < 0.5);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.set_tab_bar_position(TabBarPosition::Top, cx);
            app.sidebar_width.set(400.);
            app.sidebar_ideal.set(260.);
            app.set_tab_bar_position(TabBarPosition::Left, cx);
            assert!(
                (app.sidebar_width.get() - 400.).abs() < 0.5,
                "switching to the rail moved the saved width to {}",
                app.sidebar_width.get()
            );
            assert!((cx.global::<Config>().sidebar_width - 400.).abs() < 0.5);
        });
    }

    /// With no sessions the rail cannot appear, so the toggle has nothing to
    /// fit and must not rewrite the saved width.
    #[gpui::test]
    fn opening_the_rail_with_no_sessions_keeps_the_saved_width(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.sidebar_collapsed = true;
            cfg.sidebar_width = 400.;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.sidebar_collapsed = true;
            app.sidebar_width.set(400.);
            app.tabs.clear();
            app.sidebar_motion_for_test.set(Some(false));
            app.toggle_left_panel(window, cx);
            assert!(!app.left_panel_open(cx), "a rail with no sessions opened");
            assert!((cx.global::<Config>().sidebar_width - 400.).abs() < 0.5);
        });
    }

    /// The position switch is the other door onto the same rail, so a width
    /// left icon-only has to come back at the magnet here too.
    #[gpui::test]
    fn switching_to_the_left_rail_fits_an_icon_width(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = harness_with_pane(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.tab_bar_position = TabBarPosition::Top;
            cfg.sidebar_collapsed = false;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_width.set(42.);
            app.sidebar_ideal.set(260.);
            app.set_tab_bar_position(TabBarPosition::Left, cx);
            assert!(
                (app.sidebar_width.get() - 260.).abs() < 0.5,
                "the rail reopened icon-only at {}",
                app.sidebar_width.get()
            );
            assert!(
                (cx.global::<Config>().sidebar_width - 260.).abs() < 0.5,
                "the fitted width was not saved"
            );
        });
    }
}

#[cfg(test)]
mod hibernate_gpui_tests {
    use gpui::{
        AppContext as _, Entity, Modifiers, TestAppContext, VisualContext as _, VisualTestContext,
    };
    use tty7_core::core::machine::{PaneNode, Tab as TreeTab, TabId};
    use tty7_core::daemon::control::{
        ControlHello, ControlHelloOk, ControlRequest, ControlServerMsg, feature,
    };

    use super::Tty7App;
    use crate::core::session::{
        RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
    };
    use crate::daemon::transport::Stream;
    use crate::terminal::view::{quiet_test_shell_parts, test_stream_pair};
    use crate::ui::pane::PaneSlot;
    use crate::ui::pending_pane::{PendingPane, PendingSpawn};
    use crate::ui::{remote_connect::HostLinks, tree_sync};
    use gpui_component::WindowExt as _;

    #[gpui::test]
    fn sleeping_sidebar_keeps_its_agent_card(cx: &mut TestAppContext) {
        use crate::core::cli_agent::CLIAgent;
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let (tab_id, leaf_id) = app.update_in(&mut vcx, |app, window, cx| {
            app.put_to_sleep(1, window, cx);
            app.tabs[1].asleep.as_mut().unwrap().view.agent = Some(CLIAgent::Pi);
            let faces = app.tab_pane_faces(1, window, cx);
            assert_eq!(faces.len(), 1);
            assert_eq!(faces[0].agent, Some(CLIAgent::Pi));
            assert!(faces[0].status.is_none());
            assert!(!faces[0].subagents);
            cx.notify();
            (app.tabs[1].tree_id.get(), faces[0].leaf.as_u64())
        });
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds(format!("stack-card-{tab_id}-{leaf_id}").leak())
                .is_some(),
            "a sleeping row must still draw its saved agent card"
        );
    }

    // A remote window with a negotiated hibernate feature and a primed mirror.
    // Hold the pane dial at the async boundary so tests control when it lands.
    fn remote_with_sleeping_b(
        cx: &mut TestAppContext,
        count: usize,
    ) -> (
        Entity<Tty7App>,
        VisualTestContext,
        Vec<Stream>,
        Entity<PendingPane>,
        TabId,
        TabId,
    ) {
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, count);
        let target = RemoteTarget::Alias {
            alias: "f04-regression-test".into(),
        };
        let (host, server) = fake_wake_peer(&target, true);
        streams.push(server);
        let (pending, a, b) = app.update_in(&mut vcx, |app, window, cx| {
            let remote = WindowView::on_remote(RemoteRef::new(target, WorkspaceId::new()));
            app.workspace = remote.id;
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            HostLinks::insert(cx, host, "/tmp".into());
            let tabs = app
                .tabs
                .iter()
                .enumerate()
                .map(|(i, tab)| TreeTab {
                    id: tab.tree_id.get(),
                    hibernated: i == 1,
                    name: None,
                    group: None,
                    last_auto: None,
                    root: PaneNode::Leaf { pane: i as u64 + 1 },
                })
                .collect();
            tree_sync::prime_for_test(cx, app.workspace, tabs);
            app.put_to_sleep(1, window, cx);
            let spawn = PendingSpawn {
                workspace: app.window_workspace(cx),
                working_directory: None,
                restore_pane: Some(2),
                shell: None,
                agent: None,
                agent_session_id: None,
                agent_launch_argv: None,
                owner: Some(app.workspace),
                font_size: app.font_size,
            };
            assert!(spawn.workspace.is_some());
            let pending = cx.new(|cx| PendingPane::new("test peer", spawn, cx));
            app.tabs[1].asleep.as_mut().unwrap().candidates =
                vec![Some(PaneSlot::Connecting(pending.clone()))];
            app.focus_active(window, cx);
            (
                pending,
                app.tabs[0].tree_id.get(),
                app.tabs[1].tree_id.get(),
            )
        });
        vcx.run_until_parked();
        (app, vcx, streams, pending, a, b)
    }

    fn fake_wake_peer(
        target: &RemoteTarget,
        serves_tree: bool,
    ) -> (std::sync::Arc<tty7_core::host::remote::RemoteHost>, Stream) {
        let (peer, mut server) = test_stream_pair();
        let hello = ControlHello::gui("f04-test", "f04-test");
        let mut features = vec![feature::TAB_HIBERNATE.into()];
        if serves_tree {
            features.push(feature::MACHINE_TREE.into());
        }
        ControlServerMsg::HelloOk(ControlHelloOk {
            control_version: hello.control_version,
            protocol_version: 0,
            build: "f04-test".into(),
            separator: '/',
            home: "/tmp".into(),
            features,
            instance: "f04-test".into(),
        })
        .encode(&mut server)
        .unwrap();
        let host = tty7_core::host::remote::RemoteHost::connect(
            peer.try_clone().unwrap(),
            peer,
            &target.connection_key(),
            &hello,
        )
        .unwrap();
        (host, server)
    }

    fn serve_tree(
        mut peer: Stream,
        machine: tty7_core::core::machine::Machine,
        fail_after: usize,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<ControlRequest>>> {
        use tty7_core::daemon::control::{ControlClientMsg, ControlReply, ReplyOk, WireError};
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            assert!(matches!(
                ControlClientMsg::read(&mut peer),
                Ok(ControlClientMsg::Hello(_))
            ));
            let mut replacements = 0;
            while let Ok(ControlClientMsg::Request { req_id, req }) =
                ControlClientMsg::read(&mut peer)
            {
                seen.lock().unwrap().push(req.clone());
                let reply = match req {
                    ControlRequest::MachineGet => {
                        ControlReply::Ok(ReplyOk::MachineTree(Box::new(machine.clone())))
                    }
                    ControlRequest::Shells => ControlReply::Ok(ReplyOk::Shells(Default::default())),
                    ControlRequest::PaneReplace { .. } => {
                        replacements += 1;
                        if replacements > fail_after {
                            ControlReply::Err(WireError::from_io(&std::io::Error::other(
                                "wake replacement refused",
                            )))
                        } else {
                            ControlReply::Ok(ReplyOk::Unit)
                        }
                    }
                    ControlRequest::TabSetHibernated {
                        hibernated: true, ..
                    } => ControlReply::Err(WireError::from_io(&std::io::Error::other(
                        "sleep refused",
                    ))),
                    ControlRequest::Ping => ControlReply::Ok(ReplyOk::Pong),
                    _ => ControlReply::Ok(ReplyOk::Unit),
                };
                if (ControlServerMsg::Response { req_id, reply })
                    .encode(&mut peer)
                    .is_err()
                {
                    break;
                }
            }
        });
        requests
    }

    fn register_window(app: &Entity<Tty7App>, vcx: &mut VisualTestContext) -> WorkspaceId {
        let handle = vcx.window_handle();
        app.update(vcx, |this, cx| {
            use crate::ui::windows::WindowRegistry;
            WindowRegistry::init(cx);
            WindowRegistry::register(cx, this.workspace, handle, app.downgrade());
            this.workspace
        })
    }

    fn run_until(
        vcx: &mut VisualTestContext,
        mut done: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        loop {
            vcx.run_until_parked();
            if done(vcx) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fake control exchange did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn tree_tab(id: TabId, root: PaneNode, hibernated: bool) -> TreeTab {
        TreeTab {
            id,
            root,
            hibernated,
            name: None,
            group: None,
            last_auto: None,
        }
    }

    fn split_root(a: u64, b: u64) -> PaneNode {
        PaneNode::Split {
            axis: tty7_core::core::machine::Axis::Horizontal,
            ratio: 0.4,
            a: Box::new(PaneNode::Leaf { pane: a }),
            b: Box::new(PaneNode::Leaf { pane: b }),
        }
    }

    fn land_test_pane(
        app: &mut Tty7App,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Tty7App>,
        pending: &Entity<PendingPane>,
        id: u64,
        attached: bool,
    ) -> Stream {
        let (parts, stream) =
            quiet_test_shell_parts(id, app.window_workspace(cx), app.workspace, attached);
        app.land_pane(
            pending.entity_id(),
            pending,
            Ok(parts),
            app.font_size,
            window,
            cx,
        );
        stream
    }

    #[gpui::test]
    fn persisted_active_sleeping_split_keeps_both_leaves_until_retry_succeeds(
        cx: &mut TestAppContext,
    ) {
        use tty7_core::core::machine::{Machine, Workspace};
        let (app, mut vcx, mut streams, _, a, b) = remote_with_sleeping_b(cx, 2);
        let ws = register_window(&app, &mut vcx);
        let (first, second, _neighbor) = app.update_in(&mut vcx, |app, window, cx| {
            cx.set_global(super::HeldPaneSpawns::default());
            let machine_ws = WorkspaceStore::remote_ref(cx, ws).unwrap().workspace;
            let tree = Workspace {
                id: machine_ws,
                active_tab: Some(b),
                tabs: vec![
                    tree_tab(a, PaneNode::Leaf { pane: 1 }, false),
                    tree_tab(b, split_root(2, 3), true),
                ],
                ..Default::default()
            };
            // Round-trip the persisted tree shape before normal session adoption.
            let machine: Machine = serde_json::from_str(
                &serde_json::to_string(&Machine {
                    workspaces: vec![tree],
                    panes: vec![],
                })
                .unwrap(),
            )
            .unwrap();
            tree_sync::prime_for_test(cx, ws, machine.workspaces[0].tabs.clone());
            app.adopt_workspace(
                ws,
                tree_sync::session_from_tree(&machine.workspaces[0], &[]),
                window,
                cx,
            );
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            assert!(app.tabs[1].is_asleep() && matches!(app.tabs[1].pane, Pane::Empty));
            assert!(app.tabs[1].asleep.as_ref().unwrap().candidates.is_empty());
            let neighbor = cx.global_mut::<super::HeldPaneSpawns>().0.pop().unwrap();
            let stream = land_test_pane(app, window, cx, &neighbor, 1, true);
            app.activate(1, window, cx);
            let held = &mut cx.global_mut::<super::HeldPaneSpawns>().0;
            assert_eq!(held.len(), 2);
            (held.remove(0), held.remove(0), stream)
        });
        let server = streams.pop().unwrap();
        let _requests = serve_tree(server, Machine::default(), 0);
        let (_left, _right) = app.update_in(&mut vcx, |app, window, cx| {
            let left = land_test_pane(app, window, cx, &first, 22, true);
            app.land_pane(
                second.entity_id(),
                &second,
                Err("one leaf refused".into()),
                app.font_size,
                window,
                cx,
            );
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            let (_, _, held) = tree_sync::desired_tabs(app, cx);
            assert!(held.is_empty());
            let desired = tree_sync::desired_tabs(app, cx).0;
            let crate::ui::tree_sync::DesiredNode::Split { ratio, .. } = &desired[1].root else {
                panic!("sleep layout collapsed")
            };
            assert_eq!(*ratio, 0.4);
            assert!(desired[1].hibernated);
            app.activate(1, window, cx);
            assert_eq!(
                cx.global::<super::HeldPaneSpawns>().0.as_slice(),
                &[second.clone()]
            );
            let right = land_test_pane(app, window, cx, &second, 33, true);
            assert_eq!(app.tabs[app.active].tree_id.get(), b);
            assert_eq!(app.tabs[app.active].pane.leaves().len(), 2);
            assert!(!app.tabs[app.active].is_asleep());
            (left, right)
        });
    }

    #[gpui::test]
    fn preempted_window_rejects_wakes_and_checks_fresh_candidates_against_the_tree(
        cx: &mut TestAppContext,
    ) {
        use tty7_core::core::machine::{Machine, Workspace};
        let (app, mut vcx, mut streams, pending, a, b) = remote_with_sleeping_b(cx, 2);
        let ws = register_window(&app, &mut vcx);
        let machine_ws = app.update(&mut vcx, |_, cx| {
            WorkspaceStore::remote_ref(cx, ws).unwrap().workspace
        });
        let requests = serve_tree(
            streams.pop().unwrap(),
            Machine {
                workspaces: vec![Workspace {
                    id: machine_ws,
                    tabs: vec![tree_tab(b, PaneNode::Leaf { pane: 31 }, true)],
                    ..Default::default()
                }],
                panes: vec![],
            },
            0,
        );
        click_sidebar(&mut vcx, "sidebar-row-1");
        vcx.update(|_, cx| {
            cx.set_global(super::HeldPaneSpawns::default());
            cx.set_global(tree_sync::WakeCleanupForTest::default());
            crate::ui::remote_workspace::apply_preempted(cx, ws, "new holder".into());
        });
        let _candidates = app.update_in(&mut vcx, |app, window, cx| {
            pending.update(cx, |p, _| p.staged_wake = true);
            app.activate(1, window, cx);
            assert!(
                cx.global::<super::HeldPaneSpawns>().0.is_empty(),
                "no new dials"
            );
            let candidates = [(31, false), (32, false), (33, true)]
                .map(|(id, attach)| land_test_pane(app, window, cx, &pending, id, attach));
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            assert!(app.tabs[1].asleep.as_ref().unwrap().candidates.is_empty());
            assert!(matches!(app.tabs[1].pane, Pane::Empty));
            candidates
        });
        run_until(&mut vcx, |vcx| {
            vcx.update(|_, cx| cx.global::<tree_sync::WakeCleanupForTest>().0 == vec![32])
        });
        assert_eq!(
            requests
                .lock()
                .unwrap()
                .iter()
                .filter(|op| matches!(op, ControlRequest::MachineGet))
                .count(),
            2
        );
    }

    #[gpui::test]
    fn failed_wake_replace_adopts_cli_close_or_partially_committed_tree(cx: &mut TestAppContext) {
        use tty7_core::core::machine::{Machine, Workspace};
        for cli_closed in [true, false] {
            let (app, mut vcx, mut streams, first, a, b) = remote_with_sleeping_b(cx, 2);
            let ws = register_window(&app, &mut vcx);
            let machine_ws = app.update(&mut vcx, |_, cx| {
                WorkspaceStore::remote_ref(cx, ws).unwrap().workspace
            });
            // In the second case the first replacement is acknowledged and
            // the second reports an error even though its change committed.
            let mut tabs = vec![tree_tab(a, PaneNode::Leaf { pane: 1 }, false)];
            if !cli_closed {
                tabs.push(tree_tab(b, split_root(22, 33), true));
            }
            let requests = serve_tree(
                streams.pop().unwrap(),
                Machine {
                    workspaces: vec![Workspace {
                        id: machine_ws,
                        active_tab: Some(a),
                        tabs,
                        ..Default::default()
                    }],
                    panes: vec![],
                },
                usize::from(!cli_closed),
            );
            let _woken = app.update_in(&mut vcx, |app, window, cx| {
                let tree = Workspace {
                    tabs: vec![
                        tree_tab(a, PaneNode::Leaf { pane: 1 }, false),
                        tree_tab(b, split_root(2, 3), true),
                    ],
                    ..Default::default()
                };
                let session = tree_sync::session_from_tree(&tree, &[]);
                tree_sync::prime_for_test(cx, ws, tree.tabs);
                let asleep = app.tabs[1].asleep.as_mut().unwrap();
                asleep.layout = session.tabs[1].pane.clone();
                let spawn = first.read(cx).spawn.clone();
                let second = cx.new(|cx| PendingPane::new("test peer", spawn, cx));
                asleep
                    .candidates
                    .push(Some(PaneSlot::Connecting(second.clone())));
                cx.set_global(super::HeldPaneSpawns::default());
                let left = land_test_pane(app, window, cx, &first, 22, true);
                let right = land_test_pane(app, window, cx, &second, 33, true);
                assert!(!app.tabs[1].is_asleep());
                (left, right)
            });
            vcx.update(|_, cx| tree_sync::start_queued_for_test(cx, ws));
            run_until(&mut vcx, |vcx| {
                app.update(vcx, |app, _| {
                    if cli_closed {
                        app.tabs.iter().all(|t| t.tree_id.get() != b)
                    } else {
                        app.tabs
                            .iter()
                            .any(|t| t.tree_id.get() == b && t.is_asleep())
                    }
                })
            });
            app.update(&mut vcx, |app, cx| {
                assert!(app.closed.is_empty());
                assert!(tree_sync::close_intent_for_test(cx, ws, b).is_none());
                if !cli_closed {
                    let desired = tree_sync::desired_tabs(app, cx).0;
                    let crate::ui::tree_sync::DesiredNode::Split { a, b, ratio, .. } =
                        &desired[1].root
                    else {
                        panic!("split lost")
                    };
                    assert_eq!(*ratio, 0.4);
                    assert!(matches!(
                        **a,
                        crate::ui::tree_sync::DesiredNode::Leaf { pane: 22, .. }
                    ));
                    assert!(matches!(
                        **b,
                        crate::ui::tree_sync::DesiredNode::Leaf { pane: 33, .. }
                    ));
                }
            });
            let requests = requests.lock().unwrap();
            assert!(
                !requests.iter().any(|op| matches!(
                    op,
                    ControlRequest::TabClose { .. } | ControlRequest::TabCreate { .. }
                )),
                "unexpected close or recreate: {requests:?}"
            );
            let recovery_ops: Vec<_> = requests
                .iter()
                .filter(|op| {
                    matches!(
                        op,
                        ControlRequest::PaneReplace { .. } | ControlRequest::MachineGet
                    )
                })
                .collect();
            if cli_closed {
                assert!(
                    matches!(
                        &recovery_ops[..],
                        [
                            ControlRequest::PaneReplace { old: 2, .. },
                            ControlRequest::MachineGet
                        ]
                    ),
                    "{requests:?}"
                );
            } else {
                assert!(
                    matches!(
                        &recovery_ops[..],
                        [
                            ControlRequest::PaneReplace { old: 2, .. },
                            ControlRequest::PaneReplace { old: 3, .. },
                            ControlRequest::MachineGet
                        ]
                    ),
                    "{requests:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn refused_hibernate_keeps_the_surviving_editor_and_its_draft(cx: &mut TestAppContext) {
        use crate::ui::host_registry::HostRegistry;
        use gpui::Focusable as _;
        use tty7_core::core::machine::{Machine, Workspace};

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("draft.ts");
        std::fs::write(&path, "// disk\n").unwrap();
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        let target = RemoteTarget::Alias {
            alias: "f04-sleep-refusal-test".into(),
        };
        let (host, server) = fake_wake_peer(&target, true);
        let machine_ws = WorkspaceId::new();
        let (a, b, c, old_born) = app.update_in(&mut vcx, |app, window, cx| {
            let remote = WindowView::on_remote(RemoteRef::new(target, machine_ws));
            app.workspace = remote.id;
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            HostLinks::insert(cx, host, "/tmp".into());
            cx.set_global(super::HeldPaneSpawns::default());
            let tabs: Vec<_> = app
                .tabs
                .iter()
                .enumerate()
                .map(|(i, tab)| {
                    tree_tab(
                        tab.tree_id.get(),
                        PaneNode::Leaf { pane: i as u64 + 1 },
                        false,
                    )
                })
                .collect();
            let ids = (tabs[0].id, tabs[1].id, tabs[2].id, app.tabs[0].born);
            tree_sync::prime_for_test(cx, app.workspace, tabs);
            app.editor_open_on_host(HostRegistry::local(cx), &path, window, cx);
            ids
        });
        let ws = register_window(&app, &mut vcx);
        // The machine refused to sleep B, reordered it ahead of A and deleted C.
        let requests = serve_tree(
            server,
            Machine {
                workspaces: vec![Workspace {
                    id: machine_ws,
                    active_tab: Some(a),
                    tabs: vec![
                        tree_tab(b, PaneNode::Leaf { pane: 2 }, false),
                        tree_tab(a, PaneNode::Leaf { pane: 1 }, false),
                    ],
                    ..Default::default()
                }],
                panes: vec![],
            },
            0,
        );
        run_until(&mut vcx, |vcx| {
            app.update(vcx, |app, _| {
                app.tab_code().and_then(|code| code.active_file()).is_some()
            })
        });
        let input = app.update_in(&mut vcx, |app, window, cx| {
            let input = app.tab_code().unwrap().active_file().unwrap().input.clone();
            input.update(cx, |state, cx| state.insert("// unsaved\n", window, cx));
            assert!(input.focus_handle(cx).is_focused(window));
            input
        });
        let draft = app.update_in(&mut vcx, |app, window, cx| {
            assert!(app.tab_code().unwrap().active_file().unwrap().dirty);
            assert!(app.can_hibernate_tab(1, cx));
            app.hibernate_tab(1, window, cx);
            assert!(app.tabs[1].is_asleep());
            input.read(cx).text().to_string()
        });
        assert_ne!(draft, "// disk\n");
        vcx.update(|_, cx| tree_sync::start_queued_for_test(cx, ws));
        run_until(&mut vcx, |vcx| {
            app.update(vcx, |app, _| {
                app.tabs.iter().all(|tab| tab.tree_id.get() != c)
            })
        });
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(
                app.tabs.iter().map(|t| t.tree_id.get()).collect::<Vec<_>>(),
                vec![b, a]
            );
            assert!(!app.tabs[0].is_asleep());
            assert!(app.tabs[0].code.is_none(), "B must not inherit A's editor");
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            assert_ne!(
                app.tabs[app.active].born, old_born,
                "A must actually be rebuilt"
            );
            assert!(app.closed.is_empty());
            let file = app
                .tab_code()
                .and_then(|code| code.active_file())
                .expect("A lost its editor during authoritative recovery");
            assert_eq!(file.input, input);
            assert!(file.dirty);
            assert_eq!(file.input.read(cx).text().to_string(), draft);
            assert!(input.focus_handle(cx).is_focused(window));
        });
        let _restored_panes = app.update_in(&mut vcx, |app, window, cx| {
            let pending = std::mem::take(&mut cx.global_mut::<super::HeldPaneSpawns>().0);
            assert_eq!(pending.len(), 2);
            let streams: Vec<_> = pending
                .iter()
                .map(|pane| {
                    let id = pane.read(cx).spawn.restore_pane.unwrap();
                    land_test_pane(app, window, cx, pane, id, true)
                })
                .collect();
            assert!(
                input.focus_handle(cx).is_focused(window),
                "pane reattach stole editor focus"
            );
            streams
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "// disk\n");
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        });
        run_until(&mut vcx, |vcx| {
            app.update(vcx, |app, _| {
                !app.tab_code().unwrap().active_file().unwrap().dirty
            })
        });
        assert_eq!(std::fs::read_to_string(path).unwrap(), draft);
        let requests = requests.lock().unwrap();
        let recovery: Vec<_> = requests
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    ControlRequest::TabSetHibernated { .. } | ControlRequest::MachineGet
                )
            })
            .collect();
        assert!(
            matches!(&recovery[..], [
            ControlRequest::TabSetHibernated { tab, hibernated: true, .. },
            ControlRequest::MachineGet,
        ] if *tab == b),
            "{requests:?}"
        );
        assert!(
            !requests
                .iter()
                .any(|op| matches!(op, ControlRequest::TabCreate { .. }))
        );
    }

    fn click_sidebar(vcx: &mut VisualTestContext, selector: &'static str) {
        let position = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"))
            .center();
        vcx.simulate_click(position, Modifiers::none());
        vcx.run_until_parked();
    }

    fn land_b(
        app: &Entity<Tty7App>,
        vcx: &mut VisualTestContext,
        pending: &Entity<PendingPane>,
    ) -> Stream {
        app.update_in(vcx, |app, window, cx| {
            let (parts, stream) =
                quiet_test_shell_parts(22, app.window_workspace(cx), app.workspace, true);
            app.land_pane(
                pending.entity_id(),
                pending,
                Ok(parts),
                app.font_size,
                window,
                cx,
            );
            stream
        })
    }

    #[gpui::test]
    fn sidebar_close_waits_for_a_usable_successor_and_closes_by_id(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams, pending, a, b) = remote_with_sleeping_b(cx, 2);
        app.update(&mut vcx, |app, cx| {
            tree_sync::set_stop_inflight_for_test(cx, app.workspace, b, true)
        });
        let notifications_before = vcx.update(|window, cx| window.notifications(cx).len());
        click_sidebar(&mut vcx, "sidebar-close-0");
        click_sidebar(&mut vcx, "sidebar-close-confirm-0");
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            assert_eq!(app.tabs.len(), 2);
            assert!(app.closed.is_empty());
            assert_eq!(tree_sync::close_intent_for_test(cx, app.workspace, a), None);
            assert_eq!(window.notifications(cx).len(), notifications_before + 1);
            tree_sync::set_stop_inflight_for_test(cx, app.workspace, b, false);
        });
        click_sidebar(&mut vcx, "sidebar-close-0");
        click_sidebar(&mut vcx, "sidebar-close-confirm-0");
        app.update(&mut vcx, |app, cx| {
            assert_eq!(
                app.tabs[app.active].tree_id.get(),
                a,
                "keep A on screen while B connects"
            );
            assert_eq!(tree_sync::close_intent_for_test(cx, app.workspace, a), None);
            app.apply_tab_order(&[1, 0], cx);
        });
        let _b_stream = land_b(&app, &mut vcx, &pending);
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[app.active].tree_id.get(), b);
            let leaf = app.tabs[app.active]
                .pane
                .first_leaf()
                .expect("B has a usable pane");
            assert!(leaf.focus_handle(cx).is_focused(window));
            assert_eq!(app.closed.len(), 1);
            assert_eq!(leaf_pane_id(&app.closed[0].pane), Some(1));
            assert!(tree_sync::close_intent_for_test(cx, app.workspace, a).is_some());
            assert_eq!(tree_sync::close_intent_for_test(cx, app.workspace, b), None);
            let closes: Vec<_> = tree_sync::queued_for_test(cx, app.workspace)
                .into_iter()
                .filter_map(|op| match op {
                    ControlRequest::TabClose { tab, .. } => Some(tab),
                    _ => None,
                })
                .collect();
            assert_eq!(closes, vec![a]);
        });
    }

    #[gpui::test]
    fn opening_a_new_tab_cancels_the_deferred_close_handoff(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams, pending, a, b) = remote_with_sleeping_b(cx, 2);
        click_sidebar(&mut vcx, "sidebar-close-0");
        click_sidebar(&mut vcx, "sidebar-close-confirm-0");
        let (c, _c_stream) = app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.close_after_wake, Some((b, a)));
            let (view, stream) = crate::terminal::view::quiet_test_pane(33, window, cx);
            let tab = super::Tab::new(Pane::leaf(PaneSlot::Ready(view)));
            let id = tab.tree_id.get();
            app.show_new_tab(tab, window, cx);
            (id, stream)
        });
        let _b_stream = land_b(&app, &mut vcx, &pending);
        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.tabs[app.active].tree_id.get(), c);
            assert!(app.tabs.iter().any(|tab| tab.tree_id.get() == a));
            assert!(
                app.tabs
                    .iter()
                    .any(|tab| tab.tree_id.get() == b && !tab.is_asleep())
            );
            assert!(app.closed.is_empty());
            assert!(tree_sync::close_intent_for_test(cx, app.workspace, a).is_none());
        });
    }

    #[gpui::test]
    fn opening_inbox_cancels_foreground_wake_without_cancelling_the_spawn(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams, pending, a, b) = remote_with_sleeping_b(cx, 2);
        click_sidebar(&mut vcx, "sidebar-row-1");
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.activate_after_wake, Some((b, a)));
            app.open_todo(window, cx);
            assert!(app.todo_focus.is_focused(window));
        });
        vcx.run_until_parked();
        let _b_stream = app.update_in(&mut vcx, |app, window, cx| {
            let before = window.focused(cx);
            let (parts, stream) =
                quiet_test_shell_parts(22, app.window_workspace(cx), app.workspace, true);
            app.land_pane(
                pending.entity_id(),
                &pending,
                Ok(parts),
                app.font_size,
                window,
                cx,
            );
            assert!(app.todo_open && !app.recent_open);
            assert!(window.focused(cx) == before, "landing must not move focus");
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            assert!(
                app.tabs
                    .iter()
                    .any(|tab| tab.tree_id.get() == b && !tab.is_asleep())
            );
            stream
        });
    }

    #[gpui::test]
    fn opening_recent_keeps_home_focus_when_a_tab_finishes_waking(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams, pending, a, b) = remote_with_sleeping_b(cx, 2);
        click_sidebar(&mut vcx, "sidebar-row-1");
        let _b_stream = app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.activate_after_wake, Some((b, a)));
            app.open_recent(window, cx);
            assert!(app.home_focus.is_focused(window));
            let stream = land_test_pane(app, window, cx, &pending, 22, true);
            assert!(app.todo_open && app.recent_open);
            assert!(app.home_focus.is_focused(window));
            assert_eq!(app.tabs[app.active].tree_id.get(), a);
            assert!(
                app.tabs
                    .iter()
                    .any(|tab| tab.tree_id.get() == b && !tab.is_asleep())
            );
            stream
        });
    }

    #[gpui::test]
    fn wake_landing_before_send_recovers_on_same_instance_reconnect(cx: &mut TestAppContext) {
        use crate::ui::remote_workspace::finish_same_instance_reconnect_for_test;
        use tty7_core::core::machine::{Machine, Workspace};
        for unserved in [false, true] {
            let (app, mut vcx, mut streams, pending, a, b) = remote_with_sleeping_b(cx, 2);
            let ws = register_window(&app, &mut vcx);
            let remote = vcx.update(|_, cx| WorkspaceStore::remote_ref(cx, ws).unwrap());
            let (host, server) = fake_wake_peer(&remote.target, true);
            let machine = Machine {
                workspaces: vec![Workspace {
                    id: remote.workspace,
                    active_tab: Some(a),
                    tabs: vec![tree_tab(a, PaneNode::Leaf { pane: 1 }, false)],
                    ..Default::default()
                }],
                panes: Vec::new(),
            };
            let requests = serve_tree(server, machine, 0);
            click_sidebar(&mut vcx, "sidebar-row-1");
            // EOF on the connected fake peer, or a peer that no longer serves
            // the tree. The already-dialed candidate can still arrive.
            if unserved {
                let (peer, server) = fake_wake_peer(&remote.target, false);
                streams.push(server);
                vcx.update(|_, cx| HostLinks::insert(cx, peer, "/tmp".into()));
            } else {
                drop(streams.pop().unwrap());
                run_until(&mut vcx, |vcx| {
                    vcx.update(|_, cx| {
                        matches!(
                            tree_sync::tree_control_for(cx, remote.host_id()),
                            tree_sync::TreeLink::Down
                        )
                    })
                });
            }
            let _b_stream = app.update_in(&mut vcx, |app, window, cx| {
                cx.set_global(super::HeldPaneSpawns::default());
                tree_sync::allow_pump_for_test(cx, ws);
                let stream = land_test_pane(app, window, cx, &pending, 22, true);
                assert!(
                    app.tabs
                        .iter()
                        .any(|t| t.tree_id.get() == b && !t.is_asleep())
                );
                assert!(tree_sync::queued_for_test(cx, ws).is_empty());
                stream
            });
            vcx.run_until_parked();
            // Unserved goes straight to an owed retry; Down is still waiting
            // for the link. Reconnect must preserve both forms of recovery.
            assert_eq!(
                vcx.update(|_, cx| tree_sync::wake_recovery_is_owed_for_test(cx, ws)),
                unserved
            );
            vcx.update(|_, cx| {
                finish_same_instance_reconnect_for_test(
                    cx,
                    &remote.target,
                    crate::ui::remote_connect::Connected {
                        host,
                        home: "/tmp".into(),
                    },
                )
            });
            run_until(&mut vcx, |vcx| {
                app.update(vcx, |app, _| {
                    app.tabs.len() == 1 && app.tabs[0].tree_id.get() == a
                })
            });
            app.update(&mut vcx, |app, cx| {
                app.save_session(cx);
                assert!(tree_sync::queued_for_test(cx, ws).is_empty());
                assert!(tree_sync::close_intent_for_test(cx, ws, b).is_none());
            });
            let requests = requests.lock().unwrap();
            assert!(requests.contains(&ControlRequest::MachineGet));
            assert!(
                !requests.iter().any(|op| matches!(
                    op,
                    ControlRequest::PaneReplace { .. }
                        | ControlRequest::TabCreate { .. }
                        | ControlRequest::TabClose { .. }
                )),
                "stale layout must not be sent: {requests:?}"
            );
        }
    }

    #[gpui::test]
    fn sidebar_wake_activates_only_if_the_click_is_still_the_selection(cx: &mut TestAppContext) {
        for scenario in ["select", "background", "select C", "reselect A"] {
            let (app, mut vcx, _streams, pending, a, b) = remote_with_sleeping_b(cx, 3);
            let c = app.update(&mut vcx, |app, _| app.tabs[2].tree_id.get());
            if scenario == "background" {
                // Same calls as the context menu's Wake handler. The popup
                // itself is not used here: its entity leaks in the GPUI harness.
                app.update_in(&mut vcx, |app, window, cx| {
                    let index = app.hibernate_menu_target(b, true).unwrap();
                    assert!(!app.wake_tab(index, window, cx));
                });
            } else {
                click_sidebar(&mut vcx, "sidebar-row-1");
            }
            app.update(&mut vcx, |app, _| {
                assert_eq!(app.tabs[app.active].tree_id.get(), a);
                assert!(app.tabs[1].is_asleep());
            });
            let expected = match scenario {
                "select" => b,
                "select C" => {
                    click_sidebar(&mut vcx, "sidebar-row-2");
                    c
                }
                "reselect A" => {
                    click_sidebar(&mut vcx, "sidebar-row-0");
                    a
                }
                _ => a,
            };
            app.update(&mut vcx, |app, cx| app.apply_tab_order(&[1, 2, 0], cx));
            let _b_stream = land_b(&app, &mut vcx, &pending);
            app.update_in(&mut vcx, |app, _, _| {
                assert_eq!(app.tabs[0].tree_id.get(), b);
                assert!(!app.tabs[0].is_asleep());
                assert_eq!(app.tabs[app.active].tree_id.get(), expected, "{scenario}");
            });
            if scenario == "select" {
                // The keyboard follows the handover, one frame behind the
                // click that asked for the tab.
                crate::ui::app::test_window::draw_frames(&mut vcx, 1);
                app.update_in(&mut vcx, |app, window, cx| {
                    let leaf = app.tabs[app.active].pane.first_leaf().unwrap();
                    assert!(leaf.focus_handle(cx).is_focused(window));
                });
            }
        }
    }

    use crate::core::session::SessionPane;
    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::pane::Pane;

    fn leaf_pane_id(pane: &SessionPane) -> Option<u64> {
        match pane {
            SessionPane::Leaf { pane_id, .. } => *pane_id,
            SessionPane::Split { .. } => None,
        }
    }

    /// Asleep, a tab holds nothing running and still holds its place: the
    /// pane id the wake restores from, the name it had on screen, and a seat in
    /// the sync that tells the machine it is asleep rather than gone.
    #[gpui::test]
    fn a_sleeping_tab_keeps_its_place_its_pane_and_its_name(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update_in(&mut vcx, |app, window, cx| {
            let pane_id = app.tabs[1]
                .pane
                .first_leaf()
                .and_then(|slot| slot.terminal().cloned())
                .expect("tab 1 has a pane")
                .read(cx)
                .pane_id;
            let (before, _) = app.tabs[1].label_view(Some(window), cx);
            let group = crate::core::group_key::GroupId::new();
            app.tabs[1].group.set(Some(group));

            app.put_to_sleep(1, window, cx);

            assert_eq!(app.tabs.len(), 2, "sleeping is not closing");
            let tab = &app.tabs[1];
            assert!(tab.is_asleep());
            assert!(matches!(tab.pane, Pane::Empty));
            assert!(tab.pane.terminals().is_empty(), "nothing is left running");
            assert_eq!(tab.asleep_layout().and_then(leaf_pane_id), Some(pane_id));
            let (after, _) = tab.label_view(Some(window), cx);
            assert_eq!(
                format!("{:?}", after.label()),
                format!("{:?}", before.label()),
                "it is called what it was called while awake"
            );
            assert!(!after.live);
            assert_eq!(tab.group.get(), Some(group));

            let (desired, _, held) = crate::ui::tree_sync::desired_tabs(app, cx);
            assert!(held.is_empty(), "a sleeping tab is not a tab gone missing");
            assert_eq!(desired.len(), 2);
            assert!(!desired[0].hibernated);
            assert!(desired[1].hibernated);
            match &desired[1].root {
                crate::ui::tree_sync::DesiredNode::Leaf { pane, .. } => assert_eq!(*pane, pane_id),
                other => panic!("expected the one leaf, got {other:?}"),
            }
        });
    }

    #[gpui::test]
    fn a_split_wake_retries_only_the_missing_candidate(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, _, cx| {
            let a = app.tabs[0].pane.first_leaf().unwrap().clone();
            let b = app.tabs[1].pane.first_leaf().unwrap().clone();
            let layout = SessionPane::Split {
                axis: super::SessionAxis::Horizontal,
                ratio: 0.4,
                a: Box::new(super::pane_to_session(&app.tabs[0].pane, cx)),
                b: Box::new(super::pane_to_session(&app.tabs[1].pane, cx)),
            };
            let mut slots = Vec::new();
            let mut attempt = 0;
            assert!(
                super::stage_wake(&layout, &mut slots, |_, _| {
                    attempt += 1;
                    (attempt == 1).then(|| a.clone())
                })
                .is_none()
            );
            let mut retries = 0;
            let complete = super::stage_wake(&layout, &mut slots, |_, previous| {
                previous.cloned().or_else(|| {
                    retries += 1;
                    Some(b.clone())
                })
            })
            .unwrap();
            assert_eq!(retries, 1);
            assert_eq!(complete.leaves().len(), 2);
        });
    }

    #[gpui::test]
    fn a_menu_opened_before_reorder_or_removal_cannot_stop_the_replacement(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        app.update_in(&mut vcx, |app, _, _| {
            let target = app.tabs[1].tree_id.get();
            app.tabs.swap(1, 2);
            assert_eq!(app.hibernate_menu_target(target, false), Some(2));
            assert_eq!(app.hibernate_menu_target(target, true), None);
            app.tabs.remove(2);
            assert_eq!(app.hibernate_menu_target(target, false), None);
        });
    }

    /// Looking at a tab is what wakes it, so the window has to keep one awake
    /// to look at; the tab shown in a sleeping one's place is the nearest awake tab.
    #[gpui::test]
    fn the_last_awake_tab_has_nothing_to_hand_the_window_to(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.awake_tab_besides(0), Some(1));

            app.put_to_sleep(2, window, cx);
            assert_eq!(app.awake_tab_besides(0), Some(1));

            app.put_to_sleep(1, window, cx);
            assert_eq!(app.awake_tab_besides(0), None);
            assert!(
                !app.can_hibernate_tab(0, cx),
                "the last awake tab stays awake"
            );
            assert!(
                !app.can_hibernate_tab(1, cx),
                "nor is a sleeping tab put to sleep twice"
            );
        });
    }

    /// Closing a sleeping tab closes it like any other, and what Reopen Closed
    /// Tab gets back is the layout it slept with — not the empty stand-in.
    #[gpui::test]
    fn a_sleeping_tab_closes_into_what_it_would_have_woken_as(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update_in(&mut vcx, |app, window, cx| {
            app.put_to_sleep(1, window, cx);
            let layout_id = app.tabs[1].asleep_layout().and_then(leaf_pane_id);
            assert!(layout_id.is_some());

            app.close_tab(1, window, cx);

            assert_eq!(app.tabs.len(), 1);
            let closed = app.closed.last().expect("the closed tab is remembered");
            assert_eq!(leaf_pane_id(&closed.pane), layout_id);
            assert!(!closed.hibernated, "reopening brings it back awake");
        });
    }
}
