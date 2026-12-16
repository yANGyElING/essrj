//! Headless GPUI interaction tests; never open or drive the native desktop.
use super::{Pane, PaneSlot};
use crate::terminal::view::quiet_test_pane;
use gpui::{Modifiers, TestAppContext};

#[cfg(target_os = "windows")]
#[gpui::test]
fn chrome_buttons_are_centered_and_window_controls_have_top_inset(cx: &mut TestAppContext) {
    use crate::core::config::{Config, TabBarPosition};
    use crate::ui::app::{TILE_SIZE, TITLE_BAR_HEIGHT};

    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    for position in [TabBarPosition::Left, TabBarPosition::Top] {
        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>().tab_bar_position = position;
            cx.notify();
        });
        vcx.run_until_parked();
        let appearance = vcx
            .debug_bounds("titlebar-appearance-button")
            .unwrap_or_else(|| panic!("no appearance tile in the {position:?} layout"));
        let appearance_wrapper = vcx.debug_bounds("titlebar-appearance-bounds").unwrap();
        assert_eq!(appearance.center(), appearance_wrapper.center());
        if position == TabBarPosition::Left {
            assert_eq!(appearance.size.width, gpui::px(TILE_SIZE));
            assert_eq!(appearance.size.height, gpui::px(TILE_SIZE));
            // The legacy footer app menu is gone; global controls (notifications,
            // appearance, settings) live in the top-right window chrome beside
            // the right-panel toggle.
            assert!(vcx.debug_bounds("titlebar-menu-button").is_none());
            assert!(vcx.debug_bounds("sidebar-app-menu").is_none());
            let settings = vcx.debug_bounds("titlebar-settings-button").unwrap();
            let settings_wrapper = vcx.debug_bounds("titlebar-settings-bounds").unwrap();
            let bell = vcx.debug_bounds("ask-bell").unwrap();
            let panel_toggle = vcx.debug_bounds("right-panel-toggle-button").unwrap();
            assert_eq!(settings.size, appearance.size);
            assert_eq!(settings.center(), settings_wrapper.center());
            assert_eq!(settings.top(), appearance.top());
            assert!(bell.right() <= appearance.left());
            assert!(appearance.right() <= settings.left());
            assert!(settings.right() <= panel_toggle.left());
            let restore = app.read_with(&vcx, |app, _| app.right_panel_visible);
            for visible in [false, true] {
                app.update(&mut vcx, |app, cx| {
                    app.right_panel_visible = visible;
                    cx.notify();
                });
                vcx.run_until_parked();
                let appearance = vcx.debug_bounds("titlebar-appearance-button").unwrap();
                let settings = vcx.debug_bounds("titlebar-settings-button").unwrap();
                let bell = vcx.debug_bounds("ask-bell").unwrap();
                let collapse = vcx.debug_bounds("sidebar-collapse-button").unwrap();
                let row = vcx.debug_bounds("sidebar-titlebar-row").unwrap();
                assert_eq!(collapse.top(), appearance.top());
                assert_eq!(collapse.size.height, appearance.size.height);
                assert_eq!(settings.top(), appearance.top());
                assert_eq!(row.size.height, gpui::px(TITLE_BAR_HEIGHT));
                assert_eq!(appearance.center().y, row.center().y);
                assert_eq!(settings.center().y, row.center().y);
                assert_eq!(row.top(), gpui::px(6.));
                for selector in ["window-minimize", "window-maximize", "window-close"] {
                    let button = vcx.debug_bounds(selector).unwrap();
                    assert_eq!(button.size, gpui::size(gpui::px(28.), gpui::px(28.)));
                    assert_eq!(button.center().y, row.center().y);
                    assert_eq!(button.top(), gpui::px(14.));
                }
                let chrome = vcx.debug_bounds("local-window-chrome").unwrap();
                assert_eq!(chrome.top(), gpui::px(6.));
                assert!(bell.left() >= chrome.left());
                assert!(settings.right() <= chrome.right());
                let close = vcx.debug_bounds("window-close").unwrap();
                assert_eq!(close.right(), chrome.right());
            }
            // Clicking the top-right Settings button opens the settings overlay.
            let settings = vcx.debug_bounds("titlebar-settings-button").unwrap();
            vcx.simulate_click(settings.center(), Modifiers::none());
            vcx.run_until_parked();
            app.read_with(&vcx, |app, _| assert!(app.settings.is_some()));
            app.update_in(&mut vcx, |app, window, cx| app.toggle_settings(window, cx));
            vcx.run_until_parked();
            app.read_with(&vcx, |app, _| assert!(app.settings.is_none()));
            // Leave the panel state as we found it so the Top pass below is not
            // silently pinned to "open".
            app.update(&mut vcx, |app, cx| {
                app.right_panel_visible = restore;
                cx.notify();
            });
            vcx.run_until_parked();
        } else {
            // Top mode: brand mark, settings, theme, notifications, Inbox and
            // Recent all sit on the leading (left) side ahead of the tabs, with
            // wider top-bar tiles, and only the right-panel toggle stays on the right.
            use crate::ui::tab_strip::{TOP_TILE_H, TOP_TILE_W};
            assert_eq!(appearance.size.width, gpui::px(TOP_TILE_W));
            assert_eq!(appearance.size.height, gpui::px(TOP_TILE_H));
            let brand = vcx.debug_bounds("titlebar-brand-mark").unwrap();
            let settings = vcx.debug_bounds("titlebar-settings-button").unwrap();
            let settings_wrapper = vcx.debug_bounds("titlebar-settings-bounds").unwrap();
            let bell = vcx.debug_bounds("ask-bell").unwrap();
            let inbox = vcx.debug_bounds("titlebar-inbox").unwrap();
            let recent = vcx.debug_bounds("titlebar-recent").unwrap();
            let tab = vcx.debug_bounds("tab-chip-0").unwrap();
            let panel_toggle = vcx.debug_bounds("right-panel-toggle-button").unwrap();
            assert_eq!(settings.size, appearance.size);
            assert_eq!(settings.center(), settings_wrapper.center());
            assert_eq!(appearance.top(), settings.top());
            assert!(brand.right() <= settings.left());
            assert!(settings.right() <= appearance.left());
            assert!(appearance.right() <= bell.left());
            assert!(bell.right() <= inbox.left());
            assert!(inbox.right() <= recent.left());
            assert!(recent.right() <= tab.left());
            assert!(tab.right() <= panel_toggle.left());
            // Inbox and Recent are wider labeled pills taller than the old 28×28 tiles.
            assert!(inbox.size.width > gpui::px(TOP_TILE_W));
            assert!(recent.size.width > gpui::px(TOP_TILE_W));
            // Terminal workspace has symmetric 6px left/right/bottom margins in Top mode.
            let leaf = app.read_with(&vcx, |app, _| {
                app.tabs[0].pane.first_leaf().unwrap().entity_id()
            });
            let workspace = vcx.debug_bounds("terminal-workspace").unwrap();
            let pane_bounds = vcx
                .debug_bounds(format!("terminal-pane-{}", leaf.as_u64()).leak())
                .unwrap();
            assert_eq!(pane_bounds.left() - workspace.left(), gpui::px(6.));
            assert_eq!(workspace.right() - pane_bounds.right(), gpui::px(6.));
            assert_eq!(workspace.bottom() - pane_bounds.bottom(), gpui::px(6.));
        }
    }
}

