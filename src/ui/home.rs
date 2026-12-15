use std::time::Duration;

use gpui::{
    AnimationExt as _, App, Context, KeyDownEvent, Keystroke, MouseButton, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};

use crate::core::actions::{NewTab, OpenSettings, ReopenClosedTab, TogglePalette};
use crate::core::session::{SessionPane, SessionTab};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};

const LOGO: [&str; 4] = [
    " ▄▄▄ ▄▄▄ ▄  ▄ ▄▄▄▄",
    "  █   █  █  █    █",
    "  █   █  ▀▄▄█   █",
    "  ▀▄  ▀▄ ▄▄▄▀  █  ",
];

const LOGO_PX: f32 = 20.0;

/// What a window with no tabs open can actually do. `SplitRight`/`SplitDown`
/// were listed here too, but both need a pane to split and return without a
/// word when there is none — the home page was advertising two chords that do
/// nothing from the only screen that offers them. `ReopenClosedTab` earns its
/// row only while something is on the closed stack.
const HOME_SHORTCUTS: [&str; 4] = ["NewTab", "ReopenClosedTab", "TogglePalette", "OpenSettings"];

const CLOSED_LABEL_MAX: usize = 20;

fn closed_tab_label(tab: &SessionTab) -> Option<String> {
    if let Some(name) = tab.name.as_ref() {
        let name = name.trim();
        if !name.is_empty() {
            return Some(clamp_label(name));
        }
    }
    first_leaf_cwd(&tab.pane)
        .and_then(|p| p.file_name())
        .map(|s| clamp_label(&s.to_string_lossy()))
}

fn first_leaf_cwd(pane: &SessionPane) -> Option<&std::path::PathBuf> {
    match pane {
        SessionPane::Leaf { cwd, .. } => cwd.as_ref(),
        SessionPane::Split { a, b, .. } => first_leaf_cwd(a).or_else(|| first_leaf_cwd(b)),
    }
}

