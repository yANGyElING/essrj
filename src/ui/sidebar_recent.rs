use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, SharedString, Window, div,
    prelude::*, px, radians,
};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, h_flex, v_flex,
};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::ideas::{IdeaEntry, IdeaStatus};
use crate::ui::recent_sessions::{
    EmmaStage, MAX_TAGS, MAX_VISIBLE_PER_BUCKET, RecentBucket, RecentSession, TaskTag, bucket_rows,
};
use crate::ui::sidebar_motion::{MOVE, STATE, sticky};
use crate::ui::sidebar_rows::{compact_time_ago, row_metrics};

fn stage_label(stage: EmmaStage) -> &'static str {
    t(match stage {
        EmmaStage::Shape => L10nKey::SidebarStageShape,
        EmmaStage::Plan => L10nKey::SidebarStagePlan,
        EmmaStage::Build => L10nKey::SidebarStageBuild,
        EmmaStage::Hunt => L10nKey::SidebarStageHunt,
        EmmaStage::Direct => L10nKey::SidebarStageDirect,
        EmmaStage::Stashed => L10nKey::SidebarStageStashed,
        EmmaStage::Released => L10nKey::SidebarOrdinarySession,
        EmmaStage::Completed => L10nKey::SidebarStageCompleted,
    })
}

pub(crate) fn stage_icon_path(stage: EmmaStage) -> &'static str {
    match stage {
        EmmaStage::Shape => "icons/stage-shape.svg",
        EmmaStage::Plan => "icons/stage-plan.svg",
        EmmaStage::Build => "icons/stage-build.svg",
        EmmaStage::Hunt => "icons/stage-hunt.svg",
        EmmaStage::Direct => "icons/stage-direct.svg",
        EmmaStage::Stashed => "icons/stage-stash.svg",
        // `released` is historical runtime metadata, not an Emma stage.
        EmmaStage::Released => "icons/terminal.svg",
        EmmaStage::Completed => "icons/stage-done.svg",
    }
}

/// The stage's name, plus where a paused task was shelved from. Takes the two
/// fields it reads rather than a whole row: the Agents section asks the same
/// question about a subagent that was never a Recent session.
pub(crate) fn stage_tooltip(stage: EmmaStage, stashed_from: Option<EmmaStage>) -> String {
    let label = stage_label(stage);
    if stage == EmmaStage::Released {
        return label.to_owned();
    }
    if stage == EmmaStage::Stashed {
        if let Some(
            from @ (EmmaStage::Shape
            | EmmaStage::Plan
            | EmmaStage::Build
            | EmmaStage::Hunt
            | EmmaStage::Direct),
        ) = stashed_from
        {
            return format!("Emma · {label} · {}", stage_label(from));
        }
    }
    format!("Emma · {label}")
}

/// Cell and pill geometry for the Recent tabs.
///
/// Each cell is sized by its own contents — padding, the status glyph, its two
/// gaps, and the measured label and count — which is what keeps the switch
/// compact at any sidebar width and in any locale. The pill that marks the
/// active cell *is* that cell's rectangle, so the slide interpolates the pill's
/// left edge and its width together rather than translating a fixed-width slab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BucketGeometry {
    pub cell_widths: [f32; 2],
    /// Whether the cells carry their counts. A count gives way before a label
    /// does, the way the tab strip's own badge does — the switch is sized by
    /// what it shows, so at a narrow sidebar the labels are what survives.
    pub show_counts: bool,
}

impl BucketGeometry {
    /// The pill's inset from the groove's inner edge.
    const INSET: f32 = 2.;
    /// The groove's own hairline, which both the cells and the pill sit inside
    /// of. Together with `INSET` this is the reference's "内缩 3": one pixel of
    /// hairline plus two of breathing room before the first cell.
    const BORDER: f32 = 1.;
    /// The pill's height, and the height of the cell it covers: the two are the
    /// same rectangle by design, so that clicking a cell and seeing it lit are
    /// the same target.
    const CELL_H: f32 = 20.;
    /// 9px of padding either side, the 10px status glyph, and 5px on each side
    /// of the label: the room a cell needs before any text.
    const FIXED: f32 = 38.;

    pub(crate) fn new(label_widths: [f32; 2], count_widths: [f32; 2]) -> Self {
        let mut cell_widths = [0.; 2];
        for (index, width) in cell_widths.iter_mut().enumerate() {
            *width = Self::FIXED + label_widths[index] + count_widths[index];
        }
        Self {
            cell_widths,
            show_counts: true,
        }
    }

    /// The geometry that fits `available`, dropping the counts when the two
    /// cells cannot. Both cells drop them together: one numbered cell beside
    /// one bare cell would read as a mistake rather than a squeeze.
    ///
    /// At larger sidebar fonts, labels may also need elision. Divide the
    /// remaining text room proportionally so both clickable cells still fit.
    pub(crate) fn fitting(label_widths: [f32; 2], count_widths: [f32; 2], available: f32) -> Self {
        let counted = Self::new(label_widths, count_widths);
        if counted.track_width() <= available {
            return counted;
        }
        let mut bare = Self::new(label_widths, [0.; 2]);
        bare.show_counts = false;
        let text_budget =
            (available - Self::INSET * 2. - Self::BORDER * 2. - Self::FIXED * 2.).max(0.);
        let total = label_widths.iter().sum::<f32>();
        if total > text_budget {
            for (index, width) in bare.cell_widths.iter_mut().enumerate() {
                *width = Self::FIXED + label_widths[index] * text_budget / total;
            }
        }
        bare
    }

    pub(crate) fn track_width(self) -> f32 {
        Self::INSET * 2. + Self::BORDER * 2. + self.cell_widths.iter().sum::<f32>()
    }

    pub(crate) fn track_height() -> f32 {
        Self::CELL_H + Self::INSET * 2. + Self::BORDER * 2.
    }

    /// Where cell `index` starts, in the frame the cells and the pill are both
    /// placed in. One frame and one origin is what keeps the pill exactly over
    /// the cell it lights: laying the cells out in the flow while the pill
    /// floated in its own frame left them a pixel or two apart.
    pub(crate) fn cell_left(self, index: usize) -> f32 {
        Self::INSET + self.cell_widths[..index].iter().sum::<f32>()
    }

    /// The pill's `(left, width)` when `index`'s cell is the active one. The
    /// pill *is* that cell's rectangle — same frame, same width.
    pub(crate) fn pill(self, index: usize) -> (f32, f32) {
        (self.cell_left(index), self.cell_widths[index])
    }
}

/// Which list the Recent section shows. The two lists share the section's
/// two buckets: history tabs hold sessions, idea tabs hold ideas, and both
/// read "open vs. closed" the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecentSource {
    History,
    Ideas,
}