#[cfg(target_os = "windows")]
#[gpui::test]
fn custom_window_close_closes_the_window(cx: &mut TestAppContext) {
    cx.update(crate::ui::windows::WindowRegistry::init);
    let (_app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    vcx.run_until_parked();
    let close = vcx.debug_bounds("window-close").unwrap();
    vcx.simulate_click(close.center(), Modifiers::none());
    drop(vcx);
    assert!(cx.update(|cx| cx.windows().is_empty()));
}

#[cfg(target_os = "windows")]
#[gpui::test]
fn local_chrome_follows_the_rightmost_surface_and_panel_toggle_works(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    for visible in [true, false] {
        app.update(&mut vcx, |app, cx| {
            app.right_panel_visible = visible;
            cx.notify();
        });
        vcx.run_until_parked();
        let toggle = vcx.debug_bounds("right-panel-toggle-button").unwrap();
        assert_eq!(toggle.center().y, gpui::px(28.));
        vcx.simulate_click(toggle.center(), Modifiers::none());
        vcx.run_until_parked();
        app.read_with(&vcx, |app, _| assert_eq!(app.right_panel_visible, !visible));
    }
    app.update_in(&mut vcx, |app, window, cx| {
        app.right_panel_visible = false;
        app.toggle_code_panel(window, cx);
    });
    vcx.run_until_parked();
    let close = vcx.debug_bounds("window-close").unwrap();
    let workspace = vcx.debug_bounds("terminal-workspace").unwrap();
    assert!(close.left() >= workspace.right());
    assert_eq!(close.top(), gpui::px(14.));
}

#[cfg(target_os = "windows")]
#[gpui::test]
fn collapsed_chrome_stays_aligned_and_fullscreen_hides_window_buttons(cx: &mut TestAppContext) {
    use crate::core::config::Config;
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    vcx.run_until_parked();
    let bell_before = vcx.debug_bounds("ask-bell").unwrap();
    let appearance_before = vcx.debug_bounds("titlebar-appearance-button").unwrap();
    let settings_before = vcx.debug_bounds("titlebar-settings-button").unwrap();
    app.update(&mut vcx, |app, cx| {
        app.sidebar_collapsed = true;
        cx.global_mut::<Config>().sidebar_collapsed = true;
        cx.notify();
    });
    vcx.run_until_parked();
    let expand = vcx.debug_bounds("sidebar-expand-button").unwrap();
    let bell = vcx.debug_bounds("ask-bell").unwrap();
    let appearance = vcx.debug_bounds("titlebar-appearance-button").unwrap();
    let settings = vcx.debug_bounds("titlebar-settings-button").unwrap();
    // Global top-right controls stay pixel-locked across sidebar collapse.
    assert_eq!(bell, bell_before);
    assert_eq!(appearance, appearance_before);
    assert_eq!(settings, settings_before);
    assert_eq!(appearance.center().y, gpui::px(28.));
    let close = vcx.debug_bounds("window-close").unwrap();
    assert_eq!(close.center().y, appearance.center().y);
    assert_eq!(expand.center().y, appearance.center().y);
    vcx.update(|window, _| {
        window.toggle_fullscreen();
        window.refresh();
    });
    vcx.run_until_parked();
    for selector in ["window-minimize", "window-maximize", "window-close"] {
        assert!(vcx.debug_bounds(selector).is_none());
    }
    assert_eq!(
        vcx.debug_bounds("titlebar-appearance-button")
            .unwrap()
            .center()
            .y,
        gpui::px(28.)
    );
}

#[gpui::test]
fn split_headers_keep_geometry_without_hover_actions(cx: &mut TestAppContext) {
    cx.update(crate::ui::windows::WindowRegistry::init);
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let mut streams = Vec::new();
    let (first, second) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        let (other, stream) = quiet_test_pane(910, window, cx);
        streams.push(stream);
        let second = PaneSlot::Ready(other);
        app.tabs[0].pane = Pane::split_node(
            gpui::Axis::Horizontal,
            0.37,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        app.focus_leaf(&first, window, cx);
        cx.notify();
        (first.entity_id(), second.entity_id())
    });
    vcx.run_until_parked();
    let header =
        |id: gpui::EntityId| -> &'static str { format!("pane-header-{}", id.as_u64()).leak() };
    let button = |name: &str, id: gpui::EntityId| -> &'static str {
        format!("pane-{name}-{}", id.as_u64()).leak()
    };
    let workspace = vcx.debug_bounds("terminal-workspace").unwrap();
    let pane_bounds =
        |id: gpui::EntityId| -> &'static str { format!("terminal-pane-{}", id.as_u64()).leak() };
    let split_first = vcx.debug_bounds(pane_bounds(first)).unwrap();
    assert_eq!(split_first.left(), workspace.left());
    assert_eq!(split_first.top() - workspace.top(), gpui::px(6.));
    assert_eq!(workspace.bottom() - split_first.bottom(), gpui::px(6.));
    let left = vcx.debug_bounds(header(first)).expect("first split header");
    let right = vcx
        .debug_bounds(header(second))
        .expect("second split header");
    assert_eq!(
        left.size.height,
        gpui::px(super::super::pane_header::HEIGHT)
    );
    assert!((right.left() - left.right()).as_f32() >= 5.);
    let mark = vcx
        .debug_bounds(format!("pane-mark-{}", first.as_u64()).leak())
        .unwrap();
    let title = vcx
        .debug_bounds(format!("pane-title-{}", first.as_u64()).leak())
        .unwrap();
    // The drag grip leads and lines up with the terminal text (body inset 6
    // + grid pad 8); the mark and title follow it.
    let grip = vcx
        .debug_bounds(format!("pane-grip-{}", first.as_u64()).leak())
        .unwrap();
    assert_eq!(grip.left() - left.left(), gpui::px(14.));
    assert_eq!(mark.left() - left.left(), gpui::px(32.));
    assert_eq!(
        mark.size.width,
        gpui::px(super::super::pane_header::MARK_SIZE)
    );
    assert_eq!(
        mark.size.height,
        gpui::px(super::super::pane_header::MARK_HEIGHT),
        "the title mark keeps the sidebar front card's 24×20 (6:5) Rex aspect"
    );
    assert_eq!(
        mark.size.width / mark.size.height,
        gpui::px(crate::ui::sidebar_panes::STACK_TILE)
            / gpui::px(
                (crate::ui::sidebar_panes::STACK_TILE * crate::ui::sidebar_panes::STACK_ASPECT)
                    .round()
            )
    );
    assert_eq!(title.left() - left.left(), gpui::px(64.));
    #[cfg(target_os = "windows")]
    {
        let chrome = vcx.debug_bounds("local-window-chrome").unwrap();
        assert_eq!(left.center().y, chrome.center().y);
    }
    vcx.simulate_mouse_move(right.center(), None, Modifiers::none());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds(button("zoom", second)).is_none());
    assert!(vcx.debug_bounds(button("close", second)).is_none());
    app.update(&mut vcx, |app, cx| {
        app.maximized = app.tabs[0]
            .pane
            .terminals()
            .into_iter()
            .find(|leaf| leaf.entity_id() == second);
        cx.notify();
    });
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.maximized.as_ref().unwrap().entity_id(), second);
        assert_eq!(app.tabs[0].pane.leaves().len(), 2);
    });
    assert!(vcx.debug_bounds(header(first)).is_none());
    assert!(vcx.debug_bounds(header(second)).unwrap().size.width > right.size.width);
    let zoomed = vcx.debug_bounds(pane_bounds(second)).unwrap();
    assert_eq!(zoomed.left(), workspace.left());
    assert_eq!(workspace.right(), zoomed.right());
    assert_eq!(workspace.bottom() - zoomed.bottom(), gpui::px(6.));
    app.update(&mut vcx, |app, cx| {
        app.maximized = None;
        cx.notify();
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.maximized.is_none());
        let Pane::Split { ratio, .. } = &app.tabs[0].pane else {
            panic!("split preserved")
        };
        assert_eq!(ratio.get(), 0.37);
        let first = app.tabs[0].pane.first_leaf().unwrap();
        app.focus_leaf(&first, window, cx);
    });
    vcx.run_until_parked();
    vcx.simulate_mouse_move(left.center(), None, Modifiers::none());
    vcx.run_until_parked();
    let title = vcx
        .debug_bounds(format!("pane-title-{}", second.as_u64()).leak())
        .unwrap();
    vcx.simulate_click(title.center(), Modifiers::none());
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.tabs[0].pane.leaves().len(), 2)
    });
    vcx.simulate_mouse_move(right.center(), None, Modifiers::none());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds(button("close", second)).is_none());
    app.update_in(&mut vcx, |app, window, cx| {
        app.close_pane_header(second, window, cx)
    });
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].pane.leaves().len(), 1);
        assert_eq!(app.tabs[0].pane.first_leaf().unwrap().entity_id(), first);
    });
    assert_eq!(
        vcx.debug_bounds(header(first)).unwrap().size.height,
        gpui::px(44.),
        "single and split panes share the same header band"
    );
    assert!(vcx.debug_bounds(button("zoom", first)).is_none());
    app.update(&mut vcx, |app, _| assert!(app.maximized.is_none()));
    let single = vcx.debug_bounds(pane_bounds(first)).unwrap();
    assert_eq!(
        single, zoomed,
        "single/split-zoom use identical outer geometry"
    );
}

