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
            0.5,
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
    let left = vcx.debug_bounds(header(first)).expect("first split header");
    let right = vcx
        .debug_bounds(header(second))
        .expect("second split header");
    assert_eq!(
        left.size.height,
        gpui::px(super::super::pane_header::HEIGHT)
    );
    assert!((right.left() - left.right()).as_f32() >= 5.);
    let zoom = vcx.debug_bounds(button("zoom", second)).unwrap();
    vcx.simulate_click(zoom.center(), Modifiers::none());
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.maximized.as_ref().unwrap().entity_id(), second);
        assert_eq!(app.tabs[0].pane.leaves().len(), 2);
    });
    assert!(vcx.debug_bounds(header(first)).is_none());
    assert!(vcx.debug_bounds(header(second)).unwrap().size.width > right.size.width);
    let restore = vcx.debug_bounds(button("zoom", second)).unwrap();
    vcx.simulate_click(restore.center(), Modifiers::none());
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.maximized.is_none());
        let first = app.tabs[0].pane.first_leaf().unwrap();
        app.focus_leaf(&first, window, cx);
    });
    let close = vcx.debug_bounds(button("close", second)).unwrap();
    vcx.simulate_click(close.center(), Modifiers::none());
    vcx.run_until_parked();
    app.update(&mut vcx, |app, _| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].pane.leaves().len(), 1);
        assert_eq!(app.tabs[0].pane.first_leaf().unwrap().entity_id(), first);
    });
    assert!(
        vcx.debug_bounds(header(first)).is_none(),
        "single terminal keeps its original chrome"
    );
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