/// Cell and pill geometry for the source switch: a pair of icon cells that
/// borrow the bucket switch's own syntax — same inset, hairline, height and
/// pill-as-cell rectangle — so the two controls read as one family. Fixed
/// 26px cells because icons carry no text to measure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SourceGeometry {
    pub cell_width: f32,
}

impl SourceGeometry {
    /// Same inset / hairline / height as the bucket switch.
    const INSET: f32 = 2.;
    const BORDER: f32 = 1.;
    const CELL_H: f32 = 20.;
    const CELL_W: f32 = 26.;

    pub(crate) fn new() -> Self {
        Self {
            cell_width: Self::CELL_W,
        }
    }

    pub(crate) fn track_width(self) -> f32 {
        Self::INSET * 2. + Self::BORDER * 2. + self.cell_width * 2.
    }

    pub(crate) fn track_height() -> f32 {
        Self::CELL_H + Self::INSET * 2. + Self::BORDER * 2.
    }

    pub(crate) fn cell_left(self, index: usize) -> f32 {
        Self::INSET + self.cell_width * index as f32
    }

    pub(crate) fn pill(self, index: usize) -> (f32, f32) {
        (self.cell_left(index), self.cell_width)
    }
}

/// Mixes two inks on the way from one to the other, in RGB so a hue shift can
/// never swing the long way round. The providers page blends its own animated
/// inks this way; this is the same arithmetic, kept local because the two live
/// in different modules.
fn blend_ink(from: gpui::Hsla, to: gpui::Hsla, delta: f32) -> gpui::Hsla {
    let from: gpui::Rgba = from.into();
    let to: gpui::Rgba = to.into();
    gpui::Rgba {
        r: from.r + (to.r - from.r) * delta,
        g: from.g + (to.g - from.g) * delta,
        b: from.b + (to.b - from.b) * delta,
        a: from.a + (to.a - from.a) * delta,
    }
    .into()
}

/// The idea rows one tab shows, plus how many ideas that tab holds. Ideas
/// reuse the sessions' visibility cap: a longer list scrolls rather than
/// silently truncating while the badge still counts everything.
pub(crate) fn idea_rows(ideas: &[IdeaEntry], bucket: RecentBucket) -> (usize, Vec<&IdeaEntry>) {
    let mut visible: Vec<&IdeaEntry> = ideas
        .iter()
        .filter(|idea| idea.status.bucket() == bucket)
        .collect();
    let total = visible.len();
    visible.truncate(MAX_VISIBLE_PER_BUCKET);
    (total, visible)
}

/// An idea status's label lives in i18n; the icon is the same bulb for every
/// status, with the status's name in the tooltip.
pub(crate) fn idea_status_label(status: IdeaStatus) -> &'static str {
    t(match status {
        IdeaStatus::Pending => L10nKey::SidebarIdeaPending,
        IdeaStatus::Running => L10nKey::SidebarIdeaRunning,
        IdeaStatus::Paused => L10nKey::SidebarIdeaPaused,
        IdeaStatus::Implemented => L10nKey::SidebarIdeaImplemented,
        IdeaStatus::Discarded => L10nKey::SidebarIdeaDiscarded,
    })
}

/// The fields one history row's two-line template reads, ending in the number
/// its second line shows: the session's creation rank across the whole
/// workspace, not this list's visible position. One numbering space spans
/// both tabs and survives the visibility cap — a row keeps its number for
/// life, however many older rows the cap hides.
pub(crate) fn history_row_fields(
    session: &RecentSession,
) -> (String, u64, &'static str, String, Vec<TaskTag>, u32) {
    (
        session.title.clone(),
        session.updated_at,
        stage_icon_path(session.stage),
        stage_tooltip(session.stage, session.stashed_from),
        session.tags.clone(),
        session.seq,
    )
}

impl Tty7App {
    pub(crate) fn toggle_sidebar_recent(&mut self, cx: &mut Context<Self>) {
        self.sidebar_recent_from = self.sidebar_recent_progress.get();
        self.sidebar_recent_collapsed = !self.sidebar_recent_collapsed;
        self.sidebar_recent_gen += 1;
        cx.notify();
    }