#[cfg(target_os = "windows")]
#[gpui::test]
fn narrowing_right_split_keeps_its_body_in_the_workspace(cx: &mut TestAppContext) {
    cx.update(crate::ui::windows::WindowRegistry::init);
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let (second, _other_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        let (other, stream) = quiet_test_pane(912, window, cx);
        let second = PaneSlot::Ready(other);
        app.tabs[0].pane = Pane::split_node(
            gpui::Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        app.focus_leaf(&first, window, cx);
        cx.notify();
        (second.entity_id(), stream)
    });
    vcx.run_until_parked();
    let selector: &'static str = format!("terminal-pane-{}", second.as_u64()).leak();
    let workspace = vcx.debug_bounds("terminal-workspace").unwrap();
    let before = vcx.debug_bounds(selector).unwrap();
    assert!(before.left() < workspace.right());
    for fraction in [0.9, 0.5, 0.1, 0.5, 0.9] {
        let before = vcx.debug_bounds(selector).unwrap();
        let divider = gpui::point(before.left() - gpui::px(2.5), before.center().y);
        vcx.simulate_mouse_down(divider, gpui::MouseButton::Left, Modifiers::none());
        let target = gpui::point(
            workspace.left() + workspace.size.width * fraction,
            divider.y,
        );
        vcx.simulate_mouse_move(target, Some(gpui::MouseButton::Left), Modifiers::none());
        vcx.run_until_parked();
        let after = vcx
            .debug_bounds(selector)
            .expect("right pane remains rendered");
        assert!(
            after.left() < workspace.right(),
            "right pane moved completely outside the visible workspace: {after:?} vs {workspace:?}"
        );
        assert!(after.right() <= workspace.right());
        assert!(after.size.width >= gpui::px(84.));
        if fraction == 0.5 {
            assert!((after.left() - gpui::px(2.5) - target.x).abs() <= gpui::px(1.));
        }
        vcx.simulate_mouse_up(target, gpui::MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }
}

#[cfg(target_os = "windows")]
#[gpui::test]
fn constrained_nested_split_matches_visible_bounds_and_chrome(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let mut streams = Vec::new();
    let ids = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        let (second, stream) = quiet_test_pane(913, window, cx);
        streams.push(stream);
        let (third, stream) = quiet_test_pane(914, window, cx);
        streams.push(stream);
        app.tabs[0].pane = Pane::split_node(
            gpui::Axis::Horizontal,
            0.9,
            Pane::leaf(first.clone()),
            Pane::split_node(
                gpui::Axis::Vertical,
                0.5,
                Pane::leaf(PaneSlot::Ready(second)),
                Pane::leaf(PaneSlot::Ready(third)),
            ),
        );
        app.focus_leaf(&first, window, cx);
        cx.notify();
        app.tabs[0]
            .pane
            .leaves()
            .iter()
            .map(PaneSlot::entity_id)
            .collect::<Vec<_>>()
    });
    vcx.run_until_parked();
    let workspace = vcx.debug_bounds("terminal-workspace").unwrap();
    let predicted = app.update(&mut vcx, |app, _| {
        crate::ui::pane_drag::leaf_bounds(
            &app.tabs[0].pane,
            app.pane_area.get().unwrap(),
            app.pane_edges.get(),
        )
    });
    for (index, id) in ids.iter().enumerate() {
        let actual = vcx
            .debug_bounds(format!("terminal-pane-{}", id.as_u64()).leak())
            .unwrap();
        assert!(actual.left() >= workspace.left() && actual.right() <= workspace.right());
        assert!((actual.left() - predicted[index].left()).abs() <= gpui::px(1.));
        assert!((actual.size.width - predicted[index].size.width).abs() <= gpui::px(1.));
    }
    let right_header = vcx
        .debug_bounds(format!("pane-header-{}", ids[1].as_u64()).leak())
        .unwrap();
    assert!(
        vcx.debug_bounds(format!("pane-close-{}", ids[1].as_u64()).leak())
            .is_none()
    );
    // Hover the header's leading mark: in this cramped pane the header's
    // centre already falls inside the window-controls reservation.
    let _ = right_header;
    let mark = vcx
        .debug_bounds(format!("pane-mark-{}", ids[1].as_u64()).leak())
        .unwrap();
    vcx.simulate_mouse_move(mark.center(), None, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        vcx.debug_bounds(format!("pane-close-{}", ids[1].as_u64()).leak())
            .is_some()
    );
    let title = vcx
        .debug_bounds(format!("pane-title-{}", ids[1].as_u64()).leak())
        .unwrap();
    let rail_tiles = vcx.update(|_, cx| crate::ui::tab_strip::chrome_tiles(cx));
    let chrome_left = vcx.update(|window, _| {
        window.viewport_size().width
            - gpui::px(crate::ui::tab_strip::trailing_chrome_w(
                window.is_fullscreen(),
                rail_tiles,
            ))
    });
    assert!(title.right() <= chrome_left);
    assert!(title.left() >= right_header.left());
}

