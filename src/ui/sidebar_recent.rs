//! The Recent page: one chronological list of every conversation Pi and
//! Claude Code left on this machine, newest first.
//!
//! Ideas used to share this page. They now live in the Inbox, which is where a
//! pending thought belongs; Recent is a history browser and nothing else, so a
//! row is always resumable and nothing on the page competes with the list.
//!
//! Projects are a filter, not a grouping. A checkout with fifty conversations
//! would push every other project off the page if it owned a section, so the
//! projects sit in one horizontal pill row above the list and narrow it in
//! place; the list itself stays flat and newest-first.

use gpui::{
    AnimationExt as _, AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, Icon, InteractiveElementExt as _, h_flex, v_flex};

use crate::core::cli_agent::AgentStatus;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::sidebar_motion::sticky;
use crate::ui::sidebar_rows::compact_time_ago;
use crate::ui::todo::kind_ink;

/// One conversation, at the page's resting rhythm: two lines, room around them,
/// and a hair of air between neighbours so a hover fill reads as one row rather
/// than a slab. Grows with the sidebar font the same way the sidebar's own rows
/// do, and never shrinks below the 56px a two-line row needs at default size.
fn row_height(scale: f32) -> f32 {
    // Two 18px lines, the gap between them, and 8px above and below.
    (41. * scale + 16.).max(56.)
}

/// The air between rows: enough that two hover fills never touch.
const ROW_GAP: f32 = 1.;

