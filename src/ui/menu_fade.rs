//! Exit fades shared by the footer's dropdown menus.
use gpui::Context;

use crate::ui::app::Tty7App;
use crate::ui::sidebar_motion::{MOVE, sticky};

/// One menu card that has been closed but is still on screen fading out:
/// which overlay it belongs to, and the animation generation that
/// restarts the exit motion. A timer drops it one transition after the
/// close.
pub(crate) struct MenuFade {
    pub(crate) overlay: &'static str,
    pub(crate) generation: u64,
    /// The opacity the entrance had drawn when the exit took over, so a close
    /// that interrupts the rise starts from where the card actually was.
    pub(crate) from: f32,
}

/// The alpha an entrance has drawn after `at`. A menu with no entrance clock
/// (opened without motion) is fully drawn.
pub(crate) fn menu_enter_alpha(at: Option<std::time::Instant>) -> f32 {
    at.map(|at| {
        sticky((at.elapsed().as_secs_f32() / crate::ui::motion::scale(MOVE).as_secs_f32()).min(1.))
    })
    .unwrap_or(1.)
}

impl Tty7App {
    /// Stamp a new menu-animation generation. Called at every menu
    /// transition (an open's entrance, a close's exit) so each motion
    /// starts under an identity no earlier motion used.
    pub(crate) fn menu_enter_gen(&mut self) -> u64 {
        self.menu_anim_gen += 1;
        self.menu_anim_gen
    }

    /// Keep a just-closed menu's card on screen for its exit fade, and
    /// arm the timer that finally drops it.
    pub(crate) fn start_menu_fade(
        &mut self,
        overlay: &'static str,
        from: f32,
        cx: &mut Context<Self>,
    ) {
        let generation = self.menu_enter_gen();
        self.menu_fades.retain(|fade| fade.overlay != overlay);
        self.menu_fades.push(MenuFade {
            overlay,
            generation,
            from,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                // The footer menus leave on the rail's closing beat.
                .timer(crate::ui::motion::duration(
                    crate::ui::sidebar_motion::STATE_MS,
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

    /// The opacity an overlay's exit should start from, if it is fading.
    pub(crate) fn menu_fade_from(&self, overlay: &str) -> Option<f32> {
        self.menu_fades
            .iter()
            .find(|fade| fade.overlay == overlay)
            .map(|fade| fade.from)
    }

    /// Whether an overlay's exit fade is still on screen and should be
    /// drawn: only while every dropdown is closed. A fading ghost stacked
    /// over a freshly opened card, with rows that still take clicks, would
    /// intercept the input meant for it.
    pub(crate) fn fading_visible(&self, overlay: &str) -> bool {
        self.menu_fade_gen(overlay).is_some()
            && !(self.model_menu_open || self.think_menu_open || self.sidebar_usage.open)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    #[gpui::test]
    fn menu_fade_survives_reopen_and_an_older_timer(cx: &mut TestAppContext) {
        use std::time::Duration;

        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let overlay = "model-menu-overlay";
        let transition = crate::ui::sidebar_motion::STATE_MS;
        let first = app.update(&mut vcx, |app, cx| {
            app.model_menu_open = true;
            app.close_model_menu(cx);
            assert!(!app.model_menu_open);
            assert!(app.fading_visible(overlay));
            app.menu_fade_gen(overlay).unwrap()
        });
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(Duration::from_millis(transition / 2));
        vcx.run_until_parked();

        let second = app.update(&mut vcx, |app, cx| {
            app.model_menu_open = true;
            assert!(
                !app.fading_visible(overlay),
                "reopening hides the fading card"
            );
            app.close_model_menu(cx);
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
}