#[gpui::test]
fn top_bar_tabs_switch_with_selection_pill_and_leading_controls_work(cx: &mut TestAppContext) {
    use crate::core::config::{Config, TabBarPosition};

    let (app, mut vcx, _streams) = super::test_window::harness_with_tabs(cx, 3);
    app.update(&mut vcx, |app, cx| {
        cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Top;
        app.tabs[1].name = Some("longer-second-tab-name".into());
        cx.notify();
    });
    vcx.run_until_parked();
    vcx.refresh();
    vcx.run_until_parked();

    let chip0 = vcx.debug_bounds("tab-chip-0").expect("first tab chip");
    let chip1 = vcx.debug_bounds("tab-chip-1").expect("second tab chip");
    // Adjacent tabs are separated by the 1px vertical hairline + horizontal gaps.
    assert!(
        (chip1.left() - chip0.right() - gpui::px(7.)).abs() <= gpui::px(0.5),
        "expected 7px separator pitch between chips, got {:?}",
        chip1.left() - chip0.right()
    );
    let pill0 = vcx
        .debug_bounds("strip-selection-pill")
        .expect("selection pill on active first tab");
    assert!(
        (pill0.left() - chip0.left()).abs() <= gpui::px(0.5),
        "pill0={pill0:?} chip0={chip0:?}"
    );
    assert!(
        (pill0.size.width - chip0.size.width).abs() <= gpui::px(0.5),
        "pill0={pill0:?} chip0={chip0:?}"
    );

    // Clicking tab 1 moves the selection pill cleanly onto tab 1 without shifting tab 0.
    vcx.simulate_click(chip1.center(), Modifiers::none());
    vcx.run_until_parked();
    let chip0_after = vcx.debug_bounds("tab-chip-0").unwrap();
    let chip1_after = vcx.debug_bounds("tab-chip-1").unwrap();
    assert_eq!(chip0_after.size.width, chip0.size.width);
    assert_eq!(chip1_after.left(), chip1.left());
    let pill1 = vcx
        .debug_bounds("strip-selection-pill")
        .expect("selection pill moved to second tab");
    assert!((pill1.left() - chip1_after.left()).abs() <= gpui::px(0.5));
    assert!((pill1.size.width - chip1_after.size.width).abs() <= gpui::px(0.5));

    // Clicking Inbox hides the tab selection pill; clicking a tab restores it.
    let inbox = vcx.debug_bounds("titlebar-inbox").unwrap();
    vcx.simulate_click(inbox.center(), Modifiers::none());
    vcx.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert!(app.todo_open && !app.recent_open);
    });
    assert!(vcx.debug_bounds("strip-selection-pill").is_none());

    let recent = vcx.debug_bounds("titlebar-recent").unwrap();
    vcx.simulate_click(recent.center(), Modifiers::none());
    vcx.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert!(app.todo_open && app.recent_open);
    });

    // Clicking the leading Settings button toggles the settings overlay.
    let settings = vcx.debug_bounds("titlebar-settings-button").unwrap();
    vcx.simulate_click(settings.center(), Modifiers::none());
    vcx.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert!(app.settings.is_some());
    });
}