impl Tty7App {
    pub(crate) fn open_recent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_wake_activation();
        self.remember_active_pane(window, cx);
        self.todo_open = true;
        self.recent_open = true;
        self.home_focus.focus(window, cx);
        self.refresh_recent_sessions(cx);
        cx.notify();
    }

    pub(crate) fn render_recent(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let config = cx.global::<crate::core::config::Config>();
        let family = config
            .sidebar_font_family
            .clone()
            .map(SharedString::from)
            .unwrap_or_else(|| crate::ui::theme::stock_ui_font(cx));
        let scale = config.sidebar_font_size / crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT;
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);

        // Every project the history holds, biggest first: the filter row is an
        // index of what is on the page, so its order follows the page.
        let mut projects: Vec<(String, usize)> = Vec::new();
        for conversation in &self.recent_sessions {
            let Some(name) = conversation.project_name() else {
                continue;
            };
            match projects.iter_mut().find(|(known, _)| *known == name) {
                Some((_, count)) => *count += 1,
                None => projects.push((name, 1)),
            }
        }
        projects.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        // A filter whose last conversation is gone applies to nothing; the scan
        // clears it too, this only keeps a frame from rendering an empty list.
        let active = self
            .recent_project_filter
            .clone()
            .filter(|project| projects.iter().any(|(name, _)| name == project));
        let live = self
            .recent_sessions
            .iter()
            .filter(|row| {
                matches!(
                    self.live_session(row.agent, &row.session_id, cx)
                        .map(|(_, status)| status),
                    Some(AgentStatus::Working | AgentStatus::Waiting)
                )
            })
            .count();
        let summary = if live > 0 {
            t_fmt(
                L10nKey::SidebarRecentSummaryLive,
                &[
                    ("sessions", &self.recent_sessions.len().to_string()),
                    ("projects", &projects.len().to_string()),
                    ("live", &live.to_string()),
                ],
            )
        } else {
            t_fmt(
                L10nKey::SidebarRecentSummary,
                &[
                    ("sessions", &self.recent_sessions.len().to_string()),
                    ("projects", &projects.len().to_string()),
                ],
            )
        };

        let mut pills: Vec<AnyElement> = vec![self.recent_project_pill(
            None,
            t(L10nKey::SidebarRecentAllProjects),
            self.recent_sessions.len(),
            active.is_none(),
            rem,
            cx,
        )];
        pills.extend(projects.iter().map(|(name, count)| {
            self.recent_project_pill(
                Some(name.clone()),
                name.clone(),
                *count,
                active.as_deref() == Some(name.as_str()),
                rem,
                cx,
            )
        }));

        v_flex()
            .id("recent-page")
            .track_focus(&self.home_focus)
            .absolute()
            .inset_0()
            .size_full()
            .min_h_0()
            .bg(cx.theme().background)
            // The page's own name and the size of what is under it: how many
            // conversations, how many projects, and how many are being worked
            // on right now. Same type as the Inbox title, and the same 56px
            // row; the rule below it is what the filter row sticks to.
            .child(
                h_flex()
                    .pt(px(16.))
                    .px(px(18.))
                    .pb(px(12.))
                    .flex_shrink_0()
                    .items_baseline()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight(650.))
                            .text_color(cx.theme().foreground)
                            .child(t(L10nKey::SidebarRecentGroup)),
                    )
                    .child(
                        div()
                            .text_size(px(0.75 * rem))
                            .text_color(dim)
                            .child(summary),
                    ),
            )
            // One row of projects, above the scrolling list rather than in it,
            // so it stays put while the conversations move under it.
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(18.))
                    .pt(px(8.))
                    .pb(px(8.))
                    .child(
                        h_flex()
                            .id("recent-project-filters")
                            .gap(px(6.))
                            .px(px(8.))
                            .overflow_x_scroll()
                            .children(pills),
                    ),
            )
            .child(self.sidebar_recent_area(family, scale, window, cx))
            .into_any_element()
    }

    /// One project pill. The active one is a filled surface with no fence; the
    /// rest are quiet outlines that lean towards the hover wash.
    fn recent_project_pill(
        &self,
        project: Option<String>,
        label: impl Into<SharedString>,
        count: usize,
        active: bool,
        rem: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label: SharedString = label.into();
        let muted = cx.theme().muted_foreground;
        let text = cx.theme().sidebar_foreground;
        let hover = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().sidebar.hover);
        let ink = if active { gpui::white() } else { muted };
        let count_ink: gpui::Hsla = if active {
            gpui::rgb(0xb9c2d0).into()
        } else {
            dim_ink(cx)
        };
        let filter = project.clone();
        h_flex()
            .id(SharedString::from(format!(
                "recent-project-{}",
                project.as_deref().unwrap_or("*")
            )))
            .h(px(28.))
            .px(px(12.))
            .flex_shrink_0()
            .items_center()
            .gap(px(5.))
            .rounded(px(14.))
            .cursor_pointer()
            .text_size(px(0.75 * rem))
            .text_color(ink)
            .when(active, |pill| pill.bg(gpui::rgb(0x30353d)))
            .when(!active, |pill| {
                pill.border_1()
                    .border_color(cx.theme().border)
                    .hover(|s| s.bg(hover).text_color(text))
            })
            .when(project.is_some(), |pill| {
                pill.child(
                    Icon::empty()
                        .path("icons/folder.svg")
                        .size(px(11.))
                        .text_color(ink),
                )
            })
            .child(div().child(label))
            .child(
                div()
                    .ml(px(1.))
                    .text_size(px(0.6875 * rem))
                    .text_color(count_ink)
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_recent_project(filter.clone(), cx);
            }))
            .into_any_element()
    }

    pub(crate) fn sidebar_recent_area(
        &self,
        family: gpui::SharedString,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = window;
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let hover = gpui::rgb(sf.hover);
        let motion_on = crate::ui::tab_strip::badge_motion_enabled();
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
        let sidebar_family = family.to_string();
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let active_project = self.recent_project_filter.clone();

        let shown: Vec<crate::ui::recent_sessions::RecentConversation> = self
            .recent_sessions
            .iter()
            .filter(|conversation| match &active_project {
                Some(project) => conversation.project_name().as_deref() == Some(project.as_str()),
                None => true,
            })
            .cloned()
            .collect();

        let rows: Vec<AnyElement> = if self.recent_sessions.is_empty() {
            vec![
                div()
                    .w_full()
                    .py(px(40.))
                    .flex()
                    .justify_center()
                    .text_size(px(0.75 * rem))
                    .text_color(dim)
                    .child(t(L10nKey::SidebarNoRecentSessions))
                    .into_any_element(),
            ]
        } else if shown.is_empty() {
            vec![
                div()
                    .w_full()
                    .py(px(40.))
                    .flex()
                    .justify_center()
                    .text_size(px(0.75 * rem))
                    .text_color(dim)
                    .child(t(L10nKey::SidebarRecentNoMatches))
                    .into_any_element(),
            ]
        } else {
            shown
                .iter()
                .enumerate()
                .map(|(index, conversation)| {
                    let key = conversation.key();
                    let selected = self.recent_selected.as_deref() == Some(key.as_str());
                    let row_bg = if selected {
                        cx.theme().list_active
                    } else {
                        cx.theme().transparent
                    };
                    let hover_group = SharedString::from(format!("recent-row-{key}"));
                    let hover_key = SharedString::from(format!("recent-hover-{key}"));
                    let hover_wash = motion_on
                        .then(|| self.sidebar_row_motion.hover_key(&hover_key))
                        .flatten();
                    // A conversation that is also one of the tabs on screen
                    // reports what that tab's agent is doing. Everything else
                    // is history: the page carries live conversations and
                    // their past, not task states, so Done/Error on a tab that
                    // is still open read as resting too.
                    let status = match self
                        .live_session(conversation.agent, &conversation.session_id, cx)
                        .map(|(_, status)| status)
                    {
                        Some(AgentStatus::Working) => AgentStatus::Working,
                        Some(AgentStatus::Waiting) => AgentStatus::Waiting,
                        _ => AgentStatus::Idle,
                    };
                    let live = matches!(status, AgentStatus::Working | AgentStatus::Waiting);
                    let dot = self.row_status_dot(
                        Some(status),
                        0,
                        cx.theme().sidebar,
                        1.,
                        true,
                        false,
                        false,
                        cx,
                    );
                    let kind = conversation.kind;
                    let kind_ink = kind.map(|kind| kind_ink(kind, cx));
                    let project = conversation.project_name();
                    let row = h_flex()
                        .id(SharedString::from(format!("sidebar-recent-{key}")))
                        .group(hover_group.clone())
                        .relative()
                        // The list starts where the title starts: one left edge
                        // for the whole page, and a little air under the header.
                        .w_full()
                        .min_h(px(row_height(scale)))
                        .flex_shrink_0()
                        .py(px(8.))
                        .px(px(10.))
                        .items_center()
                        .gap(px(10.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(row_bg)
                        .when(!motion_on, |row| row.hover(|s| s.bg(hover)))
                        .when_some(hover_wash, |row, a| {
                            row.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(8.))
                                    .bg(hover)
                                    .opacity(a),
                            )
                        })
                        // The mark of the row being read: a 2px accent rail
                        // hanging in the row's left edge, clear of its corners.
                        .when(selected, |row| {
                            row.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(12.))
                                    .bottom(px(12.))
                                    .w(px(2.))
                                    .rounded(px(1.))
                                    .bg(cx.theme().accent),
                            )
                        })
                        // The agent's mark stands on its own at the leading
                        // edge, held on the row's centre line against both
                        // lines — reusing the global Rex-style brand card so
                        // Recent and the sidebar session rows always match.
                        .child(
                            crate::ui::sidebar_rows::agent_icon(
                                conversation.agent,
                                crate::ui::sidebar_panes::STACK_TILE,
                                dark,
                            )
                            .when(cfg!(test), {
                                let key = key.clone();
                                move |icon| {
                                    icon.debug_selector(move || {
                                        format!("sidebar-recent-agent-{key}")
                                    })
                                }
                            }),
                        )
                        // Two lines, the way a conversation reads: the title it
                        // was given, then the last thing the user asked it. The
                        // column is the row's only flexible child, so a long
                        // title truncates instead of pushing the controls off
                        // the edge.
                        .child(
                            v_flex()
                                .min_w_0()
                                .flex_1()
                                .gap(px(5. * scale))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .h(px(18. * scale))
                                        .items_center()
                                        .gap(px(6.))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .text_size(px(0.78125 * rem))
                                                .line_height(px(18. * scale))
                                                .font_weight(if selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(text)
                                                .child(conversation.title.clone()),
                                        )
                                        // 继续: carry on where the conversation
                                        // left off. While it is being worked on
                                        // it is already on screen, so the button
                                        // goes to that tab; otherwise it resumes
                                        // the conversation in a new one. It sits
                                        // on the title line, before the time, so
                                        // the time keeps the row's right edge.
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "sidebar-recent-continue-{key}"
                                                )))
                                                .flex_shrink_0()
                                                .h(px(18. * scale))
                                                .px(px(8.))
                                                .flex()
                                                .items_center()
                                                .rounded(px(5.))
                                                .border_1()
                                                .border_color(if live {
                                                    cx.theme().accent
                                                } else {
                                                    cx.theme().border
                                                })
                                                .bg(cx.theme().muted)
                                                .text_size(px(0.625 * rem))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if live {
                                                    cx.theme().accent
                                                } else {
                                                    muted
                                                })
                                                .cursor_pointer()
                                                .when(!live, |b| {
                                                    b.opacity(0.)
                                                        .group_hover(hover_group.clone(), |s| {
                                                            s.opacity(1.)
                                                        })
                                                })
                                                .hover(|b| {
                                                    b.bg(gpui::rgb(0x30353d))
                                                        .text_color(cx.theme().foreground)
                                                })
                                                .child(t(L10nKey::SidebarRecentContinue))
                                                .on_click(cx.listener({
                                                    let key = key.clone();
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.continue_recent_session(
                                                            key.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                })),
                                        )
                                        // The sidebar's own status mark, at the
                                        // trailing edge beside the time it
                                        // qualifies. Every row keeps one, so the
                                        // column reads as status before it ever
                                        // changes.
                                        .when_some(dot, |trail, dot| {
                                            let key = key.clone();
                                            trail.child(
                                                div()
                                                    .debug_selector(move || {
                                                        format!("sidebar-recent-status-{key}")
                                                    })
                                                    .child(dot),
                                            )
                                        })
                                        .child({
                                            let key = key.clone();
                                            div()
                                                .debug_selector(move || {
                                                    format!("sidebar-recent-time-{key}")
                                                })
                                                .flex_shrink_0()
                                                .min_w(px(14.))
                                                .flex()
                                                .justify_end()
                                                .text_size(px(0.625 * rem))
                                                .text_color(dim)
                                                .font_family(sidebar_family.clone())
                                                .child(compact_time_ago(
                                                    now,
                                                    conversation.updated_at,
                                                ))
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .h(px(18. * scale))
                                        .min_w_0()
                                        .items_center()
                                        .gap(px(8.))
                                        .overflow_hidden()
                                        // The last prompt, and nothing when
                                        // there is none: the agent's mark and
                                        // the badges already say who and where,
                                        // so a fallback line would only repeat
                                        // them.
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .font_family(sidebar_family.clone())
                                                .text_size(px(0.6875 * rem))
                                                .text_color(dim)
                                                .group_hover(hover_group.clone(), |s| {
                                                    s.text_color(muted)
                                                })
                                                .child(
                                                    conversation
                                                        .preview
                                                        .clone()
                                                        .unwrap_or_default(),
                                                ),
                                        )
                                        // What the row is and where it was
                                        // held: the workspace's name, then the
                                        // kind of change the title helper read
                                        // out of the conversation. Both are
                                        // badges now, sharing the time's right
                                        // edge one line above, so the row reads
                                        // as one column on the right.
                                        .child(
                                            h_flex()
                                                .flex_shrink_0()
                                                .items_center()
                                                .gap(px(5.))
                                                .debug_selector({
                                                    let key = key.clone();
                                                    move || format!("sidebar-recent-badges-{key}")
                                                })
                                                .when_some(project, |badges, project| {
                                                    badges.child(
                                                        h_flex()
                                                            .flex_shrink_0()
                                                            .h(px(18. * scale))
                                                            .max_w(px(110.))
                                                            .px(px(7.))
                                                            .items_center()
                                                            .rounded(px(5.))
                                                            .border_1()
                                                            .border_color(
                                                                cx.theme().border.opacity(0.7),
                                                            )
                                                            .bg(cx.theme().muted.opacity(0.55))
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .truncate()
                                                                    .text_size(px(0.625 * rem))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(muted)
                                                                    .child(project),
                                                            ),
                                                    )
                                                })
                                                .when_some(kind_ink, |badges, ink| {
                                                    badges.child(
                                                        h_flex()
                                                            .flex_shrink_0()
                                                            .h(px(18. * scale))
                                                            .px(px(7.))
                                                            .items_center()
                                                            .rounded(px(5.))
                                                            .border_1()
                                                            .border_color(ink.opacity(0.22))
                                                            .bg(ink.opacity(0.11))
                                                            .child(
                                                                div()
                                                                    .text_size(px(0.625 * rem))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(ink)
                                                                    .child(
                                                                        kind.map(|kind| {
                                                                            kind.label()
                                                                        })
                                                                        .unwrap_or_default(),
                                                                    ),
                                                            ),
                                                    )
                                                }),
                                        ),
                                ),
                        )
                        .on_click(cx.listener({
                            let key = key.clone();
                            move |this, _, _window, cx| {
                                cx.stop_propagation();
                                this.select_recent_session(key.clone(), cx);
                            }
                        }))
                        .on_double_click(cx.listener({
                            let key = key.clone();
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_recent_session(key.clone(), window, cx);
                            }
                        }))
                        .on_hover({
                            let motion = self.sidebar_row_motion.clone();
                            let key = hover_key.clone();
                            move |hovered, window, _cx| {
                                // Reduced motion paints the wash with a plain
                                // `.hover()`; the keyed clock would only force
                                // a repaint nobody reads.
                                if !motion_on {
                                    return;
                                }
                                motion.set_hover_key(key.clone(), *hovered);
                                window.refresh();
                            }
                        })
                        // A row whose identity changed fades in place. Keying on
                        // the conversation means a rescan that reorders the
                        // list does not replay anything for a row that stayed,
                        // and the cascade steps 28ms a row so the list lands
                        // top-down instead of all at once. Reduced motion keeps
                        // the list at rest.
                        .into_any_element();
                    if !motion_on {
                        return row;
                    }
                    // gpui has no delay on an animation, so the easing holds at
                    // zero for this row's share of a span that includes it,
                    // then travels the rest of the way.
                    let stagger = (index as u64 * 28).min(280);
                    let span = 320 + stagger;
                    let hold = stagger as f32 / span as f32;
                    let row_el = div().w_full().flex_shrink_0().child(row);
                    row_el
                        .with_animation(
                            SharedString::from(format!("sidebar-recent-row-{key}")),
                            crate::ui::motion::animation(std::time::Duration::from_millis(span))
                                .with_easing(move |t| {
                                    sticky(((t - hold) / (1. - hold).max(1e-3)).clamp(0., 1.))
                                }),
                            |el, delta| el.opacity(delta),
                        )
                        .into_any_element()
                })
                .collect()
        };

        v_flex()
            .id("tab-sidebar-recent")
            .track_scroll(&self.sidebar_recent_scroll)
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            // The same 18px as the header, so the title and the first row share
            // one left edge; the bottom pad keeps the last row off the window
            // edge without a second, in-list spacer.
            .px(px(18.))
            .pb(px(16.))
            .gap(px(ROW_GAP))
            .children(rows)
            .into_any_element()
    }
}

