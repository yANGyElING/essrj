use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, SharedString, canvas, div, ease_out_quint,
    fill, point, prelude::*, px, radians,
};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, h_flex, v_flex,
};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::recent_sessions::EmmaStage;
use crate::ui::sidebar_recent::{stage_icon_path, stage_tooltip};
use crate::ui::sidebar_rows::row_metrics;

/// The main-agent row's metrics: same skeleton as a Recent row (min-height
/// 32, 4px vertical padding, 8px side padding, 8px gap).
const ROW_H: f32 = 32.;
/// A child row's own content height.
const KID_H: f32 = 32.;
/// The gap the demo puts between two main-agent trees (`.tree + .tree`).
const TREE_GAP: f32 = 8.;
/// Tree-guide geometry, 1:1 from the demo: the vertical rule hangs off the
/// main glyph's centre, 16.5px in from the row's content edge...
const GUIDE_X: f32 = 16.5;
/// ...runs from 9px above the first child (into the main row's padding)...
const GUIDE_TOP_OVERHANG: f32 = 9.;
/// The child row's content starts 38px in (padding-left 38 in the demo);
/// the dot's centre then sits 43px from the row's content edge.
const KID_INDENT: f32 = 38.;
const DOT: f32 = 10.;
/// The verdict dots run one step smaller than the arc/ring so solid shapes
/// read as marks, not discs (demo-subagent-icons.html 方案 3).
const VERDICT_DOT: f32 = 9.;

/// A verdict dot: 9px of colour centred in the 10px mark slot.
fn dot_mark(color: gpui::Rgba) -> gpui::AnyElement {
    div()
        .flex_shrink_0()
        .size(px(DOT))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(VERDICT_DOT)).rounded_full().bg(color))
        .into_any_element()
}

/// One main agent and the subagents it is running — the demo's AGENTS tree.
/// UI-facing projection: whoever owns subagent lifecycle fills these in and
/// bumps nothing else; the section re-renders from this list alone.
pub(crate) struct AgentTree {
    /// Stable identity for animation ids — a run's own id, not its title.
    pub(crate) id: SharedString,
    pub(crate) stage: EmmaStage,
    pub(crate) title: SharedString,
    /// Already formatted for display ("2m"); the section never computes it.
    pub(crate) elapsed: SharedString,
    pub(crate) kids: Vec<SubagentRow>,
}

/// What a child row's 10px mark says about its run (demo-subagent-icons.html
/// 方案 3): running shares the tab badge's spinning arc, verdicts are solid
/// dots in the tab read-mark colours, and deliberate non-outcomes stay the
/// quiet hollow ring of the reference tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubagentMark {
    Running,
    Done,
    Error,
    /// Ended but outcome unknown — the lost-batch/staleness verdict.
    Interrupted,
    /// Cancelled or steered: ended on purpose, neither success nor failure.
    Neutral,
}

pub(crate) struct SubagentRow {
    pub(crate) id: SharedString,
    /// Tool/kind label ("Explore", "Bash") — shown as `name · title`.
    pub(crate) name: SharedString,
    pub(crate) title: SharedString,
    pub(crate) elapsed: SharedString,
    pub(crate) mark: SubagentMark,
}

impl Tty7App {
    pub(crate) fn toggle_sidebar_agents(&mut self, cx: &mut Context<Self>) {
        self.sidebar_agents_from = self.sidebar_agents_progress.get();
        self.sidebar_agents_collapsed = !self.sidebar_agents_collapsed;
        self.sidebar_agents_gen += 1;
        cx.notify();
    }