#[gpui::test]
fn renaming_one_split_header_leaves_its_neighbour_alone(cx: &mut TestAppContext) {
    cx.update(crate::ui::windows::WindowRegistry::init);
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let mut streams = Vec::new();
    let ids = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        let (other, stream) = quiet_test_pane(915, window, cx);
        streams.push(stream);
        let second = PaneSlot::Ready(other);
        app.tabs[0].pane = Pane::split_node(
            gpui::Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        app.focus_leaf(&first, window, cx);
        cx.notify();
        (first.entity_id(), second.entity_id())
    });
    vcx.run_until_parked();

    app.update_in(&mut vcx, |app, window, cx| {
        app.start_pane_rename(0, ids.1, "old-name".into(), window, cx);
        let input = app.renaming.as_ref().expect("the box is up").input.clone();
        input.update(cx, |state, cx| state.set_value("backend", window, cx));
        app.commit_rename(window, cx);
    });
    vcx.run_until_parked();

    app.read_with(&vcx, |app, cx| {
        let custom = |id: gpui::EntityId| {
            app.tabs[0]
                .pane
                .terminals()
                .into_iter()
                .find(|view| view.entity_id() == id)
                .and_then(|view| view.read(cx).custom_title().map(str::to_string))
        };
        assert_eq!(custom(ids.1).as_deref(), Some("backend"));
        assert_eq!(
            custom(ids.0),
            None,
            "renaming one split must not rename the pane beside it"
        );
        assert!(
            app.tabs[0].name.is_none(),
            "a pane's own name is not the tab's name"
        );
    });
}

