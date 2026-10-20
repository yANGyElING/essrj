use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gpui::{
    Animation, AnimationExt as _, AnyElement, Axis, Bounds, Context, Div, FontWeight, MouseButton,
    Pixels, SharedString, Stateful, Window, canvas, deferred, div, ease_out_quint, prelude::*, px,
    radians,
};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{ContextMenu, ContextMenuExt as _};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, IconNamed as _, Sizable as _, h_flex, v_flex,
};

use crate::core::config::Config;
use crate::core::group_key::GroupKey;
use crate::ui::app::Tty7App;
use crate::ui::hints::tab_badge_label;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::reorder::{self, Reorder, Surface};
use crate::ui::sidebar_rules::{
    apply_repo_labels, group_badge, regrouped_order, reordered_rows, sidebar_sections,
};
use crate::ui::tab_sidebar::ROW_GAP;
use crate::ui::tab_strip::{
    DragTab, REORDER_SLIDE_MS, abbreviate_home, elide_keep_edges, elide_label, last_segment_title,
    measure_text, strip_host_prefix,
};

/// The vertical room between group blocks. A repo boundary carries no
/// rule and no fill — the header's caption typography is the boundary,
/// and this gap is all the separation it gets. The first block rides
/// under the EMMA caption with no gap; a drag that reorders blocks
/// keeps the count constant, so the list never jumps. Kept above the
/// rows' own flush packing (ROW_GAP 0) so the boundary reads without
/// shouting.
const GROUP_GAP: f32 = 4.;

/// The row chrome the text budget has to be measured around. These are the
/// numbers the layout below is built from, not a second guess at it — a row
/// that elides against a budget wider than it really has falls back to CSS
/// truncation, which drops the tail this whole module exists to keep.
pub(crate) mod row_metrics {
    /// `border_r_1` on the sidebar itself.
    pub(super) const BORDER: f32 = 1.;
    /// Horizontal padding of the scrolling lists (the demo's `.tabs` /
    /// `.recent` both pad 8).
    pub(crate) const LIST_PAD: f32 = 8.;
    /// Horizontal padding on the row itself.
    pub(crate) const ROW_PAD: f32 = 8.;
    /// Approved demo: a quiet 24px circle carrying a 15px brand mark.
    pub(super) const BOX: f32 = 24.;
    pub(super) const GLYPH: f32 = 15.;
    /// `gap_2` between the row's children.
    pub(crate) const GAP: f32 = 8.;
    /// What the elision budget holds back for the row's trailing content at
    /// its widest — the ⌘N digit (the status dot and its attention disc ride
    /// the icon tile now, not this end of the row). The trailing glyphs
    /// themselves center in the 8px slot at the row's end edge, so this is a
    /// worst-case reserve, not a layout slot: titles may elide a few px
    /// early, never overflow into CSS truncation.
    pub(super) const TRAILING: f32 = 20.;
    /// The branch chip's git-branch glyph.
    pub(super) const BRANCH_ICON: f32 = 11.;
    /// Inside the chip: icon to text.
    pub(super) const BRANCH_GAP: f32 = 4.;
    /// A session row's min-height: the fold's extent estimate, one per row.
    pub(super) const ROW_H: f32 = 34.;

    /// What a row can spend on the title and the branch chip together.
    pub(super) const fn text_budget(width: f32) -> f32 {
        width - BORDER - 2. * LIST_PAD - 2. * ROW_PAD - BOX - GAP - TRAILING - GAP
    }
}

/// What a sidebar row rendered, next to what it had to leave out, so the
/// hover card can be built by comparison instead of deriving the same strings
/// a second time — the two derivations have to agree, and the shortest way to
/// guarantee that is to only ever have one.
struct SidebarRowShown {
    /// The elided title, and the full string it came from. `None` when the
    /// row is showing a placeholder (`Shell 3`) rather than a real title,
    /// which nothing can expand.
    title: Option<(SharedString, SharedString)>,
    branch: Option<(SharedString, SharedString, u32, u32)>,
    /// True when this row's group has a workspace header carrying the
    /// branch — the row itself renders no branch, so the hover card spells
    /// the row's own branch out whether or not it would have elided.
    branch_on_header: bool,
    /// The full working directory — the one-line row has no second line to
    /// carry it, so the hover card is the only place it is spelled out.
    cwd: Option<SharedString>,
}

#[derive(Clone)]
pub(crate) struct DragGroup;