    pub(crate) fn sidebar_recent_area(
        &self,
        family: gpui::SharedString,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let hover = gpui::rgb(sf.hover);
        let motion_on = crate::ui::tab_strip::badge_motion_enabled();
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let stages = cx.global::<crate::ui::presets::ActiveEmmaStages>().0;
        let sidebar_family = family.to_string();
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;
        // Recent lists persisted Emma tasks, not closed tabs or raw Pi history.
        // Keep the section mounted even when empty so it remains discoverable.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let collapsed = self.sidebar_recent_collapsed;
        // With motion off nothing else writes the target before the rows are
        // built below, and the rows read the fold's progress for their ink:
        // set it here so an expanding section is not drawn at the old opacity.
        if !motion_on {
            self.sidebar_recent_progress
                .set(if collapsed { 0. } else { 1. });
        }
        let (open_count, _) = bucket_rows(&self.recent_sessions, RecentBucket::Open);
        let (closed_count, _) = bucket_rows(&self.recent_sessions, RecentBucket::Closed);
        let (idea_open_count, _) = idea_rows(&self.recent_ideas, RecentBucket::Open);
        let (idea_closed_count, _) = idea_rows(&self.recent_ideas, RecentBucket::Closed);
        let source = self.recent_source;
        let (open_count, closed_count, visible_rows) = match source {
            RecentSource::History => {
                let (_, visible) = bucket_rows(&self.recent_sessions, self.recent_bucket);
                (
                    open_count,
                    closed_count,
                    visible
                        .into_iter()
                        .map(history_row_fields)
                        .collect::<Vec<_>>(),
                )
            }
            RecentSource::Ideas => (
                idea_open_count,
                idea_closed_count,
                idea_rows(&self.recent_ideas, self.recent_bucket)
                    .1
                    .iter()
                    .enumerate()
                    .map(|(index, idea)| {
                        let tip = format!("Emma · {}", idea_status_label(idea.status));
                        // Ideas hold no rank in the session history: their
                        // number keeps counting the rows a tab shows, as it
                        // always did.
                        (
                            idea.title.clone(),
                            idea.created_at,
                            "icons/bulb.svg",
                            tip,
                            Vec::new(),
                            (index + 1) as u32,
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
        };
        // A type chip is its own ink on a wash of that ink — no outline, so a
        // second line of three reads as labels rather than as boxes.
        let danger = cx.theme().danger;
        let info = cx.theme().info;
        let warning = cx.theme().warning;
        let success = cx.theme().success;
        let tag_ink = move |tag: TaskTag| -> gpui::Hsla {
            match tag {
                TaskTag::Bug => danger,
                TaskTag::Feature => info,
                TaskTag::Perf => warning,
                TaskTag::Test => success,
                TaskTag::Refactor => gpui::rgb(stages.shape).into(),
                TaskTag::Ui => gpui::rgb(stages.build).into(),
                TaskTag::Docs | TaskTag::Chore => muted,
            }
        };
        let chip = |ink: gpui::Hsla, label: String| {
            div()
                .flex_shrink_0()
                .h(px(16. * scale))
                .px(px(6.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .bg(ink.opacity(0.14))
                .text_size(px(0.65625 * rem))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .child(label)
        };
        let recent_rows: Vec<AnyElement> = if visible_rows.is_empty() {
            // An empty tab means something different from an empty section: a
            // reader who has just switched to Closed should not be told there
            // are no Emma sessions at all. The idea list names itself the same
            // way when the source switch is showing it.
            let (empty_section, empty_tab) = match source {
                RecentSource::History => (
                    L10nKey::SidebarNoRecentSessions,
                    L10nKey::SidebarNoSessionsInBucket,
                ),
                RecentSource::Ideas => (L10nKey::SidebarNoIdeas, L10nKey::SidebarNoIdeasInBucket),
            };
            let empty = if open_count + closed_count == 0 {
                empty_section
            } else {
                empty_tab
            };
            vec![
                div()
                    .w_full()
                    .py(px(8.))
                    .px(px(row_metrics::ROW_PAD))
                    .text_size(px(0.75 * rem))
                    .text_color(dim)
                    .child(t(empty))
                    .into_any_element(),
            ]
        } else {
            // Expanding the section only moves its clip and fades the block in;
            // it deliberately does not replay each row. Only a real list change
            // (a bucket or source switch) rides the row identity.
            let bucket_gen = self.recent_bucket_gen;
            let source_gen = self.recent_source_gen;
            visible_rows
                .iter()
                .enumerate()
                .map(
                    |(index, (row_title, row_time, row_icon, row_tip, row_tags, row_number))| {
                        let row_tags = row_tags.clone();
                        let row_key = format!("{index}-{row_title}");
                        let task_dir = row_key.clone();
                        let selected = self.recent_selected.as_deref() == Some(task_dir.as_str());
                        let row_bg = if selected {
                            cx.theme().list_active
                        } else {
                            cx.theme().transparent
                        };
                        // Recent rows now wash in and out on the same 120ms beat
                        // as the session rows above them. The selected row keeps
                        // its own surface, the way an active session row does.
                        let hover_key = SharedString::from(format!("recent-hover-{task_dir}"));
                        let hover_wash = (motion_on && !selected)
                            .then(|| self.sidebar_row_motion.hover_key(&hover_key))
                            .flatten();
                        // Ideas carry no stage: the bulb is their glyph, in the
                        // stage-neutral muted ink a bare glyph cannot outshine.
                        let ink: gpui::Hsla = match source {
                            RecentSource::History => {
                                // Preserve each session's own stage hue by resolving
                                // it from the icon path this row was given.
                                match *row_icon {
                                    "icons/stage-shape.svg" => gpui::rgb(stages.shape).into(),
                                    "icons/stage-plan.svg" => gpui::rgb(stages.plan).into(),
                                    "icons/stage-build.svg" => gpui::rgb(stages.build).into(),
                                    "icons/stage-hunt.svg" => gpui::rgb(stages.hunt).into(),
                                    "icons/stage-direct.svg" => gpui::rgb(stages.direct).into(),
                                    "icons/stage-done.svg" => cx.theme().success,
                                    "icons/stage-stash.svg" => gpui::rgb(stages.stashed).into(),
                                    _ => gpui::rgb(stages.stashed).into(),
                                }
                            }
                            RecentSource::Ideas => muted,
                        };
                        let icon_path = *row_icon;
                        let stage_tip = row_tip.clone();
                        // Ideas carry no tag chips; sessions keep theirs, capped
                        // at MAX_TAGS with any overflow counted into the last chip.
                        let mut chips: Vec<AnyElement> = row_tags
                            .iter()
                            .take(MAX_TAGS)
                            .map(|tag| {
                                chip(tag_ink(*tag), tag.label().to_owned()).into_any_element()
                            })
                            .collect();
                        if let Some(hidden) = row_tags.len().checked_sub(MAX_TAGS)
                            && hidden > 0
                        {
                            chips.push(chip(muted, format!("+{hidden}")).into_any_element());
                        }
                        h_flex()
                            .id(SharedString::from(format!("sidebar-recent-{task_dir}")))
                            .relative()
                            .w_full()
                            .min_h(px((32. * scale + 16.).max(48.)))
                            .py(px(6.))
                            .px(px(row_metrics::ROW_PAD))
                            .items_center()
                            .gap(px(row_metrics::GAP))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(row_bg)
                            // With motion on the wash is an overlay that fades;
                            // without it the row keeps the plain hover style.
                            .when(!motion_on, |row| row.hover(|s| s.bg(hover)))
                            .when_some(hover_wash, |row, a| {
                                row.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .rounded(px(6.))
                                        .bg(hover)
                                        .opacity(a),
                                )
                            })
                            // The demo's `.recent-icon`: an 18px slot with the 14px
                            // glyph centred in it. Letting the glyph size the column
                            // instead started every title 4px left of where the demo
                            // puts it, and tied that edge to whatever the glyph
                            // happens to measure.
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "sidebar-recent-stage-{task_dir}"
                                    )))
                                    .flex()
                                    .flex_shrink_0()
                                    .w(px(18.))
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        gpui::svg()
                                            .path(icon_path)
                                            .flex_shrink_0()
                                            // 20px ring against the 18px session disc:
                                            // a hollow outline reads smaller than a
                                            // solid disc of the same diameter, so
                                            // the ring gets ~11% optical magnification.
                                            .size(px(20. * scale.max(1.)))
                                            // The stage's own ink — a hue per
                                            // in-progress stage, the resting
                                            // neutral for stashed, success green
                                            // for completed — is the row's status
                                            // signal; the glyph itself stays a
                                            // tier under the title the way the
                                            // clock it replaced was.
                                            .text_color(ink)
                                            .with_animation(
                                                // The stage is part of the
                                                // identity, so a row that moves
                                                // from build to done replays the
                                                // fade on the *new* glyph rather
                                                // than swapping it in.
                                                SharedString::from(format!(
                                                    "sidebar-recent-icon-{task_dir}-{icon_path}"
                                                )),
                                                Animation::new(STATE).with_easing(sticky),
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
                            // Two lines: the title, then what the task *was* — its
                            // number in the history and the kinds of work it
                            // touched. This column is the row's only flexible
                            // child, so the stage glyph and the clock keep the
                            // full height's centre line while a long title
                            // truncates instead of pushing them apart.
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(0.6875 * rem))
                                            // The row's height is the sum of its
                                            // parts, so the title's line box is
                                            // pinned rather than left to whatever
                                            // the font's default leading is: two
                                            // lines plus the gap plus the padding
                                            // is 48 exactly.
                                            .line_height(px(16. * scale))
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(text)
                                            .child(row_title.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .h(px(16. * scale))
                                            .items_center()
                                            .gap(px(4.))
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(sidebar_family.clone())
                                                    .text_size(px(0.625 * rem))
                                                    .text_color(dim)
                                                    // The number is the session's
                                                    // creation rank across the
                                                    // whole workspace — one
                                                    // numbering space over both
                                                    // tabs, stable however many
                                                    // older rows the cap hides —
                                                    // not this list's visible
                                                    // position.
                                                    .child(format!("#{row_number}")),
                                            )
                                            .children(chips),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(0.625 * rem))
                                    .text_color(dim)
                                    .font_family(sidebar_family.clone())
                                    .child(compact_time_ago(now, *row_time)),
                            )
                            .on_click(cx.listener({
                                let task_dir = task_dir.clone();
                                move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.select_recent_session(task_dir.clone(), cx);
                                }
                            }))
                            .on_double_click(cx.listener({
                                let task_dir = task_dir.clone();
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_recent_session(task_dir.clone(), window, cx);
                                }
                            }))
                            .on_hover({
                                let motion = self.sidebar_row_motion.clone();
                                let key = hover_key.clone();
                                move |hovered, window, _cx| {
                                    // Reduced motion paints the wash with a
                                    // plain `.hover()`; the keyed clock would
                                    // only force a repaint nobody reads.
                                    if !motion_on {
                                        return;
                                    }
                                    motion.set_hover_key(key.clone(), *hovered);
                                    window.refresh();
                                }
                            })
                            // A real list change crossfades the new rows in place.
                            // No per-row slide or stagger: iOS switches a
                            // segmented list as one block, and the section's own
                            // clip handles expand/collapse separately.
                            .with_animation(
                                SharedString::from(format!(
                                    "sidebar-recent-row-{bucket_gen}-{source_gen}-{task_dir}"
                                )),
                                Animation::new(STATE).with_easing(sticky),
                                |el, delta| el.opacity(delta),
                            )
                            .into_any_element()
                    },
                )
                .collect()
        };
        let chevron_from = self.sidebar_recent_progress.get();
        let chevron_target = if collapsed { 0. } else { 1. };
        let caption_hover_key = SharedString::from("sidebar-recent-caption-hover");
        let caption_hover = motion_on
            .then(|| self.sidebar_row_motion.hover_key(&caption_hover_key))
            .flatten();
        let label = h_flex()
            .id("sidebar-recent-toggle")
            .relative()
            .when(cfg!(test), |label| {
                label.debug_selector(move || "sidebar-recent-caption".to_string())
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
            // The demo lifts the caption a tier on hover as well as tinting the
            // band: a background that moves under unchanged text reads as an
            // accident. The chevron keeps its own colour, there as here — it is
            // the affordance, not the label.
            .hover(move |s| {
                let s = s.text_color(muted);
                // With motion the band fades in as its own layer; without it,
                // the plain hover style carries the band.
                if motion_on { s } else { s.bg(hover) }
            })
            .when_some(caption_hover, |label, a| {
                label.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(6.))
                        .bg(hover)
                        .opacity(a),
                )
            })
            .on_hover({
                let motion = self.sidebar_row_motion.clone();
                let key = caption_hover_key.clone();
                move |hovered, window, _cx| {
                    if !motion_on {
                        return;
                    }
                    motion.set_hover_key(key.clone(), *hovered);
                    window.refresh();
                }
            })
            .child(
                t(match source {
                    RecentSource::History => L10nKey::SidebarRecentGroup,
                    RecentSource::Ideas => L10nKey::SidebarIdeasGroup,
                })
                .to_uppercase(),
            )
            // The chevron centers in the trailing slot the status dots
            // center in: the caption's padding ends where the rows' own
            // padding does, so the collapse control and the active badge
            // share one centre line down the sidebar. It rotates through
            // the turn rather than swapping glyphs: the motion says which
            // way the section went.
            .child(
                crate::ui::tab_strip::trailing_slot()
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(px(12.))
                            .text_color(dim)
                            .with_animation(
                                ("sidebar-recent-chevron", self.sidebar_recent_gen as usize),
                                Animation::new(MOVE).with_easing(sticky),
                                move |icon, delta| {
                                    let share =
                                        chevron_from + (chevron_target - chevron_from) * delta;
                                    icon.rotate(radians(std::f32::consts::FRAC_PI_2 * share))
                                },
                            ),
                    )
                    .when(cfg!(test), |slot| {
                        slot.debug_selector(|| "sidebar-recent-caption-tail".to_string())
                    }),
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
            // The rows fade as one block with the section's height; the
            // caption above them stays put.
            .opacity(self.sidebar_recent_progress.get())
            .overflow_y_scroll()
            .px(px(row_metrics::LIST_PAD))
            .children(recent_rows);
        // Both tabs' totals are read even when only one is on screen: the
        // inactive cell still has to say how much is behind it. With no rows
        // behind either tab the switch would only be a pair of zeroes — and a
        // folded section shows its caption alone, so the switch is not mounted
        // then: the fold keeps 46px, which fits the caption and nothing more,
        // and the groove would otherwise peek out below it.
        let total_rows = match source {
            RecentSource::History => open_count + closed_count,
            RecentSource::Ideas => idea_open_count + idea_closed_count,
        };
        let show_source_pair = !collapsed && !self.recent_ideas.is_empty();
        let filter = (!collapsed && total_rows > 0).then(|| {
            self.recent_bucket_filter(
                open_count,
                closed_count,
                show_source_pair,
                family.clone(),
                scale,
                window,
                cx,
            )
        });
        // The caption remains just above the rail's bottom edge. Giving this section a
        // fixed caption basis and animating only its share of free space lets
        // the tab list take back the rest without either scroll area remounting.
        let target = if collapsed { 0. } else { 1. };
        let from = self.sidebar_recent_from;
        let progress = self.sidebar_recent_progress.clone();
        let min_height = 32.
            + if collapsed {
                0.
            } else {
                // Preserve a usable row viewport below the caption and
                // optional filter when the other sidebar sections are long.
                24. + if filter.is_some() { 32. * scale } else { 0. }
            };
        let recent_area = v_flex()
            .w_full()
            .min_h(px(min_height))
            .flex_basis(px(32.))
            .flex_shrink(0.)
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .pt(px(4.))
                    .px(px(row_metrics::LIST_PAD))
                    .child(label),
            )
            .when_some(filter, |area, filter| area.child(filter))
            .child(crate::ui::scrollbar::with_vertical_scrollbar(
                "sidebar-recent-scrollbar",
                rows_area.h_full(),
                &self.sidebar_recent_scroll,
            ))
            .pb(px(4.));
        if cfg!(test) || !crate::ui::tab_strip::badge_motion_enabled() {
            progress.set(target);
            return recent_area.flex_grow(target).into_any_element();
        }
        recent_area
            .with_animation(
                ("sidebar-recent-space", self.sidebar_recent_gen as usize),
                // Folding away is STATE, unfolding is MOVE: the exit is one
                // step quicker than the entrance.
                Animation::new(if collapsed { STATE } else { MOVE }).with_easing(sticky),
                move |area, delta| {
                    let share = from + (target - from) * delta;
                    progress.set(share);
                    area.flex_grow(share)
                },
            )
            .into_any_element()
    }

    /// pill cut from the sidebar's own surface. Sizing each cell from measured
    /// text — rather than giving each half the row — is what keeps the control
    /// compact at any sidebar width and in any locale, and it is why the pill
    /// interpolates both its left edge and its width as it slides.
    fn recent_bucket_filter(
        &self,
        open: usize,
        closed: usize,
        show_source_pair: bool,
        family: gpui::SharedString,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Reference segmented control: a pale grey track and a white
        // selected cell, independent of the sidebar's background tint.
        let dark = crate::ui::theme::theme_dark(cx);
        let track_fill = gpui::rgb(if dark { 0x292d34 } else { 0xedeef0 });
        let selected_fill = gpui::rgb(if dark { 0x414650 } else { 0xffffff });
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let ok = cx.theme().success;
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;
        let label_size = 0.65625 * rem;
        let font = gpui::Font {
            family: family.clone(),
            ..Default::default()
        };
        let labels = [
            t(L10nKey::SidebarRecentFilterOpen),
            t(L10nKey::SidebarRecentFilterClosed),
        ];
        let counts = [open, closed];
        let mut label_widths = [0.; 2];
        let mut count_widths = [0.; 2];
        for index in 0..2 {
            label_widths[index] = crate::ui::tab_strip::measure_text(
                &window.text_system(),
                &font,
                label_size,
                labels[index],
            );
            count_widths[index] = crate::ui::tab_strip::measure_text(
                &window.text_system(),
                &font,
                label_size,
                &counts[index].to_string(),
            );
        }
        let source_pair = show_source_pair.then(|| SourceGeometry::new().track_width() + 6.);
        let geometry = BucketGeometry::fitting(
            label_widths,
            count_widths,
            // The switch has to fit inside the sidebar's own content width,
            // the same width the rows' list measures against — less the
            // source pair and its gap when that is mounted in the same row.
            self.sidebar_width.get() - 2. * row_metrics::LIST_PAD - source_pair.unwrap_or(0.),
        );
        let widths = geometry.cell_widths;
        let cell_h = BucketGeometry::CELL_H.max(label_size * 1.25 + 4.);
        let active = usize::from(self.recent_bucket == RecentBucket::Closed);
        let from = usize::from(self.recent_bucket_from == RecentBucket::Closed);
        let (from_left, from_width) = geometry.pill(from);
        let (to_left, to_width) = geometry.pill(active);
        let pill = |left: f32, width: f32| {
            div()
                .absolute()
                .top(px(BucketGeometry::INSET))
                .left(px(left))
                .h(px(cell_h))
                .w(px(width))
                .rounded(px(5.))
                .bg(selected_fill)
        };
        let pill: AnyElement = if cfg!(test) || !crate::ui::tab_strip::badge_motion_enabled() {
            pill(to_left, to_width).into_any_element()
        } else {
            pill(from_left, from_width)
                .with_animation(
                    ("sidebar-recent-pill", self.recent_bucket_gen as usize),
                    Animation::new(MOVE).with_easing(sticky),
                    move |element, delta| {
                        element
                            .left(px(from_left + (to_left - from_left) * delta))
                            .w(px(from_width + (to_width - from_width) * delta))
                    },
                )
                .into_any_element()
        };
        let mut cells: Vec<AnyElement> = Vec::with_capacity(2);
        // Whether the ink follows the pill. The reference's selected cell eases
        // into its brighter colour over the same beat the pill takes to arrive;
        // tests take the destination at once, the way every other transition
        // here does.
        let ink_moves = !cfg!(test) && crate::ui::tab_strip::badge_motion_enabled();
        let step = Animation::new(STATE).with_easing(sticky);
        for index in 0..2 {
            let bucket = if index == 0 {
                RecentBucket::Open
            } else {
                RecentBucket::Closed
            };
            // Each cell's ink travels from where that cell *was* to where it
            // ends, so the two cells cross-fade against each other rather than
            // snapping; the count keeps its own one-shade difference.
            let ink = |active: bool| if active { text } else { muted };
            let count_ink = |active: bool| if active { muted } else { dim };
            let (ink_from, ink_to) = (ink(index == from), ink(index == active));
            let (count_from, count_to) = (count_ink(index == from), count_ink(index == active));
            // Open is a live task (a filled dot inside a ring), closed is done
            // (a check inside a ring) — the same two states the rows' own
            // stage glyphs end in.
            let glyph: AnyElement = if bucket == RecentBucket::Open {
                div()
                    .flex_shrink_0()
                    .size(px(10.))
                    .rounded_full()
                    .border_1()
                    .border_color(ok)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(3.5)).rounded_full().bg(ok))
                    .into_any_element()
            } else {
                // No colour of its own: the check takes the cell's ink, so the
                // cell's own transition carries it too.
                gpui::svg()
                    .path("icons/circle-check.svg")
                    .flex_shrink_0()
                    .size(px(10.))
                    .into_any_element()
            };
            let cell = h_flex()
                .id(SharedString::from(format!("sidebar-recent-bucket-{index}")))
                // The cell is placed in the same frame as the pill, at the
                // pill's own top and height: the lit cell and the clickable
                // cell are the same rectangle.
                .absolute()
                .top(px(BucketGeometry::INSET))
                .left(px(geometry.cell_left(index)))
                .h(px(cell_h))
                .w(px(widths[index]))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .cursor_pointer()
                .text_size(px(label_size))
                .line_height(px(label_size * 1.25))
                .text_color(ink_to)
                .child(glyph)
                .child(div().min_w_0().truncate().child(labels[index]))
                .when(geometry.show_counts, |cell| {
                    let count = div()
                        .flex_shrink_0()
                        .text_color(count_to)
                        .child(counts[index].to_string());
                    let count = if ink_moves && count_from != count_to {
                        count
                            .with_animation(
                                SharedString::from(format!(
                                    "sidebar-recent-count-{index}-{}",
                                    self.recent_bucket_gen
                                )),
                                step.clone(),
                                move |element, delta| {
                                    element.text_color(blend_ink(count_from, count_to, delta))
                                },
                            )
                            .into_any_element()
                    } else {
                        count.into_any_element()
                    };
                    cell.child(count)
                })
                .on_click(cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    this.select_recent_bucket(bucket, cx);
                }));
            // The label and the check glyph inherit the cell's colour, so
            // animating it here carries them; only the count, which is a shade
            // apart from the label, is animated on its own above.
            let cell = if ink_moves && ink_from != ink_to {
                cell.with_animation(
                    SharedString::from(format!(
                        "sidebar-recent-cell-{index}-{}",
                        self.recent_bucket_gen
                    )),
                    step.clone(),
                    move |element, delta| element.text_color(blend_ink(ink_from, ink_to, delta)),
                )
                .into_any_element()
            } else {
                cell.into_any_element()
            };
            cells.push(cell);
        }
        // Keep the inset geometry without drawing an outline: the subtle
        // track/selected contrast supplies the reference's depth cue.
        // Its size comes from the geometry rather than from its children — the
        // cells are absolutely placed on purpose, so the groove cannot be sized
        // by them and every number has one source.
        let track = div()
            .relative()
            .h(px(cell_h
                + BucketGeometry::INSET * 2.
                + BucketGeometry::BORDER * 2.))
            .w(px(geometry.track_width()))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(track_fill)
            .child(pill)
            .children(cells);
        h_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .px(px(row_metrics::LIST_PAD))
            .pt(px(2.))
            .pb(px(4.))
            .when(show_source_pair, |row| {
                row.child(self.recent_source_pair(family, scale, window, cx))
            })
            .child(track)
            .into_any_element()
    }

    /// The T3 source switch: a pair of 26px icon cells (history clock, idea
    /// bulb) borrowing the bucket switch's own syntax — same inset, hairline,
    /// height, pill-as-cell rectangle and 180ms ease — mounted just before the
    /// bucket track so the two read as one family. Narrow sidebars cannot
    /// hold both controls with counts; the bucket geometry drops its counts
    /// first (its own fitting already does so) and the pair keeps its icons,
    /// which carry no text to measure.
    fn recent_source_pair(
        &self,
        family: gpui::SharedString,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = (family, scale, window);
        let dark = crate::ui::theme::theme_dark(cx);
        let track_fill = gpui::rgb(if dark { 0x292d34 } else { 0xedeef0 });
        let selected_fill = gpui::rgb(if dark { 0x414650 } else { 0xffffff });
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let geometry = SourceGeometry::new();
        let cell_h = SourceGeometry::CELL_H;
        let active = usize::from(self.recent_source == RecentSource::Ideas);
        let from = usize::from(self.recent_source_from == RecentSource::Ideas);
        let (from_left, from_width) = geometry.pill(from);
        let (to_left, to_width) = geometry.pill(active);
        let pill = |left: f32, width: f32| {
            div()
                .absolute()
                .top(px(SourceGeometry::INSET))
                .left(px(left))
                .h(px(cell_h))
                .w(px(width))
                .rounded(px(4.))
                .bg(selected_fill)
        };
        let pill: AnyElement = if cfg!(test) || !crate::ui::tab_strip::badge_motion_enabled() {
            pill(to_left, to_width).into_any_element()
        } else {
            pill(from_left, from_width)
                .with_animation(
                    (
                        "sidebar-recent-source-pill",
                        self.recent_source_gen as usize,
                    ),
                    Animation::new(MOVE).with_easing(sticky),
                    move |element, delta| {
                        element
                            .left(px(from_left + (to_left - from_left) * delta))
                            .w(px(from_width + (to_width - from_width) * delta))
                    },
                )
                .into_any_element()
        };
        let icons = ["icons/clock.svg", "icons/bulb.svg"];
        let tips = [
            t(L10nKey::SidebarRecentGroup),
            t(L10nKey::SidebarIdeasGroup),
        ];
        let mut cells: Vec<AnyElement> = Vec::with_capacity(2);
        let ink_moves = !cfg!(test) && crate::ui::tab_strip::badge_motion_enabled();
        let step = Animation::new(STATE).with_easing(sticky);
        for index in 0..2 {
            let source = if index == 0 {
                RecentSource::History
            } else {
                RecentSource::Ideas
            };
            let ink = |active: bool| if active { text } else { muted };
            let (ink_from, ink_to) = (ink(index == from), ink(index == active));
            let cell = h_flex()
                .id(SharedString::from(format!("sidebar-recent-source-{index}")))
                .absolute()
                .top(px(SourceGeometry::INSET))
                .left(px(geometry.cell_left(index)))
                .h(px(cell_h))
                .w(px(geometry.cell_width))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(ink_to)
                .child(
                    gpui::svg()
                        .path(icons[index])
                        .flex_shrink_0()
                        .size(px(12.))
                        .text_color(ink_to),
                )
                .tooltip({
                    let tip = SharedString::from(tips[index]);
                    move |_window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip.clone()).build(_window, cx)
                    }
                })
                .on_click(cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    this.select_recent_source(source, cx);
                }));
            let cell = if ink_moves && ink_from != ink_to {
                cell.with_animation(
                    SharedString::from(format!(
                        "sidebar-recent-source-cell-{index}-{}",
                        self.recent_source_gen
                    )),
                    step.clone(),
                    move |element, delta| element.text_color(blend_ink(ink_from, ink_to, delta)),
                )
                .into_any_element()
            } else {
                cell.into_any_element()
            };
            cells.push(cell);
        }
        let track = div()
            .relative()
            .h(px(SourceGeometry::track_height()))
            .w(px(geometry.track_width()))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(track_fill)
            .child(pill)
            .children(cells);
        h_flex()
            .flex_shrink_0()
            .items_center()
            .child(track)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::recent_sessions::{EmmaStage, RecentBucket, RecentSession, bucket_rows};

    fn session(index: usize, stage: EmmaStage) -> RecentSession {
        RecentSession {
            id: index.to_string(),
            task_dir: format!("2026100100000{index}_{index}"),
            title: format!("Recent {index}"),
            stage,
            stashed_from: None,
            updated_at: 0,
            seq: index as u32 + 1,
            tags: Vec::new(),
        }
    }

    #[test]
    fn tooltips_distinguish_paused_released_and_historical_stages() {
        crate::ui::i18n::set_locale("zh-CN");
        let tip = super::stage_tooltip;
        assert_eq!(
            tip(EmmaStage::Stashed, Some(EmmaStage::Shape)),
            "Emma · 已暂停 · 方案与计划"
        );
        assert_eq!(
            tip(EmmaStage::Stashed, Some(EmmaStage::Direct)),
            "Emma · 已暂停 · 直接执行（旧版）"
        );
        assert_eq!(tip(EmmaStage::Stashed, None), "Emma · 已暂停");
        assert_eq!(tip(EmmaStage::Released, None), "普通会话");
        assert_eq!(
            super::stage_icon_path(EmmaStage::Released),
            "icons/terminal.svg"
        );
        assert_eq!(
            super::stage_icon_path(EmmaStage::Completed),
            "icons/stage-done.svg"
        );
    }

    #[test]
    fn released_rows_have_no_emma_identity_in_any_locale() {
        for (locale, label) in [
            ("en", "Regular session"),
            ("zh-CN", "普通会话"),
            ("ja-JP", "通常のセッション"),
        ] {
            crate::ui::i18n::set_locale(locale);
            assert_eq!(
                super::stage_tooltip(EmmaStage::Released, Some(EmmaStage::Hunt)),
                label
            );
            assert_eq!(
                super::stage_icon_path(EmmaStage::Released),
                "icons/terminal.svg"
            );
            assert!(super::stage_tooltip(EmmaStage::Completed, None).starts_with("Emma · "));
            assert_eq!(
                super::stage_icon_path(EmmaStage::Completed),
                "icons/stage-done.svg"
            );
        }
    }

    #[gpui::test]
    fn recent_toggle_ends_at_last_requested_state_with_and_without_rows(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        for count in [0, 20] {
            app.update_in(&mut vcx, |app, _window, cx| {
                app.recent_sessions = (0..count)
                    .map(|index| {
                        session(
                            index,
                            [
                                EmmaStage::Shape,
                                EmmaStage::Build,
                                EmmaStage::Hunt,
                                EmmaStage::Plan,
                                EmmaStage::Direct,
                                EmmaStage::Stashed,
                                EmmaStage::Released,
                                EmmaStage::Completed,
                            ][index % 8],
                        )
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
                assert!(
                    recent.top() - tabs.bottom() <= gpui::px(140.),
                    "Recent should follow the tabs and compact Agents header: tabs={tabs:?}, recent={recent:?}"
                );
                // The tabs and Recent split the column evenly; Recent only
                // gives up its filter row. A fixed share of the viewport would
                // shift with every change to the chrome above the list.
                assert!(
                    tabs.size.height <= recent.size.height + gpui::px(48.),
                    "a long tab list must leave space for Recent: tabs={tabs:?}, recent={recent:?}"
                );
                if count == 20 {
                    assert!(app.sidebar_recent_scroll.max_offset().y > gpui::px(0.));
                }
            });
        }
    }

    #[test]
    fn blend_ink_travels_between_the_two_inks_and_lands_on_them() {
        let dim = gpui::hsla(0., 0., 0.2, 1.);
        let bright = gpui::hsla(0., 0., 0.8, 1.);
        assert!((super::blend_ink(dim, bright, 0.).l - dim.l).abs() < 1e-3);
        assert!((super::blend_ink(dim, bright, 1.).l - bright.l).abs() < 1e-3);
        let mid = super::blend_ink(dim, bright, 0.5).l;
        assert!(mid > dim.l && mid < bright.l, "{mid}");
        // Same colour either way round: the cell's ink never jumps when a switch
        // starts and ends on the same tab.
        assert_eq!(super::blend_ink(bright, bright, 0.3).l, bright.l);
    }

    #[test]
    fn bucket_geometry_sizes_cells_by_their_contents_and_pins_the_pill_to_its_cell() {
        let geometry = super::BucketGeometry::new([40., 52.], [12., 18.]);
        assert_eq!(geometry.cell_widths, [90., 108.]);
        assert!(geometry.show_counts);
        assert_eq!(geometry.track_width(), 6. + 90. + 108.);
        // The pill *is* the active cell's rectangle: same frame, same left
        // edge, and the cells are placed by the same method — that is the whole
        // point of `cell_left` being the one origin.
        for index in 0..2 {
            assert_eq!(geometry.pill(index).0, geometry.cell_left(index), "{index}");
        }
        assert_eq!(geometry.pill(0), (2., 90.));
        assert_eq!(geometry.pill(1), (92., 108.));
        assert_eq!(super::BucketGeometry::track_height(), 26.);
        // A wider label widens the cell the pill has to cover, which is why the
        // slide interpolates width as well as the left edge.
        let wider = super::BucketGeometry::new([40., 120.], [12., 18.]);
        assert!(wider.pill(1).1 > geometry.pill(1).1);
        assert_eq!(wider.track_width(), 6. + 90. + 176.);
        // The pill never overhangs the groove it slides in.
        for index in 0..2 {
            let (left, width) = geometry.pill(index);
            assert!(left + width <= geometry.track_width() - 2., "{index}");
        }
    }

    #[test]
    fn a_switch_that_cannot_fit_drops_its_counts_rather_than_a_label() {
        // English labels: "Open" and "Closed".
        let label_widths = [22., 36.];
        let count_widths = [17., 17.];
        let counted = super::BucketGeometry::new(label_widths, count_widths);
        assert_eq!(counted.track_width(), 6. + 77. + 91.);
        let fitting = super::BucketGeometry::fitting(label_widths, count_widths, 164.);
        assert!(!fitting.show_counts);
        assert_eq!(fitting.cell_widths, [60., 74.]);
        assert!(fitting.track_width() <= 164.);
        // Where it does fit, nothing is taken away.
        let roomy = super::BucketGeometry::fitting(label_widths, count_widths, 200.);
        assert!(roomy.show_counts);
        assert_eq!(roomy, counted);
        // The case this exists for: CJK labels are about three times as wide,
        // and a long history reaches three-digit counts. Together they miss the
        // narrowest sidebar (179 > 164); without the counts they fit (145).
        let cjk_labels = [31.5, 31.5];
        let counted = super::BucketGeometry::new(cjk_labels, count_widths);
        assert_eq!(counted.track_width(), 179.);
        let fitting = super::BucketGeometry::fitting(cjk_labels, count_widths, 164.);
        assert!(!fitting.show_counts);
        assert_eq!(fitting.track_width(), 145.);
        assert!(fitting.track_width() <= 164.);
    }

    #[test]
    fn large_font_bucket_labels_fit_the_narrow_sidebar() {
        let geometry = super::BucketGeometry::fitting([80., 110.], [24., 24.], 164.);
        assert!(!geometry.show_counts);
        assert!(geometry.track_width() <= 164.01);
        assert!(
            geometry
                .cell_widths
                .iter()
                .all(|width| *width > super::BucketGeometry::FIXED)
        );
        assert!(geometry.cell_widths[1] > geometry.cell_widths[0]);
    }

    #[gpui::test]
    fn recent_rows_grow_with_sidebar_text_not_interface_text(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        for size in [12., 16., 24.] {
            let mut extents = Vec::new();
            for count in [19, 20] {
                app.update_in(&mut vcx, |app, _, cx| {
                    cx.global_mut::<crate::core::config::Config>()
                        .sidebar_font_size = size;
                    app.recent_sessions =
                        (0..count).map(|i| session(i, EmmaStage::Build)).collect();
                    cx.notify();
                });
                vcx.run_until_parked();
                extents.push(app.update_in(&mut vcx, |app, _, _| {
                    app.sidebar_recent_scroll.max_offset().y
                }));
            }
            let expected = (32. * size / 16. + 16.).max(48.);
            assert_eq!(extents[1] - extents[0], gpui::px(expected), "size={size}");
        }
    }

    #[test]
    fn filter_labels_are_translated_and_distinct_in_every_locale() {
        for locale in ["en", "zh-CN", "ja-JP"] {
            crate::ui::i18n::set_locale(locale);
            let open = crate::ui::i18n::t(crate::ui::i18n::L10nKey::SidebarRecentFilterOpen);
            let closed = crate::ui::i18n::t(crate::ui::i18n::L10nKey::SidebarRecentFilterClosed);
            assert!(!open.is_empty() && !closed.is_empty(), "{locale}");
            assert_ne!(open, closed, "{locale}");
        }
    }

    #[test]
    fn the_empty_list_names_the_tab_that_is_empty_rather_than_the_section() {
        for locale in ["en", "zh-CN", "ja-JP"] {
            crate::ui::i18n::set_locale(locale);
            let section = crate::ui::i18n::t(crate::ui::i18n::L10nKey::SidebarNoRecentSessions);
            let tab = crate::ui::i18n::t(crate::ui::i18n::L10nKey::SidebarNoSessionsInBucket);
            assert!(!tab.is_empty(), "{locale}");
            assert_ne!(section, tab, "{locale}");
        }
    }

    #[gpui::test]
    fn two_line_rows_keep_one_height_while_the_list_scrolls(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let mut extents = Vec::new();
        for count in [19usize, 20] {
            app.update_in(&mut vcx, |app, _window, cx| {
                app.recent_sessions = (0..count)
                    .map(|index| session(index, EmmaStage::Shape))
                    .collect();
                cx.notify();
            });
            vcx.run_until_parked();
            app.update_in(&mut vcx, |app, _window, _cx| {
                extents.push(app.sidebar_recent_scroll.max_offset().y);
            });
        }
        // Both lists overfill the section, so the difference between their
        // scroll extents is exactly one row — the two-line row's own height,
        // with no margin and nothing wrapping to a third line.
        assert!(extents[0] > gpui::px(0.), "{extents:?}");
        assert_eq!(extents[1] - extents[0], gpui::px(48.), "{extents:?}");
    }

    #[gpui::test]
    fn switching_tabs_shows_the_other_list_from_the_top(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.recent_sessions = (0..20)
                .map(|index| {
                    session(
                        index,
                        if index == 0 {
                            EmmaStage::Completed
                        } else {
                            EmmaStage::Shape
                        },
                    )
                })
                .collect();
            app.select_recent_session("20261001000009_9".into(), cx);
            app.toggle_sidebar_recent(cx);
            app.toggle_sidebar_recent(cx);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _window, cx| {
            assert_eq!(app.recent_bucket, RecentBucket::Open);
            // Nineteen open rows overfill the section; the one closed row does not.
            assert!(app.sidebar_recent_scroll.max_offset().y > gpui::px(0.));
            app.select_recent_bucket(RecentBucket::Closed, cx);
            assert_eq!(app.recent_bucket_gen, 1);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _window, cx| {
            assert_eq!(app.sidebar_recent_scroll.max_offset().y, gpui::px(0.));
            // Switching lists is not switching tasks: the selection survives,
            // it is only in the tab that is not on screen.
            assert_eq!(app.recent_selected.as_deref(), Some("20261001000009_9"));
            app.select_recent_bucket(RecentBucket::Open, cx);
            app.select_recent_bucket(RecentBucket::Open, cx);
            // Re-picking the tab already on screen is not a switch.
            assert_eq!(app.recent_bucket_gen, 2);
        });
    }

    #[test]
    fn history_rows_show_their_workspace_seq_not_their_visible_position() {
        // Stored newest-first, the order the scan leaves, alternating across
        // the two tabs: seq 6 leads the Open list, seq 1 closes the Closed one.
        let sessions: Vec<RecentSession> = (1..=6usize)
            .rev()
            .map(|seq| {
                session(
                    seq - 1,
                    if seq % 2 == 0 {
                        EmmaStage::Shape
                    } else {
                        EmmaStage::Completed
                    },
                )
            })
            .collect();
        let (_, open_visible) = bucket_rows(&sessions, RecentBucket::Open);
        let (_, closed_visible) = bucket_rows(&sessions, RecentBucket::Closed);
        assert_eq!(open_visible.len(), 3);
        assert_eq!(closed_visible.len(), 3);
        // The number a row's second line renders is the last field the
        // template reads, and it is the session's own rank: neither tab's
        // first row is #1, and the two tabs together count 1..=6 exactly
        // once each.
        let number = |row: &RecentSession| {
            let (.., number) = super::history_row_fields(row);
            number
        };
        let open_numbers: Vec<u32> = open_visible.iter().map(|row| number(row)).collect();
        let closed_numbers: Vec<u32> = closed_visible.iter().map(|row| number(row)).collect();
        assert_eq!(open_numbers, [6, 4, 2]);
        assert_eq!(closed_numbers, [5, 3, 1]);
        let mut all = open_numbers;
        all.extend(closed_numbers);
        all.sort_unstable();
        assert_eq!(all, [1, 2, 3, 4, 5, 6]);
    }
}
