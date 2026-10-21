//! A refresh must orphan first-load responses even when no cache data exists.
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gpui::{TestAppContext, VisualTestContext};
use tty7_core::core::github::{ApiError, Reply, Transport};

use super::{Connection, RepoSlug};
use crate::ui::app::test_window;

struct Replies {
    gate: Mutex<Option<mpsc::Receiver<()>>>,
    stale: bool,
}

impl Transport for Replies {
    fn get(&self, path: &str) -> Result<Reply, ApiError> {
        if let Some(gate) = self.gate.lock().unwrap().take() {
            gate.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        if self.stale {
            return Err(ApiError::Unauthorized);
        }
        let body = if path.contains("/comments?") || path.contains("/issues?") {
            "[]"
        } else {
            r#"{"number":7,"title":"Fresh response","state":"open"}"#
        };
        Ok(Reply {
            body: body.as_bytes().to_vec(),
            has_next: false,
        })
    }

    fn authenticated(&self) -> bool {
        true
    }
}

fn settle(vcx: &mut VisualTestContext, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        if ready() {
            return;
        }
        assert!(Instant::now() < deadline, "request did not complete");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn refresh_drops_late_first_list_and_detail_responses(cx: &mut TestAppContext) {
    let (app, mut vcx, _pane) = test_window::harness_with_pane(cx);
    let slug = RepoSlug {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    // Exercise the independent list and detail generation counters.
    for detail in [false, true] {
        let (release, gate) = mpsc::channel();
        let old = Arc::new(Replies {
            gate: Mutex::new(Some(gate)),
            stale: true,
        });
        let fresh = Arc::new(Replies {
            gate: Mutex::new(None),
            stale: false,
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.github.connection = Some(Connection {
                transport: old.clone(),
            });
            if detail {
                app.github_ensure_detail(&slug, 7, cx);
            } else {
                app.github_fetch_list(app.github_query(&slug), 1, cx);
            }
            // A is still pending, with no data or detail to retain.
            app.github_refresh(None, cx);
            app.github.connection = Some(Connection {
                transport: fresh.clone(),
            });
            if detail {
                app.github_ensure_detail(&slug, 7, cx);
            } else {
                app.github_fetch_list(app.github_query(&slug), 1, cx);
            }
        });
        // The request owns its connection until its UI completion runs.
        settle(&mut vcx, || Arc::strong_count(&fresh) == 2);
        // Wait explicitly for B's cache result, not just its worker thread.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            vcx.run_until_parked();
            let done = app.update_in(&mut vcx, |app, _, _| {
                if detail {
                    app.github
                        .details
                        .get(&(slug.clone(), 7))
                        .is_some_and(|e| e.detail.is_some())
                } else {
                    app.github
                        .lists
                        .get(&app.github_query(&slug))
                        .is_some_and(|e| e.loaded)
                }
            });
            if done {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        release.send(()).unwrap();
        settle(&mut vcx, || Arc::strong_count(&old) == 1);
        app.update_in(&mut vcx, |app, _, _| {
            if detail {
                let cache = &app.github.details[&(slug.clone(), 7)];
                assert!(cache.error.is_none(), "late A overwrote B's detail");
                assert_eq!(cache.detail.as_ref().unwrap().item.title, "Fresh response");
            } else {
                let cache = &app.github.lists[&app.github_query(&slug)];
                assert!(cache.error.is_none(), "late A overwrote B's list");
                assert!(cache.loaded);
            }
        });
    }
}