fn clamp_label(s: &str) -> String {
    if s.chars().count() > CLOSED_LABEL_MAX {
        format!("{}…", s.chars().take(CLOSED_LABEL_MAX).collect::<String>())
    } else {
        s.to_string()
    }
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

const DAY: u64 = 86_400;

/// How long something has been going on, as short as a status line can take
/// it: `<1m`, `14m`, `2h`, `3d`. Whole minutes at the finest, so a label
/// built from it changes once a minute, not on every frame or tray poll.
pub(crate) fn compact_age(secs: u64) -> String {
    let unit = |key, n: u64| t_fmt(key, &[("count", &n.to_string())]);
    match secs {
        s if s < 60 => t(L10nKey::AgeUnderMinute).to_string(),
        s if s < 3_600 => unit(L10nKey::AgeMinutes, s / 60),
        s if s < DAY => unit(L10nKey::AgeHours, s / 3_600),
        s => unit(L10nKey::AgeDays, s / DAY),
    }
}

/// "waiting 3m": the line the tray and the switcher put beside an agent that
/// has been blocked on the user for `secs`.
pub(crate) fn waiting_for(secs: u64) -> String {
    t_fmt(L10nKey::AgentWaitingFor, &[("age", &compact_age(secs))])
}

/// The first keystroke bound to `action`, as a `Keystroke`.
///
/// `key_hint` below formats one of these into text. Callers that hand the
/// chord to a `Tooltip` want the stroke itself: a `Kbd` built from it renders
/// as a shortcut — a step down in size and colour from the label — where a
/// formatted string can only be concatenated onto the end of one.
pub(crate) fn key_stroke(action: &str, cx: &App) -> Option<Keystroke> {
    let spec = crate::ui::keymap::effective_key(action, cx)?;
    let first = spec.split_whitespace().next()?;
    Keystroke::parse(first).ok()
}

pub(crate) fn key_hint(action: &str, cx: &App) -> Option<String> {
    Some(Kbd::format(&key_stroke(action, cx)?))
}

fn home_shortcut_label(action: &str, closed: Option<&str>) -> String {
    let label = match action {
        "NewTab" => crate::ui::i18n::t(crate::ui::i18n::L10nKey::HomeNewTab),
        "ReopenClosedTab" => crate::ui::i18n::t(crate::ui::i18n::L10nKey::HomeReopenClosedTab),
        "TogglePalette" => crate::ui::i18n::t(crate::ui::i18n::L10nKey::HomeCommandPalette),
        "SplitRight" => crate::ui::i18n::t(crate::ui::i18n::L10nKey::HomeSplitRight),
        "SplitDown" => crate::ui::i18n::t(crate::ui::i18n::L10nKey::HomeSplitDown),
        "OpenSettings" => crate::ui::i18n::t(crate::ui::i18n::L10nKey::HomeSettings),
        _ => action,
    };
    if action == "ReopenClosedTab" {
        if let Some(name) = closed {
            return t_fmt(L10nKey::HomeReopenNamed, &[("name", name)]);
        }
    }
    label.to_string()
}

impl Tty7App {
    pub(crate) fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, foreground, accent) = (theme.muted_foreground, theme.foreground, theme.primary);

        let mut logo = v_flex()
            .font_family(self.font_family.clone())
            .text_size(px(LOGO_PX))
            .line_height(px(LOGO_PX))
            .text_color(muted);
        let (last, head) = LOGO.split_last().expect("LOGO is non-empty");
        for line in head {
            logo = logo.child(*line);
        }
        // `invisible()` rather than a zero opacity or dropping the child: the
        // block keeps its width either way, so the logo does not step sideways
        // twice a second.
        logo = logo.child(
            h_flex().child(*last).child(
                div()
                    .text_color(accent)
                    .when(!self.home_cursor_on, |cursor| cursor.invisible())
                    .child("▌"),
            ),
        );

        let closed_hint = self.closed.last().and_then(closed_tab_label);
        let nothing_to_reopen = self.closed.is_empty();
        let mut list = v_flex().gap_2().w(px(340.)).text_sm().text_color(muted);
        for action in HOME_SHORTCUTS {
            if action == "ReopenClosedTab" && nothing_to_reopen {
                continue;
            }
            let emphasized = closed_hint.is_some() && action == "ReopenClosedTab";
            let label = home_shortcut_label(action, closed_hint.as_deref());
            list = list.child(
                Button::new(action)
                    .ghost()
                    .w_full()
                    .min_h(gpui::rems(2.625))
                    .rounded(crate::ui::rounding::CARD_RADIUS)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .text_color(muted)
                            .when(emphasized || action == "NewTab", |row| {
                                row.text_color(foreground)
                            })
                            .child(label)
                            .children(key_stroke(action, cx).map(Kbd::new)),
                    )
                    .on_click(move |_, window, cx| {
                        let command: Box<dyn gpui::Action> = match action {
                            "NewTab" => Box::new(NewTab),
                            "ReopenClosedTab" => Box::new(ReopenClosedTab),
                            "TogglePalette" => Box::new(TogglePalette),
                            "OpenSettings" => Box::new(OpenSettings),
                            _ => return,
                        };
                        window.dispatch_action(command, cx);
                    }),
            );
        }

        let status = self.render_remote_status_strip(cx);
        let failure = self.startup_error.clone().map(|text| {
            div()
                .max_w(px(420.))
                .text_sm()
                .text_center()
                .text_color(cx.theme().danger)
                .child(text)
        });

        v_flex()
            .id("home-page")
            .track_focus(&self.home_focus)
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(48.))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.home_focus.is_focused(window)
                    && ev.keystroke.key == "enter"
                    && !ev.keystroke.modifiers.modified()
                {
                    this.new_tab(window, cx);
                }
            }))
            .child(logo)
            .children(failure)
            .children(status)
            .child(list)
            .with_animation(
                "home-fade-in",
                crate::ui::motion::animation(Duration::from_millis(
                    crate::ui::tab_strip::TRANSITION_MS,
                ))
                .with_easing(gpui::ease_out_quint()),
                |page, delta| page.opacity(delta),
            )
    }

    fn render_remote_status_strip(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let machine = self.remote_machine_label(cx);
        let status = self.remote_status(cx)?;
        let message = status.strip_message(&machine)?;
        // An install in flight replaces both halves of the strip: its own line
        // instead of the complaint that is being answered, and no button, since
        // pressing Update Server again would start a second one on top of it.
        let installing = self.remote_strip_progress(cx);
        let action = installing
            .is_none()
            .then(|| self.remote_strip_action(&status, cx))
            .flatten();
        let message = match installing {
            Some(phase) => format!(
                "{machine} — {}",
                crate::ui::remote_workspace::install_phase_caption(phase)
            ),
            None => message,
        };
        Some(
            crate::ui::remote_workspace::status_card(cx)
                .child(
                    crate::ui::remote_workspace::status_row()
                        .child(gpui_component::Icon::new(IconName::Globe))
                        .child(crate::ui::remote_workspace::status_message(message))
                        .when_some(action, |this, (label, action)| {
                            this.child(
                                Button::new("home-remote-status-action")
                                    .flex_shrink_0()
                                    .label(label)
                                    .ghost()
                                    .small()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run_strip_action(action.clone(), window, cx);
                                    }))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    }),
                            )
                        }),
                )
                .when_some(installing, |this, phase| {
                    this.child(crate::ui::remote_workspace::install_progress_bar(phase, cx))
                }),
        )
    }
}

