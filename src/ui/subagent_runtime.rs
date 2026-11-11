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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let seconds = run
        .completed_at
        .or(stale_cut)
        .unwrap_or(now)
        .saturating_sub(run.started_at)
        / 1000;
    if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60).into()
    } else {
        format!("{seconds}s").into()
    }
}

fn feed(run: &Run, stale_cut: Option<u64>) -> SubagentFeed {
    // Stale is display-only: the store still says Running, but the pane has
    // not heard a snapshot advance for the staleness window, so the row is
    // settled as interrupted until a late real batch corrects it.
    let stale = stale_cut.is_some_and(|_| run.status.running());
    SubagentFeed {
        name: run.name.clone().into(),
        elapsed: elapsed_at(run, stale_cut),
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
                EventKind::Text | EventKind::Result => SubagentEvent::Text {
                    content: e.text.clone().into(),
                },
                EventKind::Thinking => SubagentEvent::Thinking {
                    content: e.text.clone().into(),
                },
                EventKind::Tool => SubagentEvent::Tool {
                    name: format!(
                        "{} {}",
                        match e.status {
                            Some(Status::Running) => "⠿",
                            Some(Status::Error) => "✕",
                            _ => "✓",
                        },
                        e.name.as_deref().unwrap_or("Tool")
                    )
                    .into(),
                    summary: e.text.clone().into(),
                },
            })
            .collect(),
    }
}

impl Tty7App {
    pub(crate) fn refresh_subagents(&mut self, cx: &mut Context<Self>) {
        let mut updates = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            let Some(target) = tab.subagent_view.as_ref().and_then(|v| v.target.as_ref()) else {
                continue;
            };
            let data = tab
                .pane
                .leaves()
                .into_iter()
                .find(|leaf| leaf.entity_id() == target.pane)
                .and_then(|leaf| {
                    leaf.terminal().and_then(|t| {
                        let view = t.read(cx);
                        view.subagents().map(|s| (s, view.subagents_stale_cutoff()))
                    })
                })
                .filter(|(s, _)| s.session_id == target.session && s.epoch == target.epoch)
                .and_then(|(s, stale_cut)| {
                    s.runs
                        .into_iter()
                        .find(|r| r.id == target.run)
                        .map(|run| feed(&run, stale_cut))
                });
            updates.push((index, data));
        }
        for (index, data) in updates {
            let view = self.tabs[index].subagent_view.as_mut().unwrap();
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
                view.feed.running = false;
                view.feed.status = Some(Status::Interrupted);
                view.feed.mode = Some(Mode::Unavailable);
            }
        }
        self.ensure_sidebar_activity_timer(cx);
    }
}