impl Render for DragGroup {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Every detail a sidebar row could not fit, collected so the hover card can
/// be rendered from cloneable data (an `AnyElement` cannot be cloned, but the
/// tooltip closure has to rebuild its content on every hover).
#[derive(Clone)]
struct SidebarInfo {
    /// Full path, when the row's title was elided.
    title: Option<SharedString>,
    /// Full branch plus diff counts, when the row's branch was elided.
    branch: Option<(SharedString, u32, u32)>,
    /// Full working directory, when the row's second line was elided.
    cwd: Option<SharedString>,
    /// Remote host, when the avatar only shows a dot for it.
    host: Option<SharedString>,
}

impl Tty7App {
    pub(crate) fn sidebar_tab_list(
        &self,
        family: gpui::SharedString,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.active;
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let width = self.sidebar_px(window, cx);
        // Blanked here, written again from paint: a row hidden with its
        // collapsed group must leave no rectangle behind for a pane to be
        // dropped between.
        *self.sidebar_slots.borrow_mut() = vec![Bounds::default(); self.tabs.len()];

        // Keep the approved demo's quiet tile blend in the active palette;
        // selection, hover and text retain their existing theme roles.
        let tile_fill = gpui::rgb(crate::ui::presets::mix(
            sf.base,
            crate::ui::presets::by_id(cx, &crate::ui::theme::effective_preset_id(cx)).foreground,
            0.035,
        ));
        let hover = gpui::rgb(sf.hover);
        // The active row's fill: the sidebar's own selected tier. With the
        // section bands flat, the row fill alone carries the selection —
        // the popover tier it used to share with the band sat at ~1%
        // against the rail and vanished inside a band.
        let selected = gpui::rgb(sf.selected);
        let border: gpui::Hsla = cx.theme().border;
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let base_fill = crate::ui::theme::workspace_surface_color(cx);

        let mut list = v_flex()
            .id("tab-sidebar-list")
            .track_scroll(&self.sidebar_scroll)
            .w_full()
            .overflow_y_scroll()
            .px(px(row_metrics::LIST_PAD))
            .pt(px(4.))
            .pb(px(8.))
            .gap(px(ROW_GAP));

        let keys: Rc<Vec<Option<PathBuf>>> = Rc::new(self.sidebar_group_keys(cx));
        let mut sections = sidebar_sections(&keys);
        apply_repo_labels(&mut sections, &cx.global::<Config>().repo_labels);

        // ⌘N runs ActivateTabN, which goes through `activate_visual` — the
        // Nth row as the sidebar lays it out, not the Nth tab in `self.tabs`.
        // The badge has to be read off the same order or it names a chord that
        // opens a different tab, so take it from `visual_tab_order` rather than
        // flattening `sections` a second time here.
        let badge_pos: Vec<usize> = {
            let mut pos = vec![0usize; self.tabs.len()];
            for (n, i) in self.visual_tab_order(cx).into_iter().enumerate() {
                pos[i] = n;
            }
            pos
        };

        // The rows each section lays out, in section order. There is no
        // filter anymore — the demo has no search — so this is the sections'
        // own tab lists, kept shaped the same because the reorder math below
        // reads it.
        let visible_by_section: Vec<Vec<usize>> = sections.iter().map(|s| s.tabs.clone()).collect();

        let pointer = window.mouse_position();
        // The row text is measured against real glyphs before it is elided.
        // Titles and branch chips use the sidebar face at their own size and
        // weight, matching the styles used to paint each label.
        let title_font = gpui::Font {
            family: family.clone(),
            features: Default::default(),
            fallbacks: None,
            weight: FontWeight::MEDIUM,
            style: Default::default(),
        };
        let meta_font = gpui::Font {
            family: family.clone(),
            features: Default::default(),
            fallbacks: None,
            weight: Default::default(),
            style: Default::default(),
        };
        let sidebar_family = family.to_string();
        let rem = crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * scale;
        let row_h = row_metrics::ROW_H.max(0.78125 * rem * 1.25 + 8.);
        // The tabs' own title, the demo's `.tabs-group-label` ("tty7" there):
        // a 22px caption over the rows, first child of the scrolling
        // list so it travels with them the way the demo's does. Group
        // headers below it keep their own labels when grouping is on.
        list = list.child(
            h_flex()
                .id("sidebar-tabs-title")
                .w_full()
                .min_h(px(22.))
                .items_center()
                .px(px(row_metrics::LIST_PAD))
                .text_size(px(0.59375 * rem))
                .text_color(dim)
                .font_family(sidebar_family.clone())
                .child(div().truncate().child("EMMA")),
        );
        let rendered = |ix: &usize| !visible_by_section[*ix].is_empty();
        let repo_slots: Vec<usize> = (0..sections.len())
            .filter(|&ix| sections[ix].key.is_some())
            .filter(rendered)
            .collect();
        let repo_groups = repo_slots.len();
        let group_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
            Rc::new(RefCell::new(vec![Bounds::default(); repo_groups]));
        let group_preview =
            reorder::preview(&self.reorder, &Surface::SidebarGroups, repo_groups, pointer);
        let repo_roots: Vec<PathBuf> = repo_slots
            .iter()
            .filter_map(|&ix| sections[ix].key.clone())
            .collect();
        let slot_display: Vec<usize> = match &group_preview {
            Some(p) => {
                if let (Some(from), Some(to)) = (repo_roots.get(p.from), repo_roots.get(p.target))
                    && let Some(order) = regrouped_order(&keys, from, to)
                {
                    reorder::set_pending(&self.reorder, &Surface::SidebarGroups, order);
                }
                p.order.clone()
            }
            None => (0..repo_groups).collect(),
        };
        let mut blocks: Vec<(Option<usize>, usize)> = slot_display
            .into_iter()
            .map(|slot| (Some(slot), repo_slots[slot]))
            .collect();
        blocks.extend(
            (0..sections.len())
                .filter(|&ix| sections[ix].key.is_none())
                .filter(rendered)
                .map(|ix| (None, ix)),
        );

        for (block_ix, (group_slot, group_ix)) in blocks.into_iter().enumerate() {
            let section = &sections[group_ix];
            let group_key = section.key.clone();
            // Only a named section gets a workspace header — the ungrouped
            // (grouping = None) list stays flat. The same flag gates the
            // branch chip's move to the header and the tree indent.
            let group_has_header = section.name.is_some();
            // Folded shut (only a headered group can be; the flat list has
            // no header to click). While the fold is still moving the rows
            // stay mounted in the animated slot; once it retires they go.
            let is_collapsed = group_has_header && self.sidebar_group_collapsed(&group_key, cx);
            let fold_here = self
                .sidebar_group_fold
                .as_ref()
                .filter(|f| f.key == group_key);
            let group_generation = self
                .sidebar_groups_gen
                .get(&group_key)
                .copied()
                .unwrap_or(0);
            // The branch the header speaks for the group: the active tab's
            // when it lives here (the work being looked at), else the first
            // session's. A session on another branch keeps its own in its
            // hover card — the header names a branch actually checked out
            // here, it does not average over divergent ones.
            let rep_tab = if visible_by_section[group_ix].contains(&active) {
                Some(active)
            } else {
                visible_by_section[group_ix].first().copied()
            };
            let rep_branch: Option<(SharedString, u32, u32)> = rep_tab
                .and_then(|i| self.tabs[i].git_status(Some(window), cx))
                .as_ref()
                .map(|g| (SharedString::from(g.branch.clone()), g.added, g.removed));
            // What the folded header's badge counts: the group's unseen
            // ask/error/done attention, summed across states. An expanded
            // group never draws it — its rows carry their own dots.
            let badge = if group_has_header && is_collapsed {
                group_badge(visible_by_section[group_ix].iter().map(|&i| {
                    (
                        self.tabs[i].agent_attention_unread_status(cx),
                        self.tabs[i].agent_attention_count(cx),
                    )
                }))
            } else {
                None
            };
            let mut rows: Vec<ContextMenu<Stateful<Div>>> = Vec::new();
            let visible = visible_by_section[group_ix].clone();
            let visible_tabs: Vec<usize> = visible.clone();
            let row_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
                Rc::new(RefCell::new(vec![Bounds::default(); visible.len()]));
            let row_preview = reorder::preview(
                &self.reorder,
                &Surface::SidebarRows(group_key.clone().map(GroupKey::Repo)),
                visible.len(),
                pointer,
            );
            for (slot, i) in visible.into_iter().enumerate() {
                let badge_pos = badge_pos[i];
                let tab = &self.tabs[i];
                let tab_id = tab.tree_id.get();
                let is_active = i == active;
                let confirm = self
                    .sidebar_close_confirm
                    .as_ref()
                    .filter(|confirm| confirm.tab == tab_id);
                let is_confirming = confirm.is_some();
                let ssh_dot = self.tab_ssh_dot(tab, cx);
                let agent = tab.agent(cx);
                let attention_status = tab.agent_attention_unread_status(cx);
                let remote = tab
                    .pane
                    .focused_or_first(window, cx)
                    .is_some_and(|leaf| leaf.read(cx).remote_context().is_some());
                // Elision is measured against this budget so the title and
                // the branch chip never wrap or overflow into CSS
                // truncation. Rows sit flush under their band — no inset to
                // hold back, grouped or flat.
                let label_avail = (row_metrics::text_budget(width)
                    - if is_confirming { 30. } else { 0. })
                .max(48.);
                let title_size = 0.78125 * rem;
                let meta_size = 0.625 * rem;
                // The branch chip: secondary text at the row's end,
                // carrying the branch and the diff counts. It is measured
                // before the title so the title elides against exactly the
                // space the chip leaves; the chip itself is capped at 45% of
                // the row so a long branch cannot starve the title.
                let git = tab.git_status(Some(window), cx);
                let mut branch_shown: Option<(SharedString, SharedString, u32, u32)> = None;
                let mut chip: Option<AnyElement> = None;
                let mut chip_w = 0.;
                if !is_confirming && let Some(g) = git.as_ref() {
                    let lead = row_metrics::BRANCH_ICON + row_metrics::BRANCH_GAP;
                    // Branch: keep both ends (`window-…backdrop`) so its
                    // identifying tail survives a narrow sidebar.
                    let branch_cap = (label_avail * 0.45 - lead).max(24.);
                    let shown_branch = elide_keep_edges(
                        &window.text_system(),
                        &meta_font,
                        meta_size,
                        &g.branch,
                        branch_cap,
                    );
                    branch_shown = Some((
                        shown_branch.clone(),
                        SharedString::from(g.branch.clone()),
                        g.added,
                        g.removed,
                    ));
                    // Under a workspace header the branch lives on the header
                    // and the row carries none — but it still rides along in
                    // `branch_shown` for the hover card, which becomes the
                    // only place the row's own branch (and its divergence
                    // from the header's) is spelled out. The flat list keeps
                    // the chip, and with it the budget it reserves.
                    if !group_has_header {
                        chip_w = lead
                            + measure_text(
                                &window.text_system(),
                                &meta_font,
                                meta_size,
                                &shown_branch,
                            );
                        let chip_el = h_flex()
                            .id(("sidebar-branch", i))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(row_metrics::BRANCH_GAP))
                            .text_size(px(meta_size))
                            .text_color(muted)
                            .font_family(sidebar_family.clone())
                            .child(
                                gpui::svg()
                                    .path("icons/git-branch.svg")
                                    .flex_shrink_0()
                                    .size(px(row_metrics::BRANCH_ICON))
                                    .text_color(dim),
                            )
                            .child(div().min_w_0().truncate().child(shown_branch));
                        chip = Some(chip_el.into_any_element());
                    }
                }
                // The title gets whatever the chip left. The gap between
                // them is the row's own `gap_2`.
                let title_avail = (label_avail - chip_w - row_metrics::GAP).max(32.);
                // Title: the demo's one-segment name — a path-titled shell
                // shows its last component (`~/vibe-coding/tty7` → `tty7`),
                // a title that is not a path shows itself. The whole label
                // survives as `full_title`, which the hover card spells out
                // in full; the segment itself is still elided against the
                // row budget, because one long name can overflow a narrow
                // rail all by itself.
                //
                // `full_title` is the unelided string the card can expand
                // back to; `None` means the row is showing a placeholder that
                // no card can improve on.
                let (shown_title, full_title) =
                    if let Some(name) = tab.name.as_ref().filter(|n| !n.trim().is_empty()) {
                        // A renamed tab is elided like anything else — and so
                        // the card has to be able to spell the name back out.
                        let full = SharedString::from(name.trim().to_string());
                        let shown = elide_label(
                            &window.text_system(),
                            &title_font,
                            title_size,
                            &full,
                            title_avail,
                        );
                        (shown, Some(full))
                    } else {
                        let (raw_title, home) = tab.leaf_title_and_home(Some(window), cx);
                        let title = strip_host_prefix(raw_title.trim());
                        let raw = abbreviate_home(title, home.as_deref());
                        if raw.trim().is_empty() {
                            // Nothing to expand: the row is naming an unnamed
                            // shell, not hiding a title behind an ellipsis.
                            let placeholder = SharedString::from(t_fmt(
                                L10nKey::TabUnnamedShell,
                                &[("n", &((i + 1).to_string()))],
                            ));
                            (placeholder, None)
                        } else {
                            let full = SharedString::from(raw.as_ref());
                            let shown = elide_label(
                                &window.text_system(),
                                &title_font,
                                title_size,
                                &last_segment_title(&raw_title),
                                title_avail,
                            );
                            (shown, Some(full))
                        }
                    };
                // The full working directory, for the hover card: the one-line
                // row has no second line to carry it, so the card is the only
                // place it is spelled out. Skipped when the title already *is*
                // the path — a second copy adds noise, not information.
                let cwd_full: Option<SharedString> = tab
                    .pane
                    .focused_or_first(window, cx)
                    .and_then(|leaf| {
                        let leaf = leaf.read(cx);
                        Some((leaf.effective_cwd()?, leaf.display_home(cx)))
                    })
                    .map(|(cwd, home)| {
                        SharedString::from(
                            abbreviate_home(&cwd.display().to_string(), home.as_deref())
                                .into_owned(),
                        )
                    })
                    .filter(|cwd| Some(cwd) != full_title.as_ref());
                let rename_input = self
                    .renaming
                    .as_ref()
                    .filter(|r| r.tab == tab.tree_id.get())
                    .map(|r| r.input.clone());

                let shown = SidebarRowShown {
                    title: full_title.map(|full| (shown_title.clone(), full)),
                    branch: branch_shown.clone(),
                    branch_on_header: group_has_header,
                    cwd: cwd_full.clone(),
                };
                let info = self.sidebar_info(tab, window, cx, &shown);
                // Colors are captured by value so the tooltip builder (which
                // borrows no app state) can style the card on its own.
                let success = cx.theme().success;
                let danger = cx.theme().danger;

                let label_region = match rename_input {
                    Some(input) => div()
                        .id(("sidebar-rename", i))
                        .when(cfg!(test), |field| {
                            field.debug_selector(move || format!("sidebar-rename-{i}"))
                        })
                        .flex_1()
                        .min_w_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // The row switches tabs on the *release* now, so
                        // holding the press back is no longer enough: a click
                        // landing in the field would reach the row behind it
                        // and switch away from the name being typed, taking
                        // the focus with it.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&input).appearance(false).map(|input| {
                            crate::ui::tab_sidebar::sidebar_inline_input(
                                input,
                                family.clone(),
                                title_size,
                                title_size * 1.25,
                                4.,
                            )
                        }))
                        .into_any_element(),
                    None => h_flex()
                        .id(("sidebar-label", i))
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(row_metrics::GAP))
                        .when_some(info, |row, info| {
                            row.tooltip(move |window, cx| {
                                // `Tooltip::element` rebuilds its content on
                                // every hover, so the captured info is cloned
                                // per call instead of being moved out.
                                let info = info.clone();
                                gpui_component::tooltip::Tooltip::element(move |_window, _cx| {
                                    let card = v_flex()
                                        .gap_1()
                                        // The card is the one place that
                                        // promised the whole string, so a long
                                        // path wraps here rather than being
                                        // truncated a second time.
                                        .when_some(info.title.clone(), |c, title| {
                                            c.child(
                                                div()
                                                    .max_w(px(420.))
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(title),
                                            )
                                        })
                                        .when_some(
                                            info.branch.clone(),
                                            |c, (branch, added, removed)| {
                                                let mut line = h_flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(
                                                        gpui::svg()
                                                            .path("icons/git-branch.svg")
                                                            .flex_shrink_0()
                                                            .size(px(11.))
                                                            .text_color(muted),
                                                    )
                                                    .child(div().child(branch));
                                                if added > 0 {
                                                    line = line.child(
                                                        div()
                                                            .text_color(success)
                                                            .child(format!("+{added}")),
                                                    );
                                                }
                                                if removed > 0 {
                                                    line = line.child(
                                                        div()
                                                            .text_color(danger)
                                                            .child(format!("−{removed}")),
                                                    );
                                                }
                                                c.child(line)
                                            },
                                        )
                                        .when_some(info.cwd.clone(), |c, cwd| {
                                            c.child(
                                                div()
                                                    .max_w(px(420.))
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(cwd),
                                            )
                                        })
                                        .when_some(info.host.clone(), |c, host| {
                                            c.child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(
                                                        gpui::svg()
                                                            .path("icons/machine-remote.svg")
                                                            .flex_shrink_0()
                                                            .size(px(11.))
                                                            .text_color(muted),
                                                    )
                                                    .child(div().truncate().child(host)),
                                            )
                                        });
                                    card
                                })
                                .build(window, cx)
                            })
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(title_size))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(text)
                                .child(shown_title),
                        )
                        .when_some(chip, |row, chip| row.child(chip))
                        .into_any_element(),
                };

                let row = h_flex()
                    .id(("tab-row", i))
                    .when(cfg!(test), |row| {
                        row.debug_selector(move || format!("sidebar-row-{i}").into())
                    })
                    .group(SharedString::from(format!("tab-row-{i}")))
                    .cursor_pointer()
                    .on_drag(DragTab, {
                        let state = self.reorder.clone();
                        let slots = row_slots.clone();
                        let group_key = group_key.clone();
                        let id = tab.tree_id.get();
                        move |_drag, grab, _window, cx| {
                            cx.stop_propagation();
                            *state.borrow_mut() = Some(
                                Reorder::new(
                                    Surface::SidebarRows(group_key.clone().map(GroupKey::Repo)),
                                    slot,
                                    slots.borrow().clone(),
                                    Axis::Vertical,
                                    px(ROW_GAP),
                                    grab,
                                )
                                .of_tab(id),
                            );
                            cx.new(|_| DragTab)
                        }
                    })
                    .w_full()
                    .min_h(px(row_h))
                    .py(px(4.))
                    .px(px(row_metrics::ROW_PAD))
                    .items_center()
                    .gap(px(row_metrics::GAP))
                    .rounded(px(6.))
                    // The active treatment: the sidebar's selected tier,
                    // never an accent tint. The bands carry no fill of their
                    // own anymore, so the row fill alone has to say which
                    // session is on screen — the popover tier it used to
                    // wear was ~1% against the rail. The status dot still
                    // carries the live signal; a tinted row under it made
                    // the whole row read as breathing.
                    .when(is_active, |s| s.bg(selected))
                    .when(!is_active, |s| s.hover(|s| s.bg(hover)))
                    .when(row_preview.as_ref().is_some_and(|p| p.from == slot), |s| {
                        s.opacity(0.75)
                    })
                    .when(
                        attention_status == Some(crate::core::cli_agent::AgentStatus::Waiting),
                        |row| {
                            row.child(
                                div()
                                    .id(("sidebar-ask-glow", i))
                                    .when(cfg!(test), |hint| {
                                        hint.debug_selector(move || {
                                            format!("sidebar-waiting-{i}").into()
                                        })
                                    })
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(6.))
                                    // Unread waiting attention only. Activation
                                    // clears the read mark, not the agent state.
                                    .bg(cx.theme().warning.opacity(0.1)),
                            )
                        },
                    )
                    .child(
                        canvas(
                            {
                                let slots = row_slots.clone();
                                // The row by tab as well as by slot: reordering
                                // reads the slots of one group, a pane dropped
                                // on the sidebar reads every row there is.
                                let by_tab = self.sidebar_slots.clone();
                                move |bounds, _window, _cx| {
                                    if let Some(s) = slots.borrow_mut().get_mut(slot) {
                                        *s = bounds;
                                    }
                                    if let Some(s) = by_tab.borrow_mut().get_mut(i) {
                                        *s = bounds;
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    // Switched on the release, not the press: a press that turns
                    // into a drag is the tab being picked up, and a tab on its
                    // way into another tab's layout must not put itself on
                    // screen on the way there.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.activate(i, window, cx);
                    }))
                    // The avatar keeps only the SSH connection marker;
                    // session status shares the trailing close-button slot.
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .size(px(row_metrics::BOX))
                            .child(
                                div()
                                    .id(("sidebar-icon", i))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(row_metrics::BOX))
                                    .border_1()
                                    .border_color(if agent.is_none() && !remote {
                                        muted.opacity(0.4)
                                    } else if is_active {
                                        border.opacity(0.5)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .rounded_full()
                                    .when(agent.is_some() || remote, |tile| tile.bg(tile_fill))
                                    .when_some(agent, |tile, agent| {
                                        // The brand mark, matched to the theme the
                                        // way the model bar and the provider
                                        // settings match it: mono brands tint
                                        // black on a light theme, colour brands keep
                                        // their vendor fill. A fixed white mask was
                                        // a dark-theme assumption — on a light
                                        // `raised` tile the glyph vanished.
                                        let mark = agent
                                            .brand_key()
                                            .and_then(|key| {
                                                crate::ui::sidebar_brand::provider_brand_mark(
                                                    key,
                                                    row_metrics::GLYPH,
                                                    crate::ui::theme::theme_dark(cx),
                                                )
                                            })
                                            .unwrap_or_else(|| {
                                                gpui::svg()
                                                    .path(agent.icon_path())
                                                    .size(px(row_metrics::GLYPH))
                                                    .text_color(muted)
                                                    .into_any_element()
                                            });
                                        tile.child(mark)
                                    })
                                    .when(agent.is_none(), |tile| {
                                        if remote {
                                            tile.child(
                                                gpui::svg()
                                                    .path("icons/machine-remote.svg")
                                                    .size(px(row_metrics::GLYPH))
                                                    .text_color(muted),
                                            )
                                        } else {
                                            tile.child(
                                                div()
                                                    .font_family(sidebar_family.clone())
                                                    .text_size(px(12.))
                                                    .text_color(muted)
                                                    .child(">_"),
                                            )
                                        }
                                    }),
                            )
                            .when_some(ssh_dot, |wrap, rgb| {
                                wrap.child(
                                    div()
                                        .absolute()
                                        // Keep the SSH marker on the avatar's
                                        // bottom-left corner, as in the demo.
                                        .left(px(-3.))
                                        .bottom(px(-3.))
                                        .size(px(7.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(base_fill)
                                        .bg(gpui::rgb(rgb)),
                                )
                            })
                            .into_any_element(),
                    )
                    .child(label_region)
                    .child(self.sidebar_row_trailing(i, badge_pos, is_active, confirm, cx));

                let menu_app = cx.entity().downgrade();
                rows.push(row.context_menu(move |menu, window, cx| {
                    Tty7App::tab_context_menu(menu, i, true, &menu_app, window, cx)
                }));
            }

            if rows.is_empty() {
                continue;
            }

            let row_display: Vec<usize> = match &row_preview {
                Some(p) => {
                    if let Some(order) =
                        reordered_rows(&keys, &group_key, &visible_tabs, p.from, p.target)
                    {
                        reorder::set_pending(
                            &self.reorder,
                            &Surface::SidebarRows(group_key.clone().map(GroupKey::Repo)),
                            order,
                        );
                    }
                    p.order.clone()
                }
                None => (0..rows.len()).collect(),
            };
            let mut rows: Vec<Option<ContextMenu<Stateful<Div>>>> =
                rows.into_iter().map(Some).collect();
            let mut rows: Vec<AnyElement> = row_display
                .into_iter()
                .map(|slot| match &row_preview {
                    Some(p) if p.from == slot => deferred(
                        rows[slot]
                            .take()
                            .expect("each slot emitted once")
                            .relative()
                            .top(p.held),
                    )
                    .into_any_element(),
                    Some(p) => {
                        let offset = p.offsets[slot].as_f32();
                        rows[slot]
                            .take()
                            .expect("each slot emitted once")
                            .with_animation(
                                (
                                    SharedString::from(format!("row-slide-{}", p.generation)),
                                    slot,
                                ),
                                Animation::new(std::time::Duration::from_millis(REORDER_SLIDE_MS))
                                    .with_easing(ease_out_quint()),
                                move |el, delta| el.top(px(offset * (1. - delta))),
                            )
                            .into_any_element()
                    }
                    None => rows[slot]
                        .take()
                        .expect("each slot emitted once")
                        .into_any_element(),
                })
                .collect();
            // A just-closed row leaves a collapsing slot at its old
            // position: the rows below ride up as it shrinks (the flex
            // re-layout carries them every frame) instead of jumping.
            // Skipped while a row drag is mid-flight — the drag owns the
            // list's geometry — and matched by group so another group's
            // close never lands in this one.
            if row_preview.is_none()
                && let Some(slide) = self
                    .sidebar_close_slide
                    .as_ref()
                    .filter(|slide| slide.group == group_key && slide.at <= rows.len())
            {
                let extent = slide.extent;
                rows.insert(
                    slide.at,
                    div()
                        .w_full()
                        .mt(px(-ROW_GAP))
                        .with_animation(
                            ("sidebar-close-slide", slide.generation as usize),
                            Animation::new(std::time::Duration::from_millis(
                                crate::ui::tab_strip::TRANSITION_MS,
                            ))
                            .with_easing(ease_out_quint()),
                            move |el, delta| el.h(px(extent * (1. - delta))),
                        )
                        .into_any_element(),
                );
            }
            // The header's own inline states, mirroring the rows': a rename
            // box in place of the name, a close question in place of the
            // fold affordance — both keyed by the group's root path, which
            // survives reordering and unrelated closure.
            let group_rename = self
                .sidebar_group_rename
                .as_ref()
                .filter(|r| Some(&r.key) == group_key.as_ref())
                .map(|r| r.input.clone());
            let group_confirm = self
                .sidebar_group_close_confirm
                .as_ref()
                .filter(|c| c.key == group_key);
            let header = section.name.clone().map(|name| {
                // The workspace band: a section header that paints the
                // same hover box a row does — same inset, same rounding —
                // and nothing more. The name speaks the row titles' own
                // typography, so the band reads as one of its items;
                // position and the fold affordance carry the hierarchy.
                // The fill this band used to wear full-bleed was the same
                // token the active row paints with, so it swallowed the
                // selection. The name leads at the band's own padding;
                // the fold affordance trails in the 8px slot the row dots
                // centre in, and the one-shot attention badge replaces it
                // there while any of the group's attention is unseen.
                // Click folds the sessions away, drag reorders the group.
                let name_size = 0.78125 * rem;
                let meta_size = 0.625 * rem;
                // The header's branch, elided against its share of the rail
                // so it can never push the name into wrapping. The budget
                // holds back the branch glyph the same way the row chips'
                // does, and the text is capped to the same figure — a chip
                // wider than its measurement falls back to CSS truncation.
                // The full branch and the diff counts ride along in the
                // chip's tooltip — the counts moved off the rows with the
                // branch.
                let lead = row_metrics::BRANCH_ICON + row_metrics::BRANCH_GAP;
                let branch_text_cap = (((width - 33.) * 0.4) - lead).max(24.);
                let branch_el = rep_branch.as_ref().map(|(branch, _, _)| {
                    elide_keep_edges(
                        &window.text_system(),
                        &meta_font,
                        meta_size,
                        branch,
                        branch_text_cap,
                    )
                });
                let branch_chip: Option<AnyElement> = match (rep_branch.as_ref(), branch_el) {
                    (Some((full, added, removed)), Some(shown)) => {
                        let tip = (shown != *full || *added > 0 || *removed > 0).then(|| {
                            let mut tip = full.to_string();
                            if *added > 0 {
                                tip.push_str(&format!("  +{added}"));
                            }
                            if *removed > 0 {
                                tip.push_str(&format!("  −{removed}"));
                            }
                            SharedString::from(tip)
                        });
                        let chip = h_flex()
                            .id(("sidebar-ws-branch", group_ix))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(row_metrics::BRANCH_GAP))
                            .text_size(px(meta_size))
                            .text_color(dim)
                            .font_family(sidebar_family.clone())
                            .child(
                                gpui::svg()
                                    .path("icons/git-branch.svg")
                                    .flex_shrink_0()
                                    .size(px(row_metrics::BRANCH_ICON))
                                    .text_color(dim),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w(px(branch_text_cap))
                                    .truncate()
                                    .child(shown),
                            )
                            .when_some(tip, |chip, tip| {
                                chip.tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tip.clone())
                                        .build(window, cx)
                                })
                            });
                        Some(chip.into_any_element())
                    }
                    _ => None,
                };
                // A close question claims the trailing slot, and the
                // branch chip gives way the way a row's does — the name
                // keeps its room against the ✓/✗ pair.
                let branch_chip = if group_confirm.is_some() {
                    None
                } else {
                    branch_chip
                };
                // The chevron: points right when folded, down when open, and
                // turns through the fold rather than swapping glyphs — the
                // same motion the RECENT caption's chevron makes, including
                // its once-per-identity mount play. Animated from the
                // group's own generation, so one group's toggle never
                // replays another's turn.
                let chevron = Icon::new(IconName::ChevronRight)
                    .size(px(12.))
                    .text_color(dim)
                    .with_animation(
                        // The id carries the group's own identity as well as
                        // its generation: two groups that have each toggled
                        // once share a generation number, and an animation
                        // id without the group in it would make their
                        // chevrons one entry in the window's animation
                        // table — the per-element discriminator is the
                        // convention every multi-instance animation here
                        // follows (rows, slots, providers).
                        (
                            SharedString::from(format!("sidebar-group-chevron-{group_ix}")),
                            group_generation as usize,
                        ),
                        Animation::new(std::time::Duration::from_millis(
                            crate::ui::tab_strip::TRANSITION_MS,
                        ))
                        .with_easing(ease_out_quint()),
                        move |icon, delta| {
                            let turn = if is_collapsed { 1. - delta } else { delta };
                            icon.rotate(radians(std::f32::consts::FRAC_PI_2 * turn))
                        },
                    );
                // The one-shot attention badge replaces the fold chevron
                // while it lasts: an enlarged counted disc in the worst
                // unseen state's colour, the number spanning every
                // attention state in the group. Running and idle never
                // appear here — without unseen attention the slot keeps
                // its chevron.
                let badge_el = badge.map(|b| {
                    use crate::core::cli_agent::AgentStatus::{
                        Done, Error, Idle, Waiting, Working,
                    };
                    let color = match b.status {
                        Waiting => cx.theme().warning,
                        Error => cx.theme().danger,
                        Done => cx.theme().success,
                        // `group_badge` only ranks the three attention
                        // states; working and idle never reach the badge.
                        Working | Idle => {
                            unreachable!("group_badge ranks attention only")
                        }
                    };
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .when(cfg!(test), |badge| {
                            badge.debug_selector(move || {
                                format!("sidebar-group-count-{group_ix}").into()
                            })
                        })
                        .size(px((crate::ui::presets::SIDEBAR_BADGE_GEOMETRY.count
                            * scale)
                            .max(12.)))
                        .text_size(px(9. * scale))
                        .font_weight(FontWeight::BOLD)
                        .text_color(gpui::white())
                        .bg(color)
                        .child(b.count.min(9).to_string())
                        .into_any_element()
                });
                // Keep the heavyweight button elements out of the list's
                // already-deep header builder on Windows' 1MB GUI stack.
                let confirm_tail = group_confirm
                    .map(|confirm| self.sidebar_group_confirm_tail(group_ix, confirm, cx));
                let band = h_flex()
                    .id(("sidebar-group", group_ix))
                    .when(cfg!(test), |band| {
                        band.debug_selector(move || format!("sidebar-group-{group_ix}").into())
                    })
                    .min_h(px(38.))
                    .items_center()
                    .gap(px(7.))
                    // The same box a row paints its hover in: the list's
                    // own padding provides the inset, the row pad lines the
                    // fold slot and the trailing slot up with the rows'
                    // own columns, and the hover fill rounds like a row's.
                    // The band used to go full bleed edge to edge — its
                    // highlight now matches the rows' exactly.
                    .w_full()
                    .pl(px(row_metrics::ROW_PAD))
                    .pr(px(row_metrics::ROW_PAD))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hover))
                    .when_some(group_slot, |header, slot| {
                        crate::ui::reorder::cursor_grab(header).on_drag(DragGroup, {
                            let state = self.reorder.clone();
                            let slots = group_slots.clone();
                            move |_drag, grab, _window, cx| {
                                cx.stop_propagation();
                                *state.borrow_mut() = Some(Reorder::new(
                                    Surface::SidebarGroups,
                                    slot,
                                    slots.borrow().clone(),
                                    Axis::Vertical,
                                    px(ROW_GAP),
                                    grab,
                                ));
                                cx.new(|_| DragGroup)
                            }
                        })
                    })
                    // The header is the fold control too. The drag still
                    // works — a press that becomes a drag is the group being
                    // picked up, a release without one is the fold, the same
                    // split the tab rows make between reordering and
                    // activating.
                    .on_click(cx.listener({
                        let key = group_key.clone();
                        move |this, _, _window, cx| {
                            cx.stop_propagation();
                            // While the band carries a close question, a
                            // click answers "keep" rather than folding:
                            // the release is aimed at the question the
                            // band is wearing.
                            if this
                                .sidebar_group_close_confirm
                                .as_ref()
                                .is_some_and(|confirm| confirm.key == key)
                            {
                                this.cancel_sidebar_group_close(key.as_deref(), cx);
                                return;
                            }
                            this.toggle_sidebar_group(key.clone(), cx);
                        }
                    }))
                    .child(match group_rename {
                        // The same in-place box the rows and the workspace
                        // picker open: a press inside is typing, not
                        // folding, so it stops the band's own click.
                        Some(input) => div()
                            .id(("sidebar-group-rename", group_ix))
                            .when(cfg!(test), |field| {
                                field.debug_selector(move || {
                                    format!("sidebar-group-rename-{group_ix}")
                                })
                            })
                            .flex_1()
                            .min_w_0()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(Input::new(&input).appearance(false).map(|input| {
                                crate::ui::tab_sidebar::sidebar_inline_input(
                                    input,
                                    family.clone(),
                                    name_size,
                                    name_size * 1.25,
                                    4.,
                                )
                            }))
                            .into_any_element(),
                        None => div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(name_size))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text)
                            .child(name)
                            .into_any_element(),
                    })
                    .when_some(branch_chip, |header, chip| header.child(chip))
                    .child(match confirm_tail {
                        Some(tail) => tail,
                        None => crate::ui::tab_strip::trailing_slot()
                            .mr(px(4.))
                            .relative()
                            .child(
                                // The close zone: the 24×24 hover group the
                                // crossfade below keys off, centred on the
                                // slot. Scoping the swap to the pointer
                                // actually being over the ✕'s hit area —
                                // rather than anywhere on the band — keeps
                                // an aimed fold click from finding a close
                                // button under it; what is visible is
                                // exactly what is clickable.
                                div()
                                    .absolute()
                                    .left(px(-8.))
                                    .top(px(-8.))
                                    .size(px(crate::ui::tab_strip::MIN_TARGET))
                                    .flex()
                                    .justify_center()
                                    .items_center()
                                    .group(SharedString::from(format!(
                                        "sidebar-group-close-{group_ix}"
                                    )))
                                    .child(
                                        // The fold affordance lives in the
                                        // slot the row dots centre in; the
                                        // one-shot attention badge replaces
                                        // it while any of the group's
                                        // ask/error/done attention is
                                        // unseen. The pointer reaching this
                                        // zone swaps either for the group's
                                        // close — the same crossfade in
                                        // place every row slot makes between
                                        // dot and close.
                                        div()
                                            .id(("sidebar-group-tail", group_ix))
                                            .opacity(1.)
                                            .group_hover(
                                                SharedString::from(format!(
                                                    "sidebar-group-close-{group_ix}"
                                                )),
                                                |s| s.opacity(0.),
                                            )
                                            .when_some(badge_el, |tail, badge| tail.child(badge))
                                            .when(badge.is_none(), |tail| tail.child(chevron)),
                                    )
                                    .child(
                                        crate::ui::tab_strip::hit_target(
                                            Button::new(("sidebar-group-close", group_ix))
                                                .icon(Icon::new(IconName::Close).size(px(12.)))
                                                .ghost()
                                                .xsmall(),
                                        )
                                        // Fills the close zone: the zone's
                                        // own box is this 24px target, centred
                                        // on the slot the way the row's close
                                        // is (−8 insets put its middle where
                                        // the badge's is).
                                        .absolute()
                                        .left(px(0.))
                                        .top(px(0.))
                                        .opacity(0.)
                                        .group_hover(
                                            SharedString::from(format!(
                                                "sidebar-group-close-{group_ix}"
                                            )),
                                            |s| s.opacity(1.),
                                        )
                                        .tooltip(t(L10nKey::TabContextCloseGroup))
                                        // The band behind it folds on release too:
                                        // without this the same click closes the
                                        // group and then folds what is left.
                                        .on_click(
                                            cx.listener({
                                                let key = group_key.clone();
                                                let group_tabs =
                                                    visible_by_section[group_ix].clone();
                                                move |this, _, _window, cx| {
                                                    cx.stop_propagation();
                                                    this.ask_before_closing_group(
                                                        key.clone(),
                                                        &group_tabs,
                                                        cx,
                                                    );
                                                }
                                            }),
                                        ),
                                    ),
                            )
                            .into_any_element(),
                    });
                match group_key.clone() {
                    // The repo menu rides the band the way the rows' menus
                    // ride them: right-click builds it from the group's key
                    // and its current members. Scratch (no key) stays
                    // menuless — its header folds, but there is no repo to
                    // act on.
                    Some(key) => {
                        let app = cx.entity().downgrade();
                        let tabs = visible_by_section[group_ix].clone();
                        band.context_menu(move |menu, window, cx| {
                            Tty7App::repo_context_menu(menu, &key, &tabs, &app, window, cx)
                        })
                        .into_any_element()
                    }
                    None => band.into_any_element(),
                }
            });

            // The sessions under the band: flush with it — proximity to
            // the header is the hierarchy, no inset and no tree guide. The
            // rows' circular tiles carry the grouping alone. A group folded
            // shut keeps its rows mounted only while the fold is still
            // moving — riding a slot that shrinks under the header, or
            // grows on the way back out — and renders nothing once the
            // motion retires.
            let rows_mounted = !is_collapsed || fold_here.is_some();
            let sessions: AnyElement = if !rows_mounted {
                div().into_any_element()
            } else {
                let extent = rows.len() as f32 * row_h;
                let container = v_flex().relative().gap(px(ROW_GAP)).w_full().children(rows);
                match fold_here {
                    Some(f) => {
                        let collapsing = f.collapsing;
                        container
                            .overflow_hidden()
                            .with_animation(
                                // Group identity in the id as well as its
                                // generation: generations are per group, so
                                // without the group a later fold of a
                                // different group would mount under an id
                                // whose animation entry already completed —
                                // the same trick the chevron above needs.
                                (
                                    SharedString::from(format!("sidebar-group-fold-{group_ix}")),
                                    f.generation as usize,
                                ),
                                Animation::new(std::time::Duration::from_millis(
                                    crate::ui::tab_strip::TRANSITION_MS,
                                ))
                                .with_easing(ease_out_quint()),
                                move |el, delta| {
                                    let reach = if collapsing { 1. - delta } else { delta };
                                    el.h(px(extent * reach))
                                },
                            )
                            .into_any_element()
                    }
                    None => container.into_any_element(),
                }
            };
            let block = v_flex()
                .w_full()
                .gap(px(ROW_GAP))
                // The gap that separates groups: no rule, no fill — the
                // header's caption typography is the boundary, and this
                // gap is all the separation it gets. The first block rides
                // under the EMMA caption with no gap.
                .when(block_ix > 0, |b| b.mt(px(GROUP_GAP)))
                .when(
                    group_preview
                        .as_ref()
                        .is_some_and(|p| Some(p.from) == group_slot),
                    |b| b.opacity(0.75),
                )
                .children(header)
                .child(sessions)
                .when_some(group_slot, |block, slot| {
                    block.child(
                        canvas(
                            {
                                let slots = group_slots.clone();
                                move |bounds, _window, _cx| {
                                    if let Some(s) = slots.borrow_mut().get_mut(slot) {
                                        *s = bounds;
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                });

            list = list.child(match (&group_preview, group_slot) {
                (Some(p), Some(slot)) if p.from == slot => {
                    deferred(block.relative().top(p.held)).into_any_element()
                }
                (Some(p), Some(slot)) => {
                    let offset = p.offsets[slot].as_f32();
                    block
                        .with_animation(
                            (
                                SharedString::from(format!("group-slide-{}", p.generation)),
                                slot,
                            ),
                            Animation::new(std::time::Duration::from_millis(REORDER_SLIDE_MS))
                                .with_easing(ease_out_quint()),
                            move |el, delta| el.top(px(offset * (1. - delta))),
                        )
                        .into_any_element()
                }
                _ => block.into_any_element(),
            });
        }

        // Keep the same scroll container across Recent toggles. Its flex
        // sibling takes the remaining room when Recent folds to its caption.
        crate::ui::scrollbar::with_vertical_scrollbar(
            "tab-sidebar-scrollbar",
            list.h_full(),
            &self.sidebar_scroll,
        )
    }

    fn sidebar_group_confirm_tail(
        &self,
        group_ix: usize,
        confirm: &crate::ui::app::SidebarGroupCloseConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = confirm.key.clone();
        // The ✕'s hit zone overhangs the row's right padding to reach the
        // band edge; the confirm pair rides out to that same edge, so the
        // cancel ✗ lands where the ✕ was and the red ✓ extends left — the
        // demo's `.confirm { right: 0 }`, instead of a pair that jumps 8px
        // inboard the moment it appears.
        h_flex()
            .when(cfg!(test), |tail| {
                tail.debug_selector(move || format!("sidebar-group-confirm-{group_ix}").into())
            })
            .flex_shrink_0()
            .items_center()
            .mr(px(-row_metrics::ROW_PAD + 4.))
            .gap(px(2.))
            .child(self.sidebar_group_confirm_button(
                group_ix,
                key.clone(),
                confirm.hint.clone(),
                cx,
            ))
            .child(self.sidebar_group_cancel_button(group_ix, key, cx))
            .into_any_element()
    }

    fn sidebar_group_confirm_button(
        &self,
        group_ix: usize,
        key: Option<std::path::PathBuf>,
        hint: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let danger = cx.theme().danger;
        let variant = ButtonCustomVariant::new(cx)
            .color(cx.theme().transparent)
            .foreground(danger)
            .hover(danger.opacity(0.14))
            .active(danger.opacity(0.2));
        crate::ui::tab_strip::hit_target(
            Button::new(("sidebar-group-close-confirm", group_ix))
                .icon(Icon::new(IconName::Check).size(px(12.)))
                .custom(variant)
                .xsmall(),
        )
        .tooltip(hint)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.confirm_sidebar_group_close(key.as_deref(), window, cx);
        }))
        .into_any_element()
    }

    fn sidebar_group_cancel_button(
        &self,
        group_ix: usize,
        key: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::ui::tab_strip::hit_target(
            Button::new(("sidebar-group-close-cancel", group_ix))
                .icon(Icon::new(IconName::Close).size(px(12.)))
                .ghost()
                .xsmall(),
        )
        .tooltip(t(L10nKey::Keep))
        .on_click(cx.listener(move |this, _, _window, cx| {
            cx.stop_propagation();
            this.cancel_sidebar_group_close(key.as_deref(), cx);
        }))
        .into_any_element()
    }

    fn sidebar_row_trailing(
        &self,
        index: usize,
        badge_pos: usize,
        is_active: bool,
        confirm: Option<&crate::ui::app::SidebarCloseConfirm>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.mod_hint_badges && badge_pos < 9 && confirm.is_none() {
            return crate::ui::tab_strip::trailing_slot()
                .mr(px(4.))
                .text_size(px(11. * self.sidebar_font_size(cx)
                    / crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_active {
                    cx.theme().sidebar_foreground
                } else {
                    cx.theme().muted_foreground
                })
                .child(tab_badge_label(badge_pos))
                .into_any_element();
        }
        match confirm {
            Some(confirm) => self.sidebar_row_confirm(index, confirm, cx),
            None => self.sidebar_row_close_slot(index, is_active, cx),
        }
    }

    /// Status and close share one centre. Only the trailing target's hover
    /// replaces a live badge; hovering the row leaves its status visible.
    fn sidebar_row_close_slot(
        &self,
        index: usize,
        is_active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &self.tabs[index];
        let attention = tab.agent_attention_count(cx);
        let live = tab.agent_session_started(cx);
        let has_status = live || attention > 0;
        let status = tab
            .agent_attention_unread_status(cx)
            .or(tab.agent_status(cx));
        let group = SharedString::from(format!("sidebar-tail-{index}"));
        let badge = self.sidebar_row_status_dot(status, live, attention, index, is_active, cx);
        crate::ui::tab_strip::trailing_slot()
            .id(("sidebar-tail", index))
            .when(cfg!(test), |slot| {
                slot.debug_selector(move || format!("sidebar-tail-{index}").into())
            })
            .group(group.clone())
            .mr(px(4.))
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .group_hover(group.clone(), |s| s.opacity(0.))
                    .child(badge),
            )
            .child(self.sidebar_row_close_button(index, group, has_status, cx))
            .into_any_element()
    }

    /// Approved sidebar badge: 8px plain dot with background isolation, or a
    /// 12px unread count with no outer ring. Idle is hollow; Working has only
    /// two brightness levels. Reading clears attention, not the live state.
    ///
    /// `live` gates the dot on the tab's agent having reported a session: a
    /// plain shell, or pi still sitting at its welcome screen, shows no dot —
    /// the muted placeholder read as "live" when nothing was. An unread
    /// attention count still shows its disc either way; a count only exists
    /// once a session does.
    fn sidebar_row_status_dot(
        &self,
        status: Option<crate::core::cli_agent::AgentStatus>,
        live: bool,
        attention: usize,
        index: usize,
        is_active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::core::cli_agent::AgentStatus;
        if attention == 0 && !live {
            return div().into_any_element();
        }
        let status = status.unwrap_or(AgentStatus::Idle);
        let fill = if status == AgentStatus::Working {
            let alpha = if crate::ui::tab_strip::badge_motion_enabled() {
                crate::ui::presets::sidebar_badge_alpha(self.sidebar_badge_phase.get())
            } else {
                1.
            };
            gpui::Hsla::from(gpui::rgb(crate::ui::presets::BADGE_WORKING)).opacity(alpha)
        } else {
            crate::ui::presets::badge_fill(
                status,
                0.,
                cx.theme().muted_foreground,
                *cx.global::<crate::ui::presets::ActiveFills>(),
            )
        };
        let g = crate::ui::presets::SIDEBAR_BADGE_GEOMETRY;
        if attention > 0 {
            let scale = self.sidebar_font_size(cx) / crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT;
            div()
                .when(cfg!(test), |badge| {
                    badge.debug_selector(move || format!("sidebar-count-{index}").into())
                })
                .absolute()
                .right(px(-g.count_overhang))
                .bottom(px(-g.count_overhang))
                .size(px((g.count * scale).max(12.)))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9. * scale))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::white())
                .rounded_full()
                .bg(crate::ui::presets::badge_done())
                .child(attention.min(9).to_string())
                .into_any_element()
        } else {
            // Same-background isolation belongs to the plain dot only. The
            // counted disc above deliberately has no ring, border or shadow.
            let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
            let base = crate::ui::theme::workspace_surface_color(cx);
            let row_bg = if is_active {
                gpui::rgb(sf.selected).into()
            } else {
                base
            };
            let ring = crate::ui::presets::SIDEBAR_BADGE_RING;
            let group = SharedString::from(format!("tab-row-{index}"));
            let dot = div()
                .when(cfg!(test), |dot| {
                    dot.debug_selector(move || format!("sidebar-dot-{index}").into())
                })
                .absolute()
                .top(px(ring))
                .left(px(ring))
                .size(px(g.dot))
                .rounded_full()
                .when(status == AgentStatus::Idle, |d| {
                    d.border(px(ring)).border_color(fill)
                })
                .when(status != AgentStatus::Idle, |d| d.bg(fill.opacity(1.)));
            div()
                .absolute()
                .right(px(-g.dot_overhang - ring))
                .bottom(px(-g.dot_overhang - ring))
                .size(px(g.dot + 2. * ring))
                .rounded_full()
                .bg(row_bg)
                .opacity(fill.a)
                .when(!is_active, |d| {
                    d.group_hover(group, |s| s.bg(gpui::rgb(sf.hover)))
                })
                .child(dot)
                .into_any_element()
        }
    }

    fn sidebar_row_confirm(
        &self,
        index: usize,
        confirm: &crate::ui::app::SidebarCloseConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_id = confirm.tab;
        // Same right edge as the ✕'s hit zone: the cancel ✗ replaces the
        // ✕ in place, the red ✓ to its left.
        h_flex()
            .flex_shrink_0()
            .items_center()
            .mr(px(-row_metrics::ROW_PAD + 4.))
            .gap(px(2.))
            .child(self.sidebar_confirm_close_button(index, tab_id, confirm.hint.clone(), cx))
            .child(self.sidebar_cancel_close_button(index, tab_id, cx))
            .into_any_element()
    }

    fn sidebar_confirm_close_button(
        &self,
        index: usize,
        tab_id: tty7_core::core::machine::TabId,
        hint: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let danger = cx.theme().danger;
        let variant = ButtonCustomVariant::new(cx)
            .color(cx.theme().transparent)
            .foreground(danger)
            .hover(danger.opacity(0.14))
            .active(danger.opacity(0.2));
        crate::ui::tab_strip::hit_target(
            Button::new(("sidebar-close-confirm", index))
                .icon(Icon::new(IconName::Check).size(px(12.)))
                .custom(variant)
                .xsmall(),
        )
        .tooltip(hint)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.confirm_sidebar_tab_close(tab_id, window, cx);
        }))
        .into_any_element()
    }

    fn sidebar_cancel_close_button(
        &self,
        index: usize,
        tab_id: tty7_core::core::machine::TabId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::ui::tab_strip::hit_target(
            Button::new(("sidebar-close-cancel", index))
                .icon(Icon::new(IconName::Close).size(px(12.)))
                .ghost()
                .xsmall(),
        )
        .tooltip(t(L10nKey::Keep))
        .on_click(cx.listener(move |this, _, _window, cx| {
            cx.stop_propagation();
            this.cancel_sidebar_tab_close(tab_id, cx);
        }))
        .into_any_element()
    }

    fn sidebar_row_close_button(
        &self,
        index: usize,
        group: SharedString,
        has_status: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let variant = ButtonCustomVariant::new(cx)
            .color(cx.theme().transparent)
            .foreground(cx.theme().muted_foreground)
            .hover(cx.theme().transparent)
            .active(cx.theme().transparent);
        Button::new(("sidebar-close", index))
            // Button::icon applies its own size ladder (xsmall = 12px).
            // A plain child preserves the demo's explicit 8px SVG bounds.
            .child(
                gpui::svg()
                    .path(IconName::Close.path())
                    .size(px(8.))
                    .flex_shrink_0()
                    .when(cfg!(test), |icon| {
                        icon.debug_selector(move || format!("sidebar-close-icon-{index}").into())
                    }),
            )
            .custom(variant)
            .xsmall()
            .p_0()
            .w(px(8.))
            .h(px(8.))
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .opacity(0.)
            .group_hover(
                if has_status {
                    group
                } else {
                    SharedString::from(format!("tab-row-{index}"))
                },
                |button| button.opacity(1.),
            )
            .tooltip(t(L10nKey::TabContextCloseTab))
            .on_click(cx.listener(move |this, _, _window, cx| {
                cx.stop_propagation();
                this.ask_before_closing_sidebar_tab(index, cx);
            }))
            .into_any_element()
    }

    /// What the sidebar row hid: the full title, the full branch and diff
    /// counts, the working directory, and the remote host the avatar only
    /// dots. `None` when the row showed everything — a card would add noise,
    /// not information. The host is included even for an untruncated row,
    /// because the title strips the `user@host:` prefix the box glyph cannot
    /// spell out.
    ///
    /// Every line is decided by comparing what the row rendered against the
    /// string it was elided from. Both come from the row itself: deriving
    /// them here a second time is how a renamed tab ended up with a name the
    /// row shortened and the card refused to expand.
    fn sidebar_info(
        &self,
        tab: &crate::ui::app::Tab,
        window: &mut Window,
        cx: &gpui::App,
        shown: &SidebarRowShown,
    ) -> Option<SidebarInfo> {
        let elided = |pair: &Option<(SharedString, SharedString)>| {
            pair.as_ref()
                .filter(|(shown, full)| shown != full)
                .map(|(_, full)| full.clone())
        };
        let mut info = SidebarInfo {
            title: elided(&shown.title),
            branch: shown
                .branch
                .as_ref()
                .filter(|(shown_branch, full, _, _)| shown.branch_on_header || shown_branch != full)
                .map(|(_, full, added, removed)| (full.clone(), *added, *removed)),
            // The one-line row carries no cwd of its own, so the card is the
            // only place it is spelled out — it earns its line whenever the
            // row had one to hide (and the row itself already dropped the
            // case where the title *is* the path).
            cwd: shown.cwd.clone(),
            host: None,
        };
        // The host is read off the same leaf the title and cwd came from; a
        // split tab whose panes sit on different machines would otherwise
        // name whichever one happens to be first.
        if let Some(target) = tab.pane.focused_or_first(window, cx).and_then(|leaf| {
            leaf.read(cx)
                .remote_context()
                .map(|r| SharedString::from(r.target.clone()))
        }) {
            info.host = Some(target);
        }
        (info.title.is_some() || info.branch.is_some() || info.cwd.is_some() || info.host.is_some())
            .then_some(info)
    }
}
