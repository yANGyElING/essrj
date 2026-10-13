use super::clipped_overlay::clipped_overlay;
use gpui::{Context, MouseButton, Render, TestAppContext, Window, div, prelude::*, px};

struct ClipProbe {
    icon_clicks: usize,
    footer_clicks: usize,
}

impl Render for ClipProbe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            div()
                .w(px(100.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .relative()
                        .h(px(40.))
                        .overflow_hidden()
                        .child(clipped_overlay(
                            div()
                                .id("clipped-icon")
                                .absolute()
                                .top(px(20.))
                                .left_0()
                                .w(px(100.))
                                .h(px(60.))
                                .occlude()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.icon_clicks += 1;
                                        cx.notify();
                                    }),
                                ),
                        )),
                )
                .child(
                    div()
                        .id("clip-footer")
                        .w(px(100.))
                        .h(px(40.))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.footer_clicks += 1;
                                cx.notify();
                            }),
                        ),
                ),
        )
    }
}

#[gpui::test]
fn deferred_picker_clips_hitboxes_after_redraw(cx: &mut TestAppContext) {
    let (view, vcx) = cx.add_window_view(|_, _| ClipProbe {
        icon_clicks: 0,
        footer_clicks: 0,
    });
    for round in 1..=2 {
        vcx.run_until_parked();
        vcx.simulate_click(gpui::point(px(50.), px(30.)), gpui::Modifiers::none());
        vcx.run_until_parked();
        view.read_with(vcx, |probe, _| assert_eq!(probe.icon_clicks, round));
        vcx.simulate_click(gpui::point(px(50.), px(60.)), gpui::Modifiers::none());
        vcx.run_until_parked();
        view.read_with(vcx, |probe, _| {
            assert_eq!(probe.icon_clicks, round);
            assert_eq!(probe.footer_clicks, round);
        });
    }
}
