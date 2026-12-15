//! Projection of pane-owned subagent state into navigation and run viewers.
use crate::core::subagents::{EventKind, Mode, Run, Status};
use crate::ui::i18n::{L10nKey, t};
use crate::ui::{
    app::Tty7App,
    subagent_view::{SubagentEvent, SubagentFeed},
};
use gpui::{Context, EntityId, SharedString};

pub(crate) fn status_label(status: Status) -> &'static str {
    t(match status {
        Status::Running => L10nKey::AgentStatusWorking,
        Status::Completed => L10nKey::SubagentDone,
        Status::Error => L10nKey::SubagentFailed,
        Status::Cancelled => L10nKey::SubagentCancelled,
        Status::Steered => L10nKey::SubagentSteered,
        Status::Interrupted => L10nKey::SubagentInterrupted,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunTarget {
    pub pane: EntityId,
    pub session: String,
    pub epoch: String,
    pub run: String,
}

/// Display elapsed for a run. `stale_cut` is the display-layer freeze point
/// for a run the pane has stopped hearing from while its snapshot still
/// claims it is running; without it a lost completion would count forever.
pub(crate) fn elapsed_at(run: &Run, stale_cut: Option<u64>) -> SharedString {
    elapsed_label(
        run.started_at,
        run.completed_at.or(stale_cut).unwrap_or_else(now_ms),
    )
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn elapsed_label(start: u64, end: u64) -> SharedString {
    let seconds = end.saturating_sub(start) / 1000;
    if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60).into()
    } else {
        format!("{seconds}s").into()
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct LiveTime {
    pub start: u64,
    pub stale_at: Option<u64>,
}

impl LiveTime {
    pub(crate) fn sample(self, now: u64) -> (SharedString, bool) {
        let stale = self.stale_at.is_some_and(|at| now >= at);
        (
            elapsed_label(self.start, self.stale_at.map_or(now, |at| at.min(now))),
            stale,
        )
    }
}

#[cfg(test)]
mod live_time_tests {
    use super::*;

    #[test]
    fn elapsed_freezes_at_the_stale_deadline() {
        let clock = LiveTime {
            start: 2_000,
            stale_at: Some(63_000),
        };
        assert_eq!(clock.sample(1_000), ("0s".into(), false));
        assert_eq!(clock.sample(62_999), ("1m 0s".into(), false));
        assert_eq!(clock.sample(63_000), ("1m 1s".into(), true));
        assert_eq!(clock.sample(180_000), clock.sample(63_000));
    }
}

fn feed(run: &Run, stale_cut: Option<u64>, deadline: Option<u64>) -> SubagentFeed {
    // Stale is display-only: the store still says Running, but the pane has
    // not heard a snapshot advance for the staleness window, so the row is
    // settled as interrupted until a late real batch corrects it.
    let stale = stale_cut.is_some_and(|_| run.status.running());
    SubagentFeed {
        name: run.name.clone().into(),
        elapsed: elapsed_at(run, stale_cut),
        live_time: (run.status.running() && !stale).then_some(LiveTime {
            start: run.started_at,
            stale_at: deadline,
        }),
        running: run.status.running() && !stale,
        status: Some(if stale {
            Status::Interrupted
        } else {
            run.status
        }),
        mode: Some(run.mode),
        truncated: run.truncated,
        event_ids: run.events.iter().map(|e| e.id.clone()).collect(),
        events: run
            .events
            .iter()
            .map(|e| match e.kind {
                EventKind::Prompt => SubagentEvent::Prompt {
                    content: e.text.clone().into(),
                },
                EventKind::Text => SubagentEvent::Text {
                    content: e.text.clone().into(),
                },
                EventKind::Result => SubagentEvent::Result {
                    content: e.text.clone().into(),
                },
                EventKind::Thinking => SubagentEvent::Thinking {
                    content: e.text.clone().into(),
                },
                EventKind::Tool => SubagentEvent::Tool {
                    name: e.name.as_deref().unwrap_or("Tool").into(),
                    summary: e.text.clone().into(),
                    status: e.status,
                },
            })
            .collect(),
    }
}

impl Tty7App {
    pub(crate) fn refresh_subagents(
        &mut self,
        source: &gpui::Entity<crate::terminal::view::TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let terminal = source.read(cx);
        let snapshot = terminal.subagents();
        for tab in &mut self.tabs {
            let Some(view) = tab.subagent_view.as_mut() else {
                continue;
            };
            let Some(target) = view
                .target
                .as_ref()
                .filter(|target| target.pane == source.entity_id())
            else {
                continue;
            };
            let data = snapshot
                .as_ref()
                .filter(|s| s.session_id == target.session && s.epoch == target.epoch)
                .and_then(|s| {
                    s.runs.iter().find(|r| r.id == target.run).map(|run| {
                        feed(
                            run,
                            terminal.subagents_stale_cutoff_for(s),
                            terminal.subagents_stale_deadline(),
                        )
                    })
                });
            if let Some(data) = data {
                let expanded_ids: Vec<_> = view
                    .expanded
                    .iter()
                    .filter_map(|i| view.feed.event_ids.get(*i))
                    .cloned()
                    .collect();
                view.expanded = data
                    .event_ids
                    .iter()
                    .enumerate()
                    .filter_map(|(i, id)| expanded_ids.contains(id).then_some(i))
                    .collect();
                view.feed = data;
            } else if view.feed.running {
                if let Some(clock) = view.feed.live_time.take() {
                    view.feed.elapsed = clock.sample(now_ms()).0;
                }
                view.feed.running = false;
                view.feed.status = Some(Status::Interrupted);
                view.feed.mode = Some(Mode::Unavailable);
            }
        }
    }
}
