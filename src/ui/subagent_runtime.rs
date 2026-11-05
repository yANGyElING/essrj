//! Projection of pane-owned subagent state into navigation and run viewers.
use crate::core::subagents::{EventKind, Mode, Run, Status};
use crate::ui::i18n::{L10nKey, t};
use crate::ui::{
    app::Tty7App,
    recent_sessions::EmmaStage,
    sidebar_agents::{AgentTree, SubagentMark, SubagentRow},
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
fn elapsed_at(run: &Run, stale_cut: Option<u64>) -> SharedString {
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
    pub(crate) fn live_subagent_trees(&self, cx: &gpui::App) -> Vec<AgentTree> {
        let mut trees = Vec::new();
        if let Some(tab) = self.tabs.get(self.active) {
            for leaf in tab.pane.leaves() {
                let Some(terminal) = leaf.terminal() else {
                    continue;
                };
                let terminal_view = terminal.read(cx);
                let Some(snapshot) = terminal_view.subagents() else {
                    continue;
                };
                let stale_cut = terminal_view.subagents_stale_cutoff();
                if snapshot.runs.is_empty() {
                    continue;
                }
                let prefix = format!(
                    "{:?}:{}:{}",
                    leaf.entity_id(),
                    snapshot.session_id,
                    snapshot.epoch
                );
                trees.push(AgentTree {
                    id: prefix.clone().into(),
                    stage: EmmaStage::Direct,
                    title: tab
                        .name
                        .clone()
                        .unwrap_or_else(|| snapshot.session_id.clone())
                        .into(),
                    elapsed: "".into(),
                    kids: snapshot
                        .runs
                        .iter()
                        .map(|run| {
                            // Stale is display-only: the run may well still
                            // be alive, so the store keeps Running while the
                            // mark settles as interrupted until a real batch
                            // corrects it.
                            let stale = run.status.running() && stale_cut.is_some();
                            let displayed = if stale {
                                Status::Interrupted
                            } else {
                                run.status
                            };
                            let mark = match displayed {
                                Status::Running => SubagentMark::Running,
                                Status::Completed => SubagentMark::Done,
                                Status::Error => SubagentMark::Error,
                                Status::Cancelled | Status::Steered => SubagentMark::Neutral,
                                Status::Interrupted => SubagentMark::Interrupted,
                            };
                            SubagentRow {
                                id: format!("{prefix}:{}", run.id).into(),
                                name: run.name.clone().into(),
                                title: if matches!(mark, SubagentMark::Running) {
                                    run.title.clone().into()
                                } else {
                                    format!("{} · {}", run.title, status_label(displayed)).into()
                                },
                                elapsed: elapsed_at(run, stale_cut),
                                mark,
                            }
                        })
                        .collect(),
                });
            }
        }
        trees
    }

    pub(crate) fn open_live_subagent(&mut self, row: &str, cx: &mut Context<Self>) {
        let mut found = None;
        if let Some(tab) = self.tabs.get(self.active) {
            for leaf in tab.pane.leaves() {
                let Some(terminal) = leaf.terminal() else {
                    continue;
                };
                let terminal_view = terminal.read(cx);
                let Some(snapshot) = terminal_view.subagents() else {
                    continue;
                };
                let stale_cut = terminal_view.subagents_stale_cutoff();
                for run in &snapshot.runs {
                    if format!(
                        "{:?}:{}:{}:{}",
                        leaf.entity_id(),
                        snapshot.session_id,
                        snapshot.epoch,
                        run.id
                    ) == row
                    {
                        found = Some((
                            RunTarget {
                                pane: leaf.entity_id(),
                                session: snapshot.session_id.clone(),
                                epoch: snapshot.epoch.clone(),
                                run: run.id.clone(),
                            },
                            feed(run, stale_cut),
                        ));
                    }
                }
            }
        }
        if let Some((target, data)) = found {
            self.open_subagent_view(data, cx);
            if let Some(view) = self
                .tabs
                .get_mut(self.active)
                .and_then(|tab| tab.subagent_view.as_mut())
            {
                view.target = Some(target);
            }
            self.ensure_sidebar_activity_timer(cx);
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::subagents::{Event, Snapshot};
    use crate::daemon::protocol::DaemonMsg;
    use crate::ui::app::test_window::harness_with_tabs;

    fn snapshot(seq: u64, text: &str, status: Status) -> Snapshot {
        Snapshot {
            v: 1,
            session_id: "host".into(),
            epoch: "epoch".into(),
            seq,
            partial: false,
            runs: vec![Run {
                id: "same-id".into(),
                name: "Explore".into(),
                title: "task".into(),
                status,
                started_at: 1000,
                completed_at: (!status.running()).then_some(42000),
                mode: Mode::Live,
                truncated: false,
                events: vec![Event {
                    id: "thinking-1".into(),
                    kind: EventKind::Thinking,
                    text: text.into(),
                    name: None,
                    status: None,
                }],
            }],
        }
    }

    #[gpui::test]
    fn elapsed_refreshes_without_motion_or_new_snapshots(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
        let leaf = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[0]
                .pane
                .first_leaf()
                .unwrap()
                .terminal()
                .unwrap()
                .clone()
        });
        DaemonMsg::Subagents(Some(snapshot(1, "waiting", Status::Running)))
            .encode(&mut streams[0])
            .unwrap();
        for _ in 0..200 {
            if vcx.update(|_, cx| leaf.read(cx).subagents().is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let before = app.update_in(&mut vcx, |app, _, cx| {
            assert!(!crate::ui::tab_strip::badge_motion_enabled());
            let trees = app.live_subagent_trees(cx);
            app.open_live_subagent(&trees[0].kids[0].id, cx);
            app.tabs[0]
                .subagent_view
                .as_ref()
                .unwrap()
                .feed
                .elapsed
                .clone()
        });
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(1100));
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            assert_ne!(
                app.tabs[0].subagent_view.as_ref().unwrap().feed.elapsed,
                before
            );
            assert_eq!(leaf.read(cx).subagents().unwrap().seq, 1);
        });
    }

    #[gpui::test]
    fn subagent_targets_isolate_panes_and_refresh_preserves_view_state(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        let leaves = app.update_in(&mut vcx, |app, _, _| {
            app.tabs
                .iter()
                .map(|t| t.pane.first_leaf().unwrap().terminal().unwrap().clone())
                .collect::<Vec<_>>()
        });
        DaemonMsg::Subagents(Some(snapshot(1, "first pane", Status::Running)))
            .encode(&mut streams[0])
            .unwrap();
        DaemonMsg::Subagents(Some(snapshot(1, "second pane", Status::Running)))
            .encode(&mut streams[1])
            .unwrap();
        for _ in 0..200 {
            if vcx.update(|_, cx| {
                leaves
                    .iter()
                    .all(|leaf| leaf.read(cx).subagents().is_some())
            }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(0, window, cx);
            let trees = app.live_subagent_trees(cx);
            assert_eq!(trees.len(), 1);
            let first_id = trees[0].kids[0].id.clone();
            app.activate(1, window, cx);
            let second = app.live_subagent_trees(cx);
            assert_eq!(second.len(), 1);
            assert_ne!(first_id, second[0].kids[0].id);
            app.open_live_subagent(&first_id, cx);
            assert!(app.tabs[1].subagent_view.is_none());
            app.activate(0, window, cx);
            app.open_live_subagent(&trees[0].kids[0].id, cx);
            let view = app.tabs[0].subagent_view.as_mut().unwrap();
            view.follow = false;
            view.expanded.push(0);
            assert_eq!(
                view.feed.events,
                vec![SubagentEvent::Thinking {
                    content: "first pane".into()
                }]
            );
        });
        DaemonMsg::Subagents(Some(snapshot(2, "final first", Status::Completed)))
            .encode(&mut streams[0])
            .unwrap();
        for _ in 0..200 {
            if vcx.update(|_, cx| leaves[0].read(cx).subagents().is_some_and(|s| s.seq == 2)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update_in(&mut vcx, |app, window, cx| {
            app.refresh_subagents(cx);
            let view = app.tabs[0].subagent_view.as_ref().unwrap();
            assert!(!view.follow);
            assert_eq!(view.expanded, vec![0]);
            assert!(!view.feed.running);
            assert_eq!(view.feed.elapsed.as_ref(), "41s");
            assert_eq!(
                view.feed.events,
                vec![SubagentEvent::Thinking {
                    content: "final first".into()
                }]
            );
            app.activate(1, window, cx);
            assert!(app.tabs[1].subagent_view.is_none());
            let trees = app.live_subagent_trees(cx);
            app.open_live_subagent(&trees[0].kids[0].id, cx);
            assert_eq!(
                app.tabs[1].subagent_view.as_ref().unwrap().feed.events,
                vec![SubagentEvent::Thinking {
                    content: "second pane".into()
                }]
            );
            app.close_subagent_view(cx);
            assert!(
                leaves[1].read(cx).subagents().unwrap().runs[0]
                    .status
                    .running()
            );
            app.open_live_subagent(&trees[0].kids[0].id, cx);
            app.activate(0, window, cx);
            assert_eq!(
                app.tabs[0]
                    .subagent_view
                    .as_ref()
                    .unwrap()
                    .feed
                    .elapsed
                    .as_ref(),
                "41s"
            );
            app.activate(1, window, cx);
        });
        DaemonMsg::Subagents(None).encode(&mut streams[1]).unwrap();
        for _ in 0..200 {
            if vcx.update(|_, cx| leaves[1].read(cx).subagents().is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update_in(&mut vcx, |app, _, cx| {
            app.refresh_subagents(cx);
            let view = app.tabs[1].subagent_view.as_ref().unwrap();
            assert_eq!(view.feed.status, Some(Status::Interrupted));
            assert!(!view.feed.running);
            assert_eq!(
                view.feed.events,
                vec![SubagentEvent::Thinking {
                    content: "second pane".into()
                }]
            );
            assert!(app.live_subagent_trees(cx).is_empty());
        });
    }

    #[gpui::test]
    fn stale_running_rows_render_interrupted_until_a_real_batch_lands(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
        let leaf = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[0]
                .pane
                .first_leaf()
                .unwrap()
                .terminal()
                .unwrap()
                .clone()
        });
        DaemonMsg::Subagents(Some(snapshot(1, "quiet", Status::Running)))
            .encode(&mut streams[0])
            .unwrap();
        for _ in 0..200 {
            if vcx.update(|_, cx| leaf.read(cx).subagents().is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Park so the Wakeup the snapshot rode delivers, then advance the
        // fake clock past the view's 300ms poll — that poll is what stamps
        // the staleness clock (subagents_changed_unix).
        vcx.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            let trees = app.live_subagent_trees(cx);
            assert_eq!(trees.len(), 1);
            assert!(matches!(trees[0].kids[0].mark, SubagentMark::Running));
            assert!(app.subagent_clock_needed(cx));
        });
        // The test staleness window is 1s (the value rides the real clock);
        // past it the still-running row renders interrupted, frozen, and no
        // longer holds the 1s sidebar clock open.
        std::thread::sleep(std::time::Duration::from_millis(1300));
        app.update_in(&mut vcx, |app, _, cx| {
            let trees = app.live_subagent_trees(cx);
            let kid = &trees[0].kids[0];
            assert!(matches!(kid.mark, SubagentMark::Interrupted));
            assert!(
                kid.title
                    .as_ref()
                    .contains(status_label(Status::Interrupted))
            );
            assert!(!app.subagent_clock_needed(cx));
            app.open_live_subagent(&kid.id.clone(), cx);
            let view = app.tabs[0].subagent_view.as_ref().unwrap();
            assert!(!view.feed.running);
            assert_eq!(view.feed.status, Some(Status::Interrupted));
        });
        // A late real batch replaces the display-layer verdict, and the
        // refreshed viewer follows the real status.
        DaemonMsg::Subagents(Some(snapshot(2, "final", Status::Completed)))
            .encode(&mut streams[0])
            .unwrap();
        for _ in 0..200 {
            if vcx.update(|_, cx| leaf.read(cx).subagents().is_some_and(|s| s.seq == 2)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update_in(&mut vcx, |app, _, cx| {
            app.refresh_subagents(cx);
            let trees = app.live_subagent_trees(cx);
            let kid = &trees[0].kids[0];
            assert!(matches!(kid.mark, SubagentMark::Done));
            assert!(kid.title.as_ref().contains(status_label(Status::Completed)));
            let view = app.tabs[0].subagent_view.as_ref().unwrap();
            assert_eq!(view.feed.status, Some(Status::Completed));
            assert_eq!(view.feed.elapsed.as_ref(), "41s");
        });
    }
}