#[gpui::test]
fn split_header_title_focuses_and_drag_still_picks_up_that_pane(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let (second, _other_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        let (other, stream) = quiet_test_pane(911, window, cx);
        let second = PaneSlot::Ready(other);
        app.tabs[0].pane = Pane::split_node(
            gpui::Axis::Vertical,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        app.focus_leaf(&first, window, cx);
        cx.notify();
        (second, stream)
    });
    vcx.run_until_parked();
    let bounds = vcx
        .debug_bounds(format!("pane-title-{}", second.entity_id().as_u64()).leak())
        .unwrap();
    vcx.simulate_click(bounds.center(), Modifiers::none());
    assert!(vcx.update(|window, cx| second.contains_focused(window, cx)));
    // Dragging the title text no longer lifts the pane...
    vcx.simulate_mouse_down(bounds.center(), gpui::MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        bounds.center() + gpui::point(gpui::px(30.), gpui::px(20.)),
        Some(gpui::MouseButton::Left),
        Modifiers::none(),
    );
    app.update(&mut vcx, |app, _| {
        assert_eq!(crate::ui::pane_drag::lifted(&app.pane_drag), None);
    });
    vcx.simulate_mouse_up(
        bounds.center() + gpui::point(gpui::px(30.), gpui::px(20.)),
        gpui::MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    // ...only the grip left of the mark does.
    let mark = vcx
        .debug_bounds(format!("pane-grip-{}", second.entity_id().as_u64()).leak())
        .unwrap();
    vcx.simulate_mouse_move(mark.center(), None, Modifiers::none());
    vcx.simulate_mouse_down(mark.center(), gpui::MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        mark.center() + gpui::point(gpui::px(30.), gpui::px(20.)),
        Some(gpui::MouseButton::Left),
        Modifiers::none(),
    );
    app.update(&mut vcx, |app, _| {
        assert_eq!(
            crate::ui::pane_drag::lifted(&app.pane_drag),
            Some(second.entity_id())
        );
    });
}

/// A single pane's header is the tab's name. Double-clicking it opens the
/// box in that header, and the rail prints the same draft as it is typed.
#[cfg(target_os = "windows")]
#[gpui::test]
fn double_clicking_a_single_pane_title_renames_from_the_header(cx: &mut TestAppContext) {
    check_header_rename(cx, false);
}

#[cfg(target_os = "windows")]
#[gpui::test]
fn double_clicking_a_split_title_shows_its_name(cx: &mut TestAppContext) {
    check_header_rename(cx, true);
}

#[cfg(target_os = "windows")]
fn check_header_rename(cx: &mut TestAppContext, split: bool) {
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let (pane, original, _other_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().expect("pane");
        let (pane, stream) = if split {
            let (view, stream) = quiet_test_pane(930, window, cx);
            let second = PaneSlot::Ready(view);
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first),
                Pane::leaf(second.clone()),
            );
            (second, Some(stream))
        } else {
            (first, None)
        };
        let original = app.pane_header_title(&pane, usize::from(split), split, cx);
        cx.notify();
        (pane, original, stream)
    });
    vcx.run_until_parked();
    let id = pane.entity_id();
    let selector = format!("pane-title-{}", id.as_u64()).leak();
    let title = vcx
        .debug_bounds(selector)
        .expect("the pane's title is drawn");
    assert!(!original.is_empty());
    let start_edit = |vcx: &mut gpui::VisualTestContext| {
        let at = vcx.debug_bounds(selector).expect("title is drawn").center();
        vcx.simulate_event(gpui::MouseDownEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
        });
        vcx.run_until_parked();
    };
    start_edit(&mut vcx);
    let editing = vcx
        .debug_bounds(selector)
        .expect("the title editor is drawn");
    assert!(
        editing.size.width >= title.size.width,
        "editor collapsed: {editing:?}"
    );
    let set_draft = |vcx: &mut gpui::VisualTestContext, value: &str, expected: &str| {
        app.update_in(vcx, |app, window, cx| {
            let r = app.renaming.as_ref().expect("the box is up");
            assert!(r.on_pane_header(app.tabs[0].tree_id.get(), id, true, split));
            assert_eq!(r.input.read(cx).value().as_ref(), expected);
            let input = r.input.clone();
            input.update(cx, |state, cx| state.set_value(value, window, cx));
            if !split {
                assert_eq!(app.sidebar_titles(window, cx)[0].0, value);
            }
        });
    };
    set_draft(&mut vcx, "from header", &original);
    vcx.simulate_keystrokes("enter");
    start_edit(&mut vcx);
    set_draft(&mut vcx, "discard this draft", "from header");
    vcx.simulate_keystrokes("escape");
    app.read_with(&vcx, |app, cx| {
        assert!(app.renaming.is_none());
        assert_eq!(
            app.pane_header_title(&pane, usize::from(split), split, cx),
            "from header"
        );
        if split {
            assert!(app.tabs[0].name.is_none());
        }
    });
}