#[cfg(test)]
mod strip_layout_tests {
    use crate::core::session::{RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceStore};
    use crate::daemon::install::{InstallPhase, InstallProgress as _};
    use crate::ui::remote_connect::HostChoice;
    use crate::ui::remote_workspace::ConnectFlow;
    use gpui::{TestAppContext, VisualTestContext, px, size};

    fn box_at(port: u16) -> RemoteTarget {
        RemoteTarget::Direct {
            user: "hw".into(),
            host: "build-box".into(),
            port,
        }
    }

    /// The home page on a remote workspace, sized to order, with the strip
    /// showing either an install in flight or a failure to explain.
    fn home_strip(
        cx: &mut TestAppContext,
        width: f32,
        installing: Option<InstallPhase>,
        failure: Option<&str>,
    ) -> VisualTestContext {
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        let workspace = app.read_with(&vcx, |app, _| app.workspace);
        // A port per case: the install progress table is a process-wide static
        // keyed by machine, and these tests share a process.
        let target = box_at(if installing.is_some() { 22 } else { 2222 });
        vcx.update(|_, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![WindowView {
                        id: workspace,
                        host: Some(RemoteRef::new(target.clone(), workspace)),
                        open: true,
                        ..Default::default()
                    }],
                    active: Some(workspace),
                },
            );
        });
        if let Some(phase) = installing {
            crate::ui::remote_connect::GuiInstallProgress.report(&target.connection_key(), phase);
        }
        if let Some(error) = failure {
            app.update_in(&mut vcx, |app, _, _| {
                app.connect = Some(ConnectFlow::Failed {
                    choice: HostChoice {
                        target: target.clone(),
                        label: "build-box".into(),
                        detail: String::new(),
                    },
                    error: error.to_string(),
                });
            });
        }
        vcx.simulate_resize(size(px(width), px(900.)));
        app.update_in(&mut vcx, |_, _, cx| cx.notify());
        vcx.run_until_parked();
        vcx
    }

    /// #774's first screenshot shows a copy bar running from inside a
    /// quarter-width card to the window's right edge. That escape does not
    /// reproduce here — `w_full` resolved against the card in every window
    /// width tried, before the fix as well as after — so this is a guard on the
    /// property, not the reproduction of a failure. It holds by construction
    /// now that the card has a width of its own; it did not before.
    #[gpui::test]
    fn the_copy_bar_stays_inside_the_home_strip(cx: &mut TestAppContext) {
        let full = InstallPhase::Uploading {
            done: 9_227_468,
            total: 9_227_468,
        };
        for width in [1440.0, 900.0, 480.0] {
            let mut vcx = home_strip(cx, width, Some(full), None);
            let card = vcx
                .debug_bounds("remote-status-card")
                .expect("an install in flight draws the strip");
            let bar = vcx.debug_bounds("remote-install-bar").expect("and its bar");
            assert!(
                bar.left() >= card.left() && bar.right() <= card.right(),
                "at {width}px the bar {bar:?} left its card {card:?}"
            );
            assert!(
                card.left() >= px(0.) && card.right() <= px(width),
                "and the card stays in the window: {card:?}"
            );
        }
    }

    /// A startup failure now carries the far end's own words, so the strip's
    /// message is a paragraph rather than a phrase. Laid out in one row it
    /// stretched the card until both ran off the right of the window, taking
    /// the retry button with them — #774's second and third screenshots.
    #[gpui::test]
    fn a_long_failure_wraps_instead_of_stretching_the_card(cx: &mut TestAppContext) {
        let long = "the remote tty7-server did not start: \
                    /home/hw/.local/share/tty7/bin/tty7-server-c8p6 exited with status 1 before \
                    it answered on the control socket; last probe said: no control server at \
                    /home/hw/.config/tty7/control.sock";

        let mut short = home_strip(cx, 1440.0, None, Some("connection refused"));
        let short_card = short
            .debug_bounds("remote-status-card")
            .expect("strip drawn");
        let short_message = short
            .debug_bounds("remote-status-message")
            .expect("message drawn");

        let mut wide = home_strip(cx, 1440.0, None, Some(long));
        let long_card = wide
            .debug_bounds("remote-status-card")
            .expect("strip drawn");
        let long_message = wide
            .debug_bounds("remote-status-message")
            .expect("message drawn");

        assert_eq!(
            short_card.size.width, long_card.size.width,
            "the card's width is the card's, not the message's"
        );
        assert!(
            long_card.right() <= px(1440.),
            "and it stays in the window: {long_card:?}"
        );
        assert!(
            long_message.size.height > short_message.size.height,
            "a message that does not fit gets taller, not wider: \
             {long_message:?} against {short_message:?}"
        );
        assert!(
            long_message.right() <= long_card.right(),
            "and never reaches past the card: {long_message:?} in {long_card:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::set_locale;
    use std::path::PathBuf;

    fn leaf(cwd: Option<&str>) -> SessionPane {
        SessionPane::Leaf {
            shell: None,
            cwd: cwd.map(PathBuf::from),
            pane_id: None,
            ssh_spec: None,
            agent: None,
            agent_session_id: None,
            agent_launch_argv: None,
        }
    }

    #[test]
    fn closed_tab_label_prefers_the_user_set_name() {
        let tab = SessionTab {
            name: Some("build".into()),
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: leaf(Some("/work/getty")),
        };
        assert_eq!(closed_tab_label(&tab).as_deref(), Some("build"));
    }

    #[test]
    fn closed_tab_label_falls_back_to_the_first_leaf_cwd_dir_name() {
        let tab = SessionTab {
            name: None,
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: leaf(Some("/work/getty")),
        };
        assert_eq!(closed_tab_label(&tab).as_deref(), Some("getty"));

        let tab = SessionTab {
            name: Some("   ".into()),
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: leaf(Some("/work/getty")),
        };
        assert_eq!(closed_tab_label(&tab).as_deref(), Some("getty"));
    }

    #[test]
    fn closed_tab_label_searches_splits_for_the_first_cwd() {
        let tab = SessionTab {
            name: None,
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: SessionPane::Split {
                axis: crate::core::session::SessionAxis::Horizontal,
                ratio: 0.5,
                a: Box::new(leaf(None)),
                b: Box::new(leaf(Some("/tmp/demo"))),
            },
        };
        assert_eq!(closed_tab_label(&tab).as_deref(), Some("demo"));
    }

    #[test]
    fn closed_tab_label_is_none_when_nothing_is_known() {
        let unnamed = SessionTab {
            name: None,
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: leaf(None),
        };
        assert_eq!(closed_tab_label(&unnamed), None);
        let root = SessionTab {
            name: None,
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: leaf(Some("/")),
        };
        assert_eq!(closed_tab_label(&root), None);
    }

    #[test]
    fn closed_tab_label_clamps_runaway_names() {
        let tab = SessionTab {
            name: Some("a".repeat(40)),
            tree_id: None,
            group: None,
            last_auto: None,
            hibernated: false,
            asleep_view: None,
            pane: leaf(None),
        };
        let label = closed_tab_label(&tab).unwrap();
        assert_eq!(label.chars().count(), CLOSED_LABEL_MAX + 1);
        assert!(label.ends_with('…'));
    }

    #[test]
    fn waiting_age_reads_in_whole_units() {
        set_locale("en");
        assert_eq!(waiting_for(0), "waiting <1m");
        assert_eq!(waiting_for(59), "waiting <1m");
        assert_eq!(waiting_for(60), "waiting 1m");
        assert_eq!(waiting_for(3 * 60 + 59), "waiting 3m");
        assert_eq!(waiting_for(3_600), "waiting 1h");
        assert_eq!(waiting_for(26 * 3_600), "waiting 1d");

        set_locale("zh-CN");
        assert_eq!(waiting_for(180), "已等待 3 分钟");
    }

    #[test]
    fn every_home_shortcut_ships_with_a_chord_to_show() {
        let defaults = crate::ui::keymap::default_bindings();
        for action in HOME_SHORTCUTS {
            let key = defaults
                .iter()
                .find(|(a, _)| *a == action)
                .unwrap_or_else(|| panic!("{action} is not a bindable action"))
                .1;
            assert!(
                !key.is_empty(),
                "{action} has no default chord, so its home row would read as a bare label"
            );
        }
    }

    #[test]
    fn the_home_list_leaves_out_what_an_empty_window_cannot_do() {
        for action in ["SplitRight", "SplitDown", "CloseActiveTab", "RenameTab"] {
            assert!(
                !HOME_SHORTCUTS.contains(&action),
                "{action} needs a pane, and the home page is what a window shows without one"
            );
        }
    }

    #[test]
    fn logo_rows_never_exceed_the_first_row_width() {
        let width = LOGO[0].chars().count();
        for row in &LOGO {
            assert!(row.chars().count() <= width, "row {row:?} exceeds {width}");
        }
    }
}