/// The dim ink the filter pills' counts are printed in; a shade quieter than
/// the pill's own label.
fn dim_ink(cx: &gpui::App) -> gpui::Hsla {
    cx.theme().muted_foreground.opacity(0.7)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::TestAppContext;

    use crate::core::cli_agent::CLIAgent;
    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::recent_sessions::RecentConversation;

    fn conversation(index: usize, agent: CLIAgent) -> RecentConversation {
        RecentConversation {
            agent,
            session_id: format!("session-{index}"),
            title: format!("Conversation {index}"),
            preview: Some(format!("Then we left off at step {index}.")),
            kind: Some(crate::ui::ideas::IdeaKind::Bug),
            cwd: Some(PathBuf::from("D:/Personal/vibe-coding/essrj")),
            updated_at: index as u64,
        }
    }

    #[gpui::test]
    fn the_status_lamp_and_badges_share_the_rows_trailing_edge(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_recent(window, cx);
            app.recent_sessions = vec![conversation(0, CLIAgent::Pi)];
            cx.notify();
        });
        vcx.run_until_parked();
        let lamp = vcx
            .debug_bounds("sidebar-recent-status-pi:session-0")
            .expect("the status lamp is on screen");
        let time = vcx
            .debug_bounds("sidebar-recent-time-pi:session-0")
            .expect("the time is on screen");
        // The lamp leads the time it qualifies, at the title line's end.
        assert!(lamp.right() <= time.left(), "lamp {lamp:?} time {time:?}");
        assert!(
            lamp.left() > time.left() - gpui::px(30.),
            "lamp {lamp:?} time {time:?}"
        );
        assert_eq!(lamp.center().y, time.center().y);
        // The badges close the second line on the same vertical edge, so the
        // row reads as one column on the right.
        let selector = Box::leak(
            "sidebar-recent-badges-pi:session-0"
                .to_string()
                .into_boxed_str(),
        );
        let badges = vcx
            .debug_bounds(selector)
            .expect("the badges are on screen");
        assert_eq!(badges.right(), time.right());
        assert!(badges.center().y > time.center().y);
    }

    #[gpui::test]
    fn recent_rows_use_the_shared_rex_agent_icon_card(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_recent(window, cx);
            app.recent_sessions = vec![
                conversation(0, CLIAgent::Pi),
                conversation(1, CLIAgent::Claude),
            ];
            cx.notify();
        });
        vcx.run_until_parked();
        let expected_w = gpui::px(crate::ui::sidebar_panes::STACK_TILE);
        let expected_h = gpui::px(
            (crate::ui::sidebar_panes::STACK_TILE * crate::ui::sidebar_panes::STACK_ASPECT).round(),
        );
        for selector in [
            "sidebar-recent-agent-pi:session-0",
            "sidebar-recent-agent-claude:session-1",
        ] {
            let bounds = vcx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("agent icon {selector} should be on screen"));
            assert_eq!(bounds.size.width, expected_w, "{selector}: {bounds:?}");
            assert_eq!(bounds.size.height, expected_h, "{selector}: {bounds:?}");
        }
    }

    #[gpui::test]
    fn recent_navigation_is_exclusive_with_inbox_and_sessions(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_recent(window, cx);
            assert!(app.todo_open && app.recent_open);
            app.open_todo(window, cx);
            assert!(app.todo_open && !app.recent_open);
            app.open_recent(window, cx);
            app.activate(0, window, cx);
            assert!(!app.todo_open);
        });
    }

    #[gpui::test]
    fn rows_keep_one_height_and_scroll_as_a_single_list(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
        app.update_in(&mut vcx, |app, window, cx| app.open_recent(window, cx));
        let mut extents = Vec::new();
        for count in [19usize, 20] {
            app.update_in(&mut vcx, |app, _window, cx| {
                app.recent_sessions = (0..count)
                    .map(|index| conversation(index, CLIAgent::Pi))
                    .collect();
                cx.notify();
            });
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, _window, _cx| {
                extents.push(app.sidebar_recent_scroll.max_offset().y);
            });
        }
        // Both lists overfill the page, so the difference between their scroll
        // extents is exactly one row and the air that follows it — two lines,
        // with nothing wrapping.
        assert!(extents[0] > gpui::px(0.), "{extents:?}");
        let one_row = super::row_height(1.) + super::ROW_GAP;
        assert_eq!(extents[1] - extents[0], gpui::px(one_row), "{extents:?}");
    }

    #[gpui::test]
    fn rows_grow_with_the_sidebar_font_not_the_interface_font(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
        app.update_in(&mut vcx, |app, window, cx| app.open_recent(window, cx));
        for size in [12., 16., 24.] {
            let mut extents = Vec::new();
            for count in [19, 20] {
                app.update_in(&mut vcx, |app, _, cx| {
                    cx.global_mut::<crate::core::config::Config>()
                        .sidebar_font_size = size;
                    app.recent_sessions = (0..count)
                        .map(|index| conversation(index, CLIAgent::Claude))
                        .collect();
                    cx.notify();
                });
                vcx.run_until_parked();
                extents.push(app.update_in(&mut vcx, |app, _, _| {
                    app.sidebar_recent_scroll.max_offset().y
                }));
            }
            let expected = super::row_height(size / 16.) + super::ROW_GAP;
            assert_eq!(extents[1] - extents[0], gpui::px(expected), "size={size}");
        }
    }

    #[gpui::test]
    fn a_row_is_marked_by_its_agent_and_id_not_by_its_position(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_recent(window, cx);
            app.recent_sessions = vec![
                conversation(0, CLIAgent::Pi),
                conversation(1, CLIAgent::Claude),
            ];
            // Two agents hand out unrelated ids, so the key has to carry both
            // halves; the reader's mark must survive the list being re-sorted.
            let key = app.recent_sessions[1].key();
            assert_eq!(key, "claude:session-1");
            app.select_recent_session(key.clone(), cx);
            app.recent_sessions.reverse();
            assert_eq!(app.recent_sessions[0].key(), key);
            assert_eq!(app.recent_selected.as_deref(), Some(key.as_str()));
        });
    }

    #[gpui::test]
    fn the_project_filter_narrows_the_list_and_survives_a_rescan(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_recent(window, cx);
            app.recent_sessions = vec![
                conversation(0, CLIAgent::Pi),
                conversation(1, CLIAgent::Claude),
            ];
            app.recent_sessions[1].cwd = Some(PathBuf::from("D:/Personal/vibe-coding/emma"));
            app.select_recent_project(Some("emma".to_string()), cx);
            assert_eq!(app.recent_project_filter.as_deref(), Some("emma"));
            // The filter is a view of the same list, not a second copy of it.
            assert_eq!(app.recent_sessions.len(), 2);
            // A rescan that still holds the project keeps the filter; one that
            // lost it puts the list back on every project.
            app.show_recent_conversations(app.recent_sessions.clone(), cx);
            assert_eq!(app.recent_project_filter.as_deref(), Some("emma"));
            app.recent_sessions = vec![conversation(0, CLIAgent::Pi)];
            app.show_recent_conversations(app.recent_sessions.clone(), cx);
            assert_eq!(app.recent_project_filter, None);
        });
    }
}