    pub(crate) fn sidebar_agents_area(
        &self,
        family: gpui::SharedString,
        scale: f32,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let hover = gpui::rgb(sf.hover);
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.72);
        // The demo's tree vocabulary on the sidebar surface: the rule and
        // rungs one step over the surface, the running disc the working
        // lamp's bright blue, the done ring the resting muted tier.
        let treeline = gpui::rgb(sf.base).opacity(0.3);
        let working = gpui::rgb(crate::ui::presets::BADGE_WORKING);
        let ring: gpui::Hsla = muted.into();
        let spin_phase = self.sidebar_running_phase.get();
        let stages = cx.global::<crate::ui::presets::ActiveEmmaStages>().0;
        let sidebar_family = family.to_string();
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;
        let row_h = ROW_H.max(0.75 * rem * 1.25 + 8.);
        let kid_h = KID_H.max(0.75 * rem * 1.25 + 8.);
        // Keep the section mounted even when empty so it stays discoverable
        // — the same contract Recent makes.
        let collapsed = self.sidebar_agents_collapsed;
        let live = self.live_subagent_trees(cx);
        let agents = if live.is_empty() {
            &self.sidebar_agents
        } else {
            &live
        };
        let rows: Vec<AnyElement> = if agents.is_empty() {
            vec![
                div()
                    .w_full()
                    .py(px(8.))
                    .px(px(row_metrics::ROW_PAD))
                    .text_size(px(0.75 * rem))
                    .text_color(dim)
                    .child(t(L10nKey::SidebarNoAgents))
                    .into_any_element(),
            ]
        } else {
            // Same contract as Recent's: the generation rides every row id,
            // so a re-expand replays the entrance and a plain re-render does
            // not. The stagger counts main rows and their children as one
            // continuous cascade, capped at 0.3s.
            let reveal_gen = self.sidebar_agents_gen;
            let mut index = 0usize;
            let mut trees: Vec<AnyElement> = Vec::new();
            for agent in agents {
                let stage_tip = stage_tooltip(agent.stage, None);
                let ink: gpui::Hsla = match agent.stage {
                    EmmaStage::Shape => gpui::rgb(stages.shape).into(),
                    EmmaStage::Plan => gpui::rgb(stages.plan).into(),
                    EmmaStage::Build => gpui::rgb(stages.build).into(),
                    EmmaStage::Hunt => gpui::rgb(stages.hunt).into(),
                    EmmaStage::Direct => gpui::rgb(stages.direct).into(),
                    EmmaStage::Stashed | EmmaStage::Released => gpui::rgb(stages.stashed).into(),
                    EmmaStage::Completed => cx.theme().success,
                };
                let main_index = index;
                index += 1;
                // stateful: the icon's own hit area carries the stage tooltip.
                let main_row = h_flex()
                    .id(SharedString::from(format!("sidebar-agent-{}", agent.id)))
                    .w_full()
                    .min_h(px(row_h))
                    .py(px(4.))
                    .px(px(row_metrics::ROW_PAD))
                    .items_center()
                    .gap(px(row_metrics::GAP))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hover))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "sidebar-agent-stage-{}",
                                agent.id
                            )))
                            .flex()
                            .flex_shrink_0()
                            .w(px(18.))
                            .items_center()
                            .justify_center()
                            .child(
                                gpui::svg()
                                    .path(stage_icon_path(agent.stage))
                                    .flex_shrink_0()
                                    // Same optical 20px as the Recent rows' rings
                                    // (see sidebar_recent.rs for the rationale).
                                    .size(px(20.))
                                    .text_color(ink),
                            )
                            .tooltip({
                                let tip = SharedString::from(stage_tip);
                                move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tip.clone())
                                        .build(window, cx)
                                }
                            }),
                    )
                    // The demo's `.rrow.main .rtitle`: the main agent's title
                    // sits a tier above its children's, in the full sidebar ink.
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(0.75 * rem))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(text)
                            .child(agent.title.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(0.625 * rem))
                            .text_color(dim)
                            .font_family(sidebar_family.clone())
                            .child(agent.elapsed.clone()),
                    )
                    .with_animation(
                        SharedString::from(format!("sidebar-agent-row-{reveal_gen}-{}", agent.id)),
                        Animation::new(std::time::Duration::from_millis(
                            crate::ui::tab_strip::TRANSITION_MS,
                        ))
                        .with_easing(move |t| {
                            let stagger = (main_index as f32 * 0.09).min(0.3);
                            ease_out_quint()(((t - stagger) / (1. - stagger)).max(0.))
                        }),
                        move |el, delta| el.opacity(delta).ml(px(-6. * (1. - delta))),
                    )
                    .into_any_element();

                // The tree guide: one quad per segment, painted into the
                // .kids container's local space so the rule and rungs track
                // the rows whatever the layout does with the container. A
                // lone child still gets its rung — the rule ends on its
                // centre line, not a row above it.
                let kids_count = agent.kids.len();
                let guide = canvas(
                    move |_, _, _| {},
                    move |_, _, window, _| {
                        let rule_bottom = (kids_count as f32 * kid_h - kid_h / 2.).max(0.);
                        window.paint_quad(fill(
                            gpui::Bounds {
                                origin: point(px(GUIDE_X), px(-GUIDE_TOP_OVERHANG)),
                                size: gpui::size(px(1.), px(rule_bottom + GUIDE_TOP_OVERHANG)),
                            },
                            treeline,
                        ));
                        for i in 0..kids_count {
                            let y = i as f32 * kid_h + (kid_h - 1.) / 2.;
                            window.paint_quad(fill(
                                gpui::Bounds {
                                    origin: point(px(GUIDE_X + 0.5), px(y)),
                                    size: gpui::size(px(15.), px(1.)),
                                },
                                treeline,
                            ));
                        }
                    },
                )
                .absolute()
                .inset_0();

                let mut kid_rows: Vec<AnyElement> = Vec::new();
                for kid in &agent.kids {
                    let kid_index = index;
                    index += 1;
                    let status_tip = format!("{} · {}", kid.name, kid.title);
                    // The 10px mark, one shape per verdict family: running is
                    // the tab badge's own spinning arc (same icon, same
                    // working ink, same 1000ms shared phase); completed /
                    // failed / interrupted are solid dots in the tab
                    // read-mark colours; cancelled and steered keep the
                    // reference tree's quiet hollow ring.
                    let mark: gpui::AnyElement = match kid.mark {
                        SubagentMark::Running => gpui::svg()
                            .path("icons/status-running.svg")
                            .size(px(DOT))
                            .text_color(working)
                            .when(crate::ui::tab_strip::badge_motion_enabled(), |arc| {
                                arc.with_transformation(gpui::Transformation::rotate(radians(
                                    std::f32::consts::TAU * spin_phase,
                                )))
                            })
                            .into_any_element(),
                        SubagentMark::Done => {
                            dot_mark(gpui::rgb(crate::ui::presets::SUBAGENT_MARK_DONE))
                        }
                        SubagentMark::Error => {
                            dot_mark(gpui::rgb(crate::ui::presets::SUBAGENT_MARK_ERROR))
                        }
                        SubagentMark::Interrupted => {
                            dot_mark(gpui::rgb(crate::ui::presets::SUBAGENT_MARK_INTERRUPTED))
                        }
                        SubagentMark::Neutral => div()
                            .flex_shrink_0()
                            .size(px(DOT))
                            .rounded_full()
                            .border_1()
                            .border_color(ring)
                            .into_any_element(),
                    };
                    // Double-click opens the run viewer for this subagent.
                    // The feed is the reserved projection: identity fields
                    // come from the row, the event stream stays empty until
                    // the pi-side channel exists (the viewer shows its empty
                    // state until then).
                    let view_feed = crate::ui::subagent_view::SubagentFeed {
                        name: kid.name.clone(),
                        elapsed: kid.elapsed.clone(),
                        running: matches!(kid.mark, SubagentMark::Running),
                        events: Vec::new(),
                        ..Default::default()
                    };
                    kid_rows.push(
                        h_flex()
                            // Re-key on displayed status/title changes so an open tooltip
                            // cannot outlive the state it describes.
                            .id(SharedString::from(format!(
                                "sidebar-subagent-{}-{:?}-{}",
                                kid.id, kid.mark, kid.title
                            )))
                            .w_full()
                            .min_h(px(kid_h))
                            .py(px(4.))
                            .pl(px(KID_INDENT))
                            .pr(px(row_metrics::ROW_PAD))
                            .items_center()
                            .gap(px(10.))
                            .rounded(px(6.))
                            .hover(|s| s.bg(hover))
                            .on_double_click(cx.listener({
                                let view_feed = view_feed.clone();
                                let row = kid.id.clone();
                                let is_live = !live.is_empty();
                                move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    if is_live {
                                        this.open_live_subagent(&row, cx);
                                    } else {
                                        this.open_subagent_view(view_feed.clone(), cx);
                                    }
                                }
                            }))
                            .child(mark)
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(0.75 * rem))
                                    .text_color(muted)
                                    .child(format!("{} · {}", kid.name, kid.title)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(0.625 * rem))
                                    .text_color(dim)
                                    .font_family(sidebar_family.clone())
                                    .child(kid.elapsed.clone()),
                            )
                            .tooltip({
                                let tip = SharedString::from(status_tip);
                                move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tip.clone())
                                        .build(window, cx)
                                }
                            })
                            .with_animation(
                                SharedString::from(format!(
                                    "sidebar-subagent-row-{reveal_gen}-{}",
                                    kid.id
                                )),
                                Animation::new(std::time::Duration::from_millis(
                                    crate::ui::tab_strip::TRANSITION_MS,
                                ))
                                .with_easing(move |t| {
                                    let stagger = (kid_index as f32 * 0.09).min(0.3);
                                    ease_out_quint()(((t - stagger) / (1. - stagger)).max(0.))
                                }),
                                move |el, delta| el.opacity(delta).ml(px(-6. * (1. - delta))),
                            )
                            .into_any_element(),
                    );
                }

                let kids = div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(guide)
                    .children(kid_rows);
                trees.push(
                    v_flex()
                        .w_full()
                        .child(main_row)
                        .child(kids)
                        .into_any_element(),
                );
            }
            trees
        };

        let chevron_from = self.sidebar_agents_progress.get();
        let chevron_target = if collapsed { 0. } else { 1. };
        let label = h_flex()
            .id("sidebar-agents-toggle")
            .when(cfg!(test), |label| {
                label.debug_selector(move || "sidebar-agents-caption".to_string())
            })
            .w_full()
            .min_h(px(24.))
            .items_center()
            .justify_between()
            .px(px(row_metrics::LIST_PAD))
            .text_size(px(0.59375 * rem))
            .text_color(dim)
            .font_family(sidebar_family.clone())
            .cursor_pointer()
            .rounded(px(6.))
            .hover(|s| s.bg(hover).text_color(muted))
            .child(t(L10nKey::SidebarAgentsGroup).to_uppercase())
            .child(
                crate::ui::tab_strip::trailing_slot()
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px(12.))
                            .text_color(dim)
                            .with_animation(
                                ("sidebar-agents-chevron", self.sidebar_agents_gen as usize),
                                Animation::new(std::time::Duration::from_millis(
                                    crate::ui::tab_strip::TRANSITION_MS,
                                ))
                                .with_easing(ease_out_quint()),
                                move |icon, delta| {
                                    let share =
                                        chevron_from + (chevron_target - chevron_from) * delta;
                                    icon.rotate(radians(std::f32::consts::FRAC_PI_2 * share))
                                },
                            ),
                    )
                    .when(cfg!(test), |slot| {
                        slot.debug_selector(|| "sidebar-agents-caption-tail".to_string())
                    }),
            )
            .on_click(cx.listener(|this, _, _window, cx| {
                cx.stop_propagation();
                this.toggle_sidebar_agents(cx);
            }));

        // Unlike Recent, AGENTS does not take free space: it hugs its rows
        // (`flex_shrink(1)` lets a long tree yield to Recent below it, whose
        // own area scrolls) and the fold animates only the section's share —
        // the demo's grid-rows 1fr → 0fr fold, run through the same 140ms
        // transition and curve as Recent's.
        let content_height = if agents.is_empty() {
            (0.75 * rem * 1.25 + 16.).max(36.)
        } else {
            agents
                .iter()
                .map(|agent| row_h + agent.kids.len() as f32 * kid_h + TREE_GAP)
                .sum()
        };
        // A long retained tree must not consume all of the shared rail:
        // keep room for the session list and Recent's controls/viewport.
        let content_height =
            content_height.min((window.viewport_size().height.as_f32() * 0.25 - 32.).max(0.));
        let target = if collapsed { 0. } else { 1. };
        let from = self.sidebar_agents_from;
        let progress = self.sidebar_agents_progress.clone();
        let agents_area = v_flex()
            .w_full()
            .min_h(px(32.))
            .flex_shrink(1.)
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .pt(px(4.))
                    .px(px(row_metrics::LIST_PAD))
                    .child(label),
            )
            .child(crate::ui::scrollbar::fit_vertical_scroll(
                "sidebar-agents-scrollbar",
                v_flex()
                    .id("sidebar-agents-rows")
                    .track_scroll(&self.sidebar_agents_scroll)
                    .overflow_y_scroll()
                    .w_full()
                    .flex_shrink_1()
                    .min_h_0()
                    .gap(px(TREE_GAP))
                    .px(px(row_metrics::LIST_PAD))
                    .children(rows),
                &self.sidebar_agents_scroll,
            ))
            .pb(px(4.));
        if cfg!(test) || !crate::ui::tab_strip::badge_motion_enabled() {
            progress.set(target);
            return agents_area
                .max_h(px(32. + content_height * target))
                .into_any_element();
        }
        agents_area
            .with_animation(
                ("sidebar-agents-space", self.sidebar_agents_gen as usize),
                Animation::new(std::time::Duration::from_millis(
                    crate::ui::tab_strip::TRANSITION_MS,
                ))
                .with_easing(ease_out_quint()),
                move |area, delta| {
                    let share = from + (target - from) * delta;
                    progress.set(share);
                    area.max_h(px(32. + content_height * share))
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{SharedString, TestAppContext};

    use super::{AgentTree, SubagentMark, SubagentRow};
    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::recent_sessions::EmmaStage;

    fn tree(id: &str, stage: EmmaStage, kids: usize) -> AgentTree {
        AgentTree {
            id: SharedString::from(id.to_owned()),
            stage,
            title: SharedString::from(format!("Title {id}")),
            elapsed: SharedString::from("2m"),
            kids: (0..kids)
                .map(|i| SubagentRow {
                    id: SharedString::from(format!("{id}-k{i}")),
                    name: SharedString::from("Explore"),
                    title: SharedString::from(format!("task {i}")),
                    elapsed: SharedString::from("41s"),
                    mark: match i % 4 {
                        0 => SubagentMark::Running,
                        1 => SubagentMark::Done,
                        2 => SubagentMark::Interrupted,
                        _ => SubagentMark::Neutral,
                    },
                })
                .collect(),
        }
    }

    #[gpui::test]
    fn forty_retained_tasks_have_scroll_access(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_agents = vec![tree("many", EmmaStage::Build, 40)];
            cx.notify();
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            assert!(app.sidebar_agents_scroll.bounds().size.height > gpui::px(0.));
            assert!(app.sidebar_agents_scroll.max_offset().y > gpui::px(0.));
        });
    }

    #[gpui::test]
    fn toggle_ends_at_last_requested_state_with_and_without_rows(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        for trees in [
            vec![],
            vec![
                tree("a", EmmaStage::Build, 3),
                tree("b", EmmaStage::Hunt, 2),
            ],
        ] {
            app.update_in(&mut vcx, |app, _window, cx| {
                app.sidebar_agents = trees;
                app.toggle_sidebar_agents(cx);
                app.toggle_sidebar_agents(cx);
                app.toggle_sidebar_agents(cx);
                assert!(app.sidebar_agents_collapsed);
                assert_eq!(app.sidebar_agents_gen % 2, 1);
            });
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, _window, cx| {
                assert_eq!(app.sidebar_agents_progress.get(), 0.);
                app.toggle_sidebar_agents(cx);
                assert!(!app.sidebar_agents_collapsed);
            });
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, _window, _cx| {
                assert_eq!(app.sidebar_agents_progress.get(), 1.);
            });
        }
    }
}
