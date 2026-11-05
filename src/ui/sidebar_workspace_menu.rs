use std::path::Path;

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, MouseButton, SharedString,
    Window, div, ease_out_quint, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};

/// One menu card that has been closed but is still on screen fading out:
/// which overlay it belongs to, and the animation generation that
/// restarts the exit motion. A timer drops it one transition after the
/// close.
pub(crate) struct MenuFade {
    pub(crate) overlay: &'static str,
    pub(crate) generation: u64,
}

impl Tty7App {
    /// The workspace head's dropdown: every workspace the store knows,
    /// grouped under the machine it lives on, with the management entry
    /// pinned on top. The full switcher (rename, stop, create, machines)
    /// stays behind its chord (`ToggleSwitcher`) — a click on the head is
    /// usually only asking to go to another workspace.
    ///
    /// Mounted at the window root like the switcher, so the click-away scrim
    /// covers the title bar and the terminal too; the card itself hangs from
    /// the trigger's last-painted bounds and is styled after the demo's
    /// popover (raised fill, one hairline, 6px radius).
    pub(crate) fn render_ws_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.ws_menu_open && !self.fading_visible("ws-menu-overlay") {
            return None;
        }
        // One row per workspace: where it is, what it is called, and the tail
        // of its path — built here once, consumed by the element closures.
        struct Ws {
            id: crate::core::session::WorkspaceId,
            name: String,
            path: String,
            current: bool,
        }
        let current = self.workspace;
        let mut groups: Vec<(String, Vec<Ws>)> = Vec::new();
        let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        {
            let app: &gpui::App = cx;
            let store = crate::core::session::WorkspaceStore::all(app);
            for w in &store.views {
                let (key, label) = match w.host.as_ref() {
                    None => (String::new(), t(L10nKey::SwitcherThisComputer).to_string()),
                    Some(r) => (
                        r.target.to_string(),
                        r.route_label(t(L10nKey::RemoteProfileGone)),
                    ),
                };
                let slot = *index.entry(key.clone()).or_insert_with(|| {
                    groups.push((label, Vec::new()));
                    groups.len() - 1
                });
                let name = crate::ui::machine_mirror::display_name(app, w)
                    .unwrap_or_else(|| t(L10nKey::WindowUntitled).to_string());
                let path = crate::ui::machine_mirror::subject_path(app, w)
                    .map(|p| {
                        let home = crate::ui::path_display::home_for_host(app, w.host_id());
                        crate::ui::home::display_path(Path::new(&p), home.as_deref())
                    })
                    .unwrap_or_default();
                groups[slot].1.push(Ws {
                    id: w.id,
                    name,
                    path,
                    current: w.id == current,
                });
            }
        }

