//! Headless GPUI interaction tests; never open or drive the native desktop.
use super::{Pane, PaneSlot};
use crate::terminal::view::quiet_test_pane;
use gpui::{Modifiers, TestAppContext};

#[gpui::test]
fn split_header_buttons_target_their_pane_and_restore_the_layout(cx: &mut TestAppContext) {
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
    assert_eq!(split_first.left() - workspace.left(), gpui::px(5.));
    assert_eq!(split_first.top() - workspace.top(), gpui::px(5.));
    assert_eq!(workspace.bottom() - split_first.bottom(), gpui::px(5.));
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
    assert_eq!(mark.left() - left.left(), gpui::px(12.));
    assert_eq!(mark.size.width, gpui::px(15.));
    assert_eq!(title.left() - left.left(), gpui::px(35.));
    vcx.simulate_mouse_move(right.center(), None, Modifiers::none());
    vcx.run_until_parked();
    let zoom = vcx.debug_bounds(button("zoom", second)).unwrap();
    vcx.simulate_click(zoom.center(), Modifiers::none());
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.maximized.as_ref().unwrap().entity_id(), second);
        assert_eq!(app.tabs[0].pane.leaves().len(), 2);
    });
    assert!(vcx.debug_bounds(header(first)).is_none());
    assert!(vcx.debug_bounds(header(second)).unwrap().size.width > right.size.width);
    let zoomed = vcx.debug_bounds(pane_bounds(second)).unwrap();
    assert_eq!(zoomed.left() - workspace.left(), gpui::px(5.));
    assert_eq!(workspace.right() - zoomed.right(), gpui::px(5.));
    assert_eq!(workspace.bottom() - zoomed.bottom(), gpui::px(5.));
    let restore = vcx.debug_bounds(button("zoom", second)).unwrap();
    vcx.simulate_click(restore.center(), Modifiers::none());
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
    let hidden_close = gpui::point(right.right() - gpui::px(15.), right.center().y);
    vcx.simulate_click(hidden_close, Modifiers::none());
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.tabs[0].pane.leaves().len(), 2)
    });
    vcx.simulate_mouse_move(right.center(), None, Modifiers::none());
    vcx.run_until_parked();
    let close = vcx.debug_bounds(button("close", second)).unwrap();
    vcx.simulate_click(close.center(), Modifiers::none());
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].pane.leaves().len(), 1);
        assert_eq!(app.tabs[0].pane.first_leaf().unwrap().entity_id(), first);
    });
    assert_eq!(
        vcx.debug_bounds(header(first)).unwrap().size.height,
        gpui::px(28.),
        "a single terminal keeps its internal title"
    );
    let zoom = vcx.debug_bounds(button("zoom", first)).unwrap();
    vcx.simulate_click(zoom.center(), Modifiers::none());
    app.update(&mut vcx, |app, _| assert!(app.maximized.is_none()));
    let single = vcx.debug_bounds(pane_bounds(first)).unwrap();
    assert_eq!(
        single, zoomed,
        "single/split-zoom use identical outer geometry"
    );
}

#[gpui::test]
fn vertical_split_line_avoids_the_header_and_bottom_inset(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = super::test_window::harness_with_pane(cx);
    let (_stream2, id) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        let id = first.entity_id();
        let (second, stream) = quiet_test_pane(992, window, cx);
        app.tabs[0].pane = Pane::split_node(
            gpui::Axis::Horizontal, 0.5, Pane::leaf(first),
            Pane::leaf(PaneSlot::Ready(second)),
        );
        cx.notify();
        (stream, id)
    });
    vcx.run_until_parked();
    let line = vcx.debug_bounds("split-divider-vertical-line").unwrap();
    let header = vcx.debug_bounds(format!("pane-header-{}", id.as_u64()).leak()).unwrap();
    let pane = vcx.debug_bounds(format!("terminal-pane-{}", id.as_u64()).leak()).unwrap();
    let surface = vcx.debug_bounds(format!("terminal-surface-{}", id.as_u64()).leak()).unwrap();
    let workspace = vcx.debug_bounds("terminal-workspace").unwrap();
    assert_eq!(surface.left() - pane.left(), gpui::px(6.));
    assert_eq!(pane.right() - surface.right(), gpui::px(6.));
    assert_eq!(pane.bottom() - surface.bottom(), gpui::px(6.));
    assert_eq!(surface.top(), header.bottom());
    assert_eq!(pane.left() - workspace.left(), gpui::px(5.));
    assert_eq!(pane.top() - workspace.top(), gpui::px(5.));
    assert_eq!(workspace.bottom() - pane.bottom(), gpui::px(5.));
    assert_eq!(line.top(), header.bottom(), "visible divider must start below the title");
    assert_eq!(line.bottom(), surface.bottom(), "visible divider must stop above the bottom inset");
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
    vcx.simulate_mouse_down(bounds.center(), gpui::MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        bounds.center() + gpui::point(gpui::px(30.), gpui::px(20.)),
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
