use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, SharedString, Window, div, ease_out_quint,
    prelude::*, px, radians,
};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, h_flex, v_flex,
};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::sidebar_rules::compact_time_ago;
use crate::ui::sidebar_tabs::row_metrics;

impl Tty7App {
    pub(crate) fn toggle_sidebar_recent(&mut self, cx: &mut Context<Self>) {
        self.sidebar_recent_from = self.sidebar_recent_progress.get();
        self.sidebar_recent_collapsed = !self.sidebar_recent_collapsed;
        self.sidebar_recent_gen += 1;
        cx.notify();
    }

    pub(crate) fn sidebar_recent_area(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let hover = gpui::rgb(sf.hover);
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let stages = cx.global::<crate::ui::presets::ActiveEmmaStages>().0;
        let mono = self.font_family.clone();
        let rem = window.rem_size().as_f32();
        // Recent is a persisted Pi-session history, not a list of closed tabs.
        // Keep the section mounted even when empty so it remains discoverable.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let collapsed = self.sidebar_recent_collapsed;
        let recent_rows: Vec<AnyElement> = if self.recent_sessions.is_empty() {
            vec![
                div()
                    .w_full()
                    .py(px(8.))
                    .px(px(row_metrics::ROW_PAD))
                    .text_size(px(0.75 * rem))
                    .text_color(dim)
                    .child(t(L10nKey::SidebarNoRecentSessions))
                    .into_any_element(),
            ]
        } else {
            // The section's animation generation: every toggle bumps it, so
            // re-expanding replays the rows' entrance — and only the rows
            // that were not already on screen under this generation.
            let reveal_gen = self.sidebar_recent_gen;
            self.recent_sessions
                .iter()
                .enumerate()
                .map(|(index, session)| {
                    let id = session.id.clone();
                    let selected = self.recent_selected.as_deref() == Some(session.id.as_str());
                    let row_bg = if selected {
                        cx.theme().list_active
                    } else {
                        cx.theme().transparent
                    };
                    use crate::ui::recent_sessions::EmmaStage;
                    // The stage glyph and its ink, decided by the row's data:
                    // the five in-progress stages keep their own hue from the
                    // theme's ANSI seeds, stashed drops to the neutral the
                    // graph's overflow uses, and completed is the same green
                    // "done" is everywhere else — the glyph (zap vs
                    // circle-check) tells direct and completed apart within
                    // the green family.
                    let (icon_path, ink): (&str, gpui::Hsla) = match session.stage {
                        EmmaStage::Shape => ("icons/compass.svg", gpui::rgb(stages.shape).into()),
                        EmmaStage::Plan => ("icons/list-checks.svg", gpui::rgb(stages.plan).into()),
                        EmmaStage::Build => ("icons/package.svg", gpui::rgb(stages.build).into()),
                        EmmaStage::Hunt => ("icons/search.svg", gpui::rgb(stages.hunt).into()),
                        EmmaStage::Direct => ("icons/zap.svg", gpui::rgb(stages.direct).into()),
                        EmmaStage::Stashed => {
                            ("icons/archive.svg", gpui::rgb(stages.stashed).into())
                        }
                        EmmaStage::Completed => ("icons/circle-check.svg", cx.theme().success),
                    };
                    // The icon is the row's status, not its label: the tooltip
                    // carries the stage's name (plus where a stashed row was
                    // shelved from) because a bare glyph cannot say it itself.
                    let stage_tip = match session.stage {
                        EmmaStage::Shape => t(L10nKey::SidebarStageShape).to_owned(),
                        EmmaStage::Plan => t(L10nKey::SidebarStagePlan).to_owned(),
                        EmmaStage::Build => t(L10nKey::SidebarStageBuild).to_owned(),
                        EmmaStage::Hunt => t(L10nKey::SidebarStageHunt).to_owned(),
                        EmmaStage::Direct => t(L10nKey::SidebarStageDirect).to_owned(),
                        EmmaStage::Stashed => match session.stashed_from {
                            Some(EmmaStage::Shape) => format!(
                                "{} · {}",
                                t(L10nKey::SidebarStageStashed),
                                t(L10nKey::SidebarStageShape)
                            ),
                            Some(EmmaStage::Plan) => format!(
                                "{} · {}",
                                t(L10nKey::SidebarStageStashed),
                                t(L10nKey::SidebarStagePlan)
                            ),
                            Some(EmmaStage::Build) => format!(
                                "{} · {}",
                                t(L10nKey::SidebarStageStashed),
                                t(L10nKey::SidebarStageBuild)
                            ),
                            Some(EmmaStage::Hunt) => format!(
                                "{} · {}",
                                t(L10nKey::SidebarStageStashed),
                                t(L10nKey::SidebarStageHunt)
                            ),
                            Some(EmmaStage::Direct) => format!(
                                "{} · {}",
                                t(L10nKey::SidebarStageStashed),
                                t(L10nKey::SidebarStageDirect)
                            ),
                            Some(EmmaStage::Stashed) | Some(EmmaStage::Completed) | None => {
                                t(L10nKey::SidebarStageStashed).to_owned()
                            }
                        },
                        EmmaStage::Completed => t(L10nKey::SidebarStageCompleted).to_owned(),
                    };
                    h_flex()
                        .id(("sidebar-recent", index))
                        .w_full()
                        .min_h(px(32.))
                        .py(px(4.))
                        .px(px(row_metrics::ROW_PAD))
                        .items_center()
                        .gap(px(row_metrics::GAP))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(row_bg)
                        .hover(|s| s.bg(hover))
                        // The demo's `.recent-icon`: an 18px slot with the 14px
                        // glyph centred in it. Letting the glyph size the column
                        // instead started every title 4px left of where the demo
                        // puts it, and tied that edge to whatever the glyph
                        // happens to measure.
                        .child(
                            div()
                                .id(("sidebar-recent-stage", index))
                                .flex()
                                .flex_shrink_0()
                                .w(px(18.))
                                .items_center()
                                .justify_center()
                                .child(
                                    gpui::svg()
                                        .path(icon_path)
                                        .flex_shrink_0()
                                        .size(px(14.))
                                        // The stage's own ink — a hue per
                                        // in-progress stage, the resting
                                        // neutral for stashed, success green
                                        // for completed — is the row's status
                                        // signal; the glyph itself stays a
                                        // tier under the title the way the
                                        // clock it replaced was.
                                        .text_color(ink)
                                        .with_animation(
                                            ("sidebar-recent-icon", index),
                                            Animation::new(std::time::Duration::from_millis(180)),
                                            |icon, delta| icon.opacity(0.72 + 0.28 * delta),
                                        ),
                                )
                                .tooltip({
                                    let tip = SharedString::from(stage_tip);
                                    move |window, cx| {
                                        gpui_component::tooltip::Tooltip::new(tip.clone())
                                            .build(window, cx)
                                    }
                                }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(0.75 * rem))
                                .text_color(if selected { text } else { muted })
                                .child(session.title.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(0.625 * rem))
                                .text_color(dim)
                                .font_family(mono.clone())
                                .child(compact_time_ago(now, session.updated_at)),
                        )
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |this, _, _window, cx| {
                                cx.stop_propagation();
                                this.select_recent_session(id.clone(), cx);
                            }
                        }))
                        .on_double_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_recent_session(id.clone(), window, cx);
                        }))
                        // Rows emerge the way the model dropdown's do — a 6px
                        // slide out of the left edge plus the fade, one house
                        // transition, staggered a little per row so a long
                        // history cascades rather than flashes. The identity
                        // carries the toggle's generation: an ordinary
                        // re-render does not replay it, and a session that is
                        // new since the last expand mounts under an index
                        // this generation never used — it cascades on arrival
                        // for its own reason.
                        .with_animation(
                            (
                                SharedString::from(format!("sidebar-recent-row-{reveal_gen}")),
                                index,
                            ),
                            Animation::new(std::time::Duration::from_millis(
                                crate::ui::tab_strip::TRANSITION_MS,
                            ))
                            .with_easing(move |t| {
                                let stagger = (index as f32 * 0.09).min(0.3);
                                ease_out_quint()(((t - stagger) / (1. - stagger)).max(0.))
                            }),
                            move |el, delta| el.opacity(delta).ml(px(-6. * (1. - delta))),
                        )
                        .into_any_element()
                })
                .collect()
        };
        let chevron_from = self.sidebar_recent_progress.get();
        let chevron_target = if collapsed { 0. } else { 1. };
        let label = h_flex()
            .id("sidebar-recent-toggle")
            .w_full()
            .min_h(px(24.))
            .items_center()
            .justify_between()
            .px(px(row_metrics::LIST_PAD))
            .text_size(px(0.59375 * rem))
            .text_color(dim)
            .font_family(mono.clone())
            .cursor_pointer()
            .rounded(px(6.))
            // The demo lifts the caption a tier on hover as well as tinting the
            // band: a background that moves under unchanged text reads as an
            // accident. The chevron keeps its own colour, there as here — it is
            // the affordance, not the label.
            .hover(|s| s.bg(hover).text_color(muted))
            .child(t(L10nKey::SidebarRecentGroup).to_uppercase())
            // The chevron centers in the trailing slot the status dots
            // center in: the caption's padding ends where the rows' own
            // padding does, so the collapse control and the active badge
            // share one centre line down the sidebar. It rotates through
            // the turn rather than swapping glyphs: the motion says which
            // way the section went.
            .child(
                crate::ui::tab_strip::trailing_slot().child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(12.))
                        .text_color(dim)
                        .with_animation(
                            ("sidebar-recent-chevron", self.sidebar_recent_gen as usize),
                            Animation::new(std::time::Duration::from_millis(
                                crate::ui::tab_strip::TRANSITION_MS,
                            ))
                            .with_easing(ease_out_quint()),
                            move |icon, delta| {
                                let share = chevron_from + (chevron_target - chevron_from) * delta;
                                icon.rotate(radians(std::f32::consts::FRAC_PI_2 * share))
                            },
                        ),
                ),
            )
            .on_click(cx.listener(|this, _, _window, cx| {
                cx.stop_propagation();
                this.toggle_sidebar_recent(cx);
            }));

        // The rows scroll in their own area; the caption above them is pinned,
        // so a long history scrolls underneath instead of carrying the label
        // out of view. The wrapper supplies the row-side `LIST_PAD` inset, so
        // the caption's text and trailing slot sit on the same lines the rows'
        // titles and status dots do.
        let rows_area = v_flex()
            .id("tab-sidebar-recent")
            .track_scroll(&self.sidebar_recent_scroll)
            .w_full()
            .overflow_y_scroll()
            .px(px(row_metrics::LIST_PAD))
            .children(recent_rows);
        // The caption remains just above the dock. Giving this section a
        // fixed caption basis and animating only its share of free space lets
        // the tab list take back the rest without either scroll area remounting.
        let target = if collapsed { 0. } else { 1. };
        let from = self.sidebar_recent_from;
        let progress = self.sidebar_recent_progress.clone();
        let recent_area = v_flex()
            .w_full()
            .min_h(px(46.))
            .flex_basis(px(46.))
            .flex_shrink(0.)
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .pt(px(10.))
                    .px(px(row_metrics::LIST_PAD))
                    .child(label),
            )
            .child(crate::ui::scrollbar::with_vertical_scrollbar(
                "sidebar-recent-scrollbar",
                rows_area.h_full(),
                &self.sidebar_recent_scroll,
            ))
            .pb(px(12.));
        if cfg!(test) || !crate::ui::tab_strip::badge_motion_enabled() {
            progress.set(target);
            return recent_area.flex_grow(target).into_any_element();
        }
        recent_area
            .with_animation(
                ("sidebar-recent-space", self.sidebar_recent_gen as usize),
                Animation::new(std::time::Duration::from_millis(
                    crate::ui::tab_strip::TRANSITION_MS,
                ))
                .with_easing(ease_out_quint()),
                move |area, delta| {
                    let share = from + (target - from) * delta;
                    progress.set(share);
                    area.flex_grow(share)
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::recent_sessions::{EmmaStage, RecentSession};

    #[gpui::test]
    fn recent_toggle_ends_at_last_requested_state_with_and_without_rows(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        for count in [0, 20] {
            app.update_in(&mut vcx, |app, _window, cx| {
                app.recent_sessions = (0..count)
                    .map(|index| RecentSession {
                        id: index.to_string(),
                        title: format!("Recent {index}"),
                        stage: EmmaStage::Completed,
                        stashed_from: None,
                        updated_at: 0,
                    })
                    .collect();
                app.toggle_sidebar_recent(cx);
                app.toggle_sidebar_recent(cx);
                app.toggle_sidebar_recent(cx);
                assert!(app.sidebar_recent_collapsed);
                assert_eq!(app.sidebar_recent_gen % 2, 1);
            });
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, _window, cx| {
                assert_eq!(app.sidebar_recent_progress.get(), 0.);
                let tabs = app.sidebar_scroll.bounds();
                let recent = app.sidebar_recent_scroll.bounds();
                assert!(tabs.size.height > gpui::px(0.));
                assert_eq!(recent.size.height, gpui::px(0.));
                app.toggle_sidebar_recent(cx);
                assert!(!app.sidebar_recent_collapsed);
            });
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, _window, _cx| {
                assert_eq!(app.sidebar_recent_progress.get(), 1.);
                let tabs = app.sidebar_scroll.bounds();
                let recent = app.sidebar_recent_scroll.bounds();
                assert!(tabs.size.height > gpui::px(0.));
                assert!(recent.size.height > gpui::px(0.));
                assert!(recent.top() >= tabs.bottom());
                if count == 20 {
                    assert!(app.sidebar_recent_scroll.max_offset().y > gpui::px(0.));
                }
            });
        }
    }
}