        let raised = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().popover.base);
        let hover = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().sidebar.hover);
        let border: gpui::Hsla = cx.theme().border;
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.7);
        let accent: gpui::Hsla =
            gpui::rgb(cx.global::<crate::ui::presets::ActiveAccent>().0).into();
        let mono = self.font_family.clone();
        let rem = window.rem_size().as_f32();

        // The pinned management entry — the demo's manage-models row: an icon
        // and a name, no second line, and the accent arrives on hover.
        let mut body = v_flex()
            .id("ws-menu-list")
            .track_scroll(&self.ws_menu_scroll)
            .min_w(px(240.))
            .max_h(px(window.viewport_size().height.as_f32() * 0.6))
            .overflow_y_scroll()
            .py(px(4.))
            .child(
                h_flex()
                    .id("ws-menu-manage")
                    .cursor_pointer()
                    .items_center()
                    .gap(px(7.))
                    .mx(px(4.))
                    .min_h(px(30.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .hover(|s| s.bg(hover))
                    .child(
                        gpui::svg()
                            .path("icons/settings.svg")
                            .flex_shrink_0()
                            .size(px(13.))
                            .text_color(dim),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(0.78125 * rem))
                            .child(t(L10nKey::SidebarManageWorkspaces)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_ws_menu(cx);
                        this.open_switcher(window, cx);
                    })),
            )
            .child(
                div()
                    .h(px(1.))
                    .mx(px(8.))
                    .my(px(4.))
                    .bg(border.opacity(0.6)),
            );

        for (gi, (label, rows)) in groups.into_iter().enumerate() {
            body = body.child(
                h_flex()
                    .id(("ws-menu-group", gi))
                    .min_h(px(22.))
                    .items_center()
                    .px(px(8.))
                    .text_size(px(0.59375 * rem))
                    .text_color(dim)
                    .font_family(mono.clone())
                    .child(div().truncate().child(label.to_uppercase())),
            );
            for (ri, ws) in rows.into_iter().enumerate() {
                let monogram: String = ws
                    .name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "~".to_string());
                body = body.child(
                    h_flex()
                        .id(("ws-menu-row", gi * 1000 + ri))
                        .cursor_pointer()
                        .items_center()
                        .gap(px(8.))
                        .mx(px(4.))
                        .min_h(px(32.))
                        .py(px(4.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .hover(|s| s.bg(hover))
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(20.))
                                .border_1()
                                .border_color(border)
                                .rounded(px(5.))
                                .bg(raised)
                                .text_color(accent)
                                .text_size(px(9.))
                                .font_weight(FontWeight::BOLD)
                                .font_family(mono.clone())
                                .child(monogram),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(px(0.78125 * rem))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(text)
                                        .child(ws.name.clone()),
                                )
                                .when(!ws.path.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .mt(px(1.))
                                            .text_size(px(0.625 * rem))
                                            .text_color(muted)
                                            .font_family(mono.clone())
                                            .child(ws.path.clone()),
                                    )
                                }),
                        )
                        // The current workspace is a fact about this window,
                        // and the row says so with the dot the sidebar already
                        // speaks in: accent, 8px, no pulse — nothing is wrong.
                        .when(ws.current, |row| {
                            row.child(div().flex_shrink_0().size(px(8.)).rounded_full().bg(accent))
                        })
                        .on_click({
                            let id = ws.id;
                            cx.listener(move |this, _, window, cx| {
                                this.close_ws_menu(cx);
                                // A workspace that already has a window belongs
                                // to that window: switch windows, not this
                                // one — the switcher's own reading of the same
                                // click.
                                if crate::ui::windows::WindowRegistry::window_for(cx, id).is_some()
                                {
                                    crate::ui::windows::open(cx, Some(id));
                                } else {
                                    this.switch_workspace(Some(id), window, cx);
                                }
                                cx.notify();
                            })
                        }),
                );
            }
        }

        let card = v_flex()
            .bg(raised)
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .shadow_lg()
            .overflow_hidden()
            .child(body);

        let anchor = self.ws_head_bounds.get()?;
        // Materialize out of the trigger, the same contract the footer
        // menus hold — but downward, the way this one hangs: the card drops
        // 4px out of the head on the way in and rises those 4px back on
        // the way out. One 140ms ease-out, restarted per generation.
        let rest_top = anchor.bottom() + px(4.);
        let entering = self.ws_menu_open;
        let generation = if entering {
            self.ws_menu_gen
        } else {
            self.menu_fade_gen("ws-menu-overlay").unwrap_or(0)
        };
        let placed = div()
            .occlude()
            .absolute()
            .left(anchor.origin.x)
            .top(rest_top)
            .w(anchor.size.width.max(px(240.)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(card)
            .with_animation(
                (
                    SharedString::from(format!(
                        "ws-menu-overlay-{}",
                        if entering { "in" } else { "out" }
                    )),
                    generation as usize,
                ),
                Animation::new(std::time::Duration::from_millis(
                    crate::ui::tab_strip::TRANSITION_MS,
                ))
                .with_easing(ease_out_quint()),
                move |el, delta| {
                    let (opacity, rise) = if entering {
                        (delta, 1. - delta)
                    } else {
                        (1. - delta, delta)
                    };
                    el.opacity(opacity).top(rest_top - px(4. * rise))
                },
            );
        Some(
            div()
                .id("ws-menu-overlay")
                .absolute()
                .inset_0()
                // Click-away close: the scrim is the overlay itself, and the
                // occluded card above it keeps its own clicks.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_ws_menu(cx);
                        cx.notify();
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        this.close_ws_menu(cx);
                        cx.notify();
                    }
                }))
                .child(placed)
                .into_any_element(),
        )
    }

    /// Close the workspace dropdown: the flag drops now — everything that
    /// reads it (focus, seeding, pick handling) sees a closed menu — while
    /// the card itself lingers for one 140ms fade back into its trigger.
    pub(crate) fn close_ws_menu(&mut self, cx: &mut Context<Self>) {
        if self.ws_menu_open {
            self.ws_menu_open = false;
            self.start_menu_fade("ws-menu-overlay", cx);
        }
    }

    /// Stamp a new menu-animation generation. Called at every menu
    /// transition (an open's entrance, a close's exit) so each motion
    /// starts under an identity no earlier motion used.
    pub(crate) fn menu_enter_gen(&mut self) -> u64 {
        self.menu_anim_gen += 1;
        self.menu_anim_gen
    }

    /// Keep a just-closed menu's card on screen for its exit fade, and
    /// arm the timer that finally drops it.
    pub(crate) fn start_menu_fade(&mut self, overlay: &'static str, cx: &mut Context<Self>) {
        let generation = self.menu_enter_gen();
        self.menu_fades.retain(|fade| fade.overlay != overlay);
        self.menu_fades.push(MenuFade {
            overlay,
            generation,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    crate::ui::tab_strip::TRANSITION_MS,
                ))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.menu_fades
                    .retain(|fade| fade.overlay != overlay || fade.generation != generation);
                cx.notify();
            });
        })
        .detach();
    }

    /// The exit generation of an overlay still fading out, if any.
    pub(crate) fn menu_fade_gen(&self, overlay: &str) -> Option<u64> {
        self.menu_fades
            .iter()
            .find(|fade| fade.overlay == overlay)
            .map(|fade| fade.generation)
    }

    /// Whether an overlay's exit fade is still on screen and should be
    /// drawn: only while every dropdown is closed. A fading ghost stacked
    /// over a freshly opened card, with rows that still take clicks, would
    /// intercept the input meant for it.
    pub(crate) fn fading_visible(&self, overlay: &str) -> bool {
        self.menu_fade_gen(overlay).is_some()
            && !(self.ws_menu_open || self.model_menu_open || self.think_menu_open)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, MouseButton, TestAppContext, point, px};

    #[gpui::test]
    fn workspace_menu_fade_survives_reopen_and_an_older_timer(cx: &mut TestAppContext) {
        use std::time::Duration;

        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let overlay = "ws-menu-overlay";
        let transition = crate::ui::tab_strip::TRANSITION_MS;
        let first = app.update(&mut vcx, |app, cx| {
            app.ws_menu_open = true;
            app.close_ws_menu(cx);
            assert!(!app.ws_menu_open);
            assert!(app.fading_visible(overlay));
            app.menu_fade_gen(overlay).unwrap()
        });
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(Duration::from_millis(transition / 2));
        vcx.run_until_parked();

        let second = app.update(&mut vcx, |app, cx| {
            app.ws_menu_open = true;
            assert!(
                !app.fading_visible(overlay),
                "reopening hides the fading card"
            );
            app.close_ws_menu(cx);
            let generation = app.menu_fade_gen(overlay).unwrap();
            assert!(generation > first);
            assert_eq!(app.menu_fades.len(), 1);
            generation
        });
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(Duration::from_millis(transition - transition / 2));
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(
                app.menu_fade_gen(overlay),
                Some(second),
                "the old timer must not remove the new fade"
            );
            assert!(app.fading_visible(overlay));
        });

        // One extra millisecond so the deadline is unambiguously past.
        vcx.executor()
            .advance_clock(Duration::from_millis(transition / 2 + 1));
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(app.menu_fade_gen(overlay).is_none());
            assert!(!app.fading_visible(overlay));
        });
    }

    #[gpui::test]
    fn workspace_menu_card_click_stays_inside_the_card(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let anchor = app.update(&mut vcx, |app, _| {
            app.ws_head_bounds.get().expect("workspace head painted")
        });
        vcx.simulate_click(
            point(anchor.origin.x + px(35.), anchor.origin.y + px(15.)),
            Modifiers::none(),
        );
        app.update(&mut vcx, |app, _| assert!(app.ws_menu_open));
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();

        // The pinned management row always exists, even in an empty test
        // workspace. Pressing it must not hit the outside scrim before a
        // release can reach the row's own action.
        let inside = point(anchor.origin.x + px(35.), anchor.bottom() + px(15.));
        vcx.simulate_mouse_down(inside, MouseButton::Left, Modifiers::none());
        app.update(&mut vcx, |app, _| assert!(app.ws_menu_open));
        let outside = point(anchor.origin.x + px(350.), anchor.bottom() + px(15.));
        vcx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        app.update(&mut vcx, |app, _| assert!(app.ws_menu_open));

        vcx.simulate_click(outside, Modifiers::none());
        app.update(&mut vcx, |app, _| assert!(!app.ws_menu_open));
    }
}