#[gpui::test]
fn single_pane_header_shows_drag_grip_and_starts_pane_drag(cx: &mut TestAppContext) {
    cx.update(crate::ui::windows::WindowRegistry::init);
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let pane_id = app.read_with(&vcx, |app, _| {
        app.tabs[0].pane.first_leaf().unwrap().entity_id()
    });
    vcx.run_until_parked();

    let header = vcx
        .debug_bounds(format!("pane-header-{}", pane_id.as_u64()).leak())
        .expect("single-pane header is drawn");
    let grip = vcx
        .debug_bounds(format!("pane-grip-{}", pane_id.as_u64()).leak())
        .expect("single-pane header draws its drag grip");
    let mark = vcx
        .debug_bounds(format!("pane-mark-{}", pane_id.as_u64()).leak())
        .expect("single-pane header draws its brand mark");
    let title = vcx
        .debug_bounds(format!("pane-title-{}", pane_id.as_u64()).leak())
        .expect("single-pane header draws its title");

    assert_eq!(grip.left() - header.left(), gpui::px(14.));
    assert_eq!(mark.left() - header.left(), gpui::px(32.));
    assert_eq!(
        title.left() - header.left(),
        gpui::px(32. + super::super::pane_header::MARK_SIZE + 8.)
    );

    vcx.simulate_mouse_down(grip.center(), gpui::MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        grip.center() + gpui::point(gpui::px(24.), gpui::px(12.)),
        Some(gpui::MouseButton::Left),
        Modifiers::none(),
    );
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            crate::ui::pane_drag::lifted(&app.pane_drag),
            Some(pane_id),
            "dragging the single-pane grip picks up that pane"
        );
    });
    vcx.simulate_mouse_up(
        grip.center() + gpui::point(gpui::px(24.), gpui::px(12.)),
        gpui::MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(crate::ui::pane_drag::lifted(&app.pane_drag), None);
    });
}
