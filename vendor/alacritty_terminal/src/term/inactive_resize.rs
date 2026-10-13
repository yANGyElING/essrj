//! Ordered ownership of the hidden primary grid, independent of the terminal lock.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use super::cell::Cell;
use crate::grid::Grid;

// Committed resizes cannot be coalesced: even a height round trip changes ConPTY history.
const CAPACITY: usize = 64;

#[derive(Debug)]
enum Command {
    Own(Grid<Cell>),
    Resize {
        lines: usize,
        columns: usize,
        conpty: bool,
    },
    History(usize),
    Take(SyncSender<Grid<Cell>>),
    #[cfg(test)]
    Hold(SyncSender<()>, Receiver<()>),
}

pub(super) struct InactiveResize {
    commands: SyncSender<Command>,
    owns_grid: bool,
    // Dropping a JoinHandle detaches; shutdown/reclamation must never join on the UI.
    _thread: JoinHandle<()>,
}

impl InactiveResize {
    pub(super) fn new(grid: Grid<Cell>) -> Self {
        let (commands, receiver) = mpsc::sync_channel(CAPACITY);
        let worker = thread::Builder::new()
            .name("terminal-hidden-grid".into())
            .spawn(move || run(grid, receiver))
            .expect("cannot start hidden terminal grid worker");
        Self {
            commands,
            owns_grid: true,
            _thread: worker,
        }
    }

    pub(super) fn owns_grid(&self) -> bool {
        self.owns_grid
    }

    pub(super) fn own(&mut self, grid: Grid<Cell>) {
        assert!(!self.owns_grid);
        self.send(Command::Own(grid));
        self.owns_grid = true;
    }

    pub(super) fn resize(&self, lines: usize, columns: usize, conpty: bool) {
        assert!(self.owns_grid);
        self.send(Command::Resize {
            lines,
            columns,
            conpty,
        });
    }

    pub(super) fn update_history(&self, limit: usize) {
        assert!(self.owns_grid);
        self.send(Command::History(limit));
    }

    pub(super) fn take(&mut self) -> Grid<Cell> {
        assert!(self.owns_grid);
        let (sender, receiver) = mpsc::sync_channel(1);
        self.send(Command::Take(sender));
        let grid = receiver
            .recv()
            .expect("hidden terminal grid worker stopped");
        self.owns_grid = false;
        grid
    }

    fn send(&self, command: Command) {
        // Backpressure only the terminal owner on sustained overload. Never discard committed
        // geometry. The UI must use its published snapshot, not wait on the terminal owner.
        self.commands
            .send(command)
            .expect("hidden terminal grid worker stopped");
    }
}

fn run(grid: Grid<Cell>, receiver: Receiver<Command>) {
    let mut grid = Some(grid);
    while let Ok(command) = receiver.recv() {
        match command {
            Command::Own(next) => {
                assert!(grid.is_none());
                grid = Some(next);
            }
            Command::Resize {
                lines,
                columns,
                conpty,
            } => {
                let grid = grid.as_mut().expect("missing hidden grid");
                if conpty {
                    grid.resize_conpty(true, lines, columns);
                } else {
                    grid.resize(true, lines, columns);
                }
            }
            Command::History(limit) => grid
                .as_mut()
                .expect("missing hidden grid")
                .update_history(limit),
            Command::Take(sender) => {
                // If the receiver went away, the potentially large grid is dropped here.
                let _ = sender.send(grid.take().expect("missing hidden grid"));
            }
            #[cfg(test)]
            Command::Hold(entered, release) => {
                let _ = entered.send(());
                let _ = release.recv();
            }
        }
    }
    // Sender shutdown wakes recv without polling. Any queued operations and final grid drop run
    // on this worker, including when Term is destroyed while the alternate screen is active.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::VoidListener;
    use crate::grid::{Dimensions, Scroll};
    use crate::index::{Column, Line, Point};
    use crate::term::test::TermSize;
    use crate::term::{Config, Term, TermMode};
    use crate::vte::ansi::{Handler, NamedPrivateMode};
    use std::time::{Duration, Instant};

    fn populated(conpty: bool) -> Term<VoidListener> {
        let config = Config {
            conpty_resize: conpty,
            scrolling_history: 100,
            ..Config::default()
        };
        let mut term = Term::new(config, &TermSize::new(12, 6), VoidListener);
        for _ in 0..30 {
            for c in "ab界e\u{301}🙂xyz".chars() {
                term.input(c);
            }
            term.carriage_return();
            term.linefeed();
        }
        term.goto(3, 5);
        term.save_cursor_position();
        term.grid.scroll_display(Scroll::Delta(3));
        term
    }

    fn same(actual: &Grid<Cell>, expected: &Grid<Cell>) {
        assert_eq!(actual.columns(), expected.columns());
        assert_eq!(actual.screen_lines(), expected.screen_lines());
        assert_eq!(actual.total_lines(), expected.total_lines());
        assert_eq!(actual.cursor, expected.cursor);
        assert_eq!(actual.saved_cursor, expected.saved_cursor);
        assert_eq!(actual.display_offset(), expected.display_offset());
        assert_eq!(actual.history_size(), expected.history_size());
        // Explicitly compare every retained cell, not just viewport text or publication metadata.
        for line in -(actual.history_size() as i32)..actual.screen_lines() as i32 {
            for column in 0..actual.columns() {
                assert_eq!(
                    actual[Line(line)][Column(column)],
                    expected[Line(line)][Column(column)]
                );
            }
        }
    }

    fn legacy_resize(grid: &mut Grid<Cell>, lines: usize, columns: usize, conpty: bool) {
        if conpty {
            grid.resize_conpty(true, lines, columns);
        } else {
            grid.resize(true, lines, columns);
        }
    }

    #[test]
    fn fifo_width_height_cycles_match_synchronous_primary() {
        for conpty in [false, true] {
            let mut term = populated(conpty);
            term.swap_alt();
            let mut expected = term.inactive_grid.clone();
            let sizes = [(12, 4), (12, 6), (4, 6), (12, 6), (2, 2), (19, 8), (12, 6)];
            for (columns, lines) in sizes {
                term.resize(TermSize::new(columns, lines));
                legacy_resize(&mut expected, lines, columns, conpty);
                term.input('A');
                assert!(term.mode.contains(TermMode::ALT_SCREEN));
            }
            term.restore_inactive_grid();
            same(&term.inactive_grid, &expected);
            term.swap_alt();
            same(&term.grid, &expected);
            let point = term.grid.cursor.point;
            term.input('Z');
            assert_eq!(term.grid[point].c, 'Z');
        }
    }

    #[test]
    fn conpty_six_four_six_preserves_intermediate_history() {
        let mut term = Term::new(
            Config {
                conpty_resize: true,
                ..Config::default()
            },
            &TermSize::new(8, 6),
            VoidListener,
        );
        for row in 0..6 {
            term.grid[Line(row)][Column(0)].c = (b'a' + row as u8) as char;
        }
        term.grid.cursor.point = Point::new(Line(3), Column(0));
        term.swap_alt();
        let mut expected = term.inactive_grid.clone();
        for lines in [4, 6] {
            term.resize(TermSize::new(8, lines));
            expected.resize_conpty(true, lines, 8);
        }
        term.swap_alt();
        same(&term.grid, &expected);
        assert_eq!(term.grid.history_size(), 2);
        assert_eq!(term.grid.cursor.point.line, Line(1));
    }

    #[test]
    fn config_is_ordered_with_geometry_and_history_limit() {
        let mut term = populated(true);
        term.swap_alt();
        let mut expected = term.inactive_grid.clone();
        term.resize(TermSize::new(5, 4));
        legacy_resize(&mut expected, 4, 5, true);
        let mut config = term.config.clone();
        config.scrolling_history = 2;
        config.conpty_resize = false;
        term.set_options(config);
        expected.update_history(2);
        term.resize(TermSize::new(12, 6));
        legacy_resize(&mut expected, 6, 12, false);
        term.restore_inactive_grid();
        same(&term.inactive_grid, &expected);
        term.swap_alt();
        same(&term.grid, &expected);
    }

    #[test]
    fn repeated_alt_protocol_exit_and_reset_restore_before_output() {
        let mut term = populated(true);
        for cycle in 0..8 {
            term.set_private_mode(NamedPrivateMode::SwapScreenAndSetRestoreCursor.into());
            let mut expected = term.inactive_grid.clone();
            let columns = 5 + cycle;
            term.resize(TermSize::new(columns, 4));
            legacy_resize(&mut expected, 4, columns, true);
            term.unset_private_mode(NamedPrivateMode::SwapScreenAndSetRestoreCursor.into());
            same(&term.grid, &expected);
            let mut reference = Term::new(
                term.config.clone(),
                &TermSize::new(columns, 4),
                VoidListener,
            );
            reference.grid = expected;
            term.restore_cursor_position();
            reference.restore_cursor_position();
            term.input('Q');
            reference.input('Q');
            same(&term.grid, &reference.grid);
        }
        term.swap_alt();
        let mut expected = term.inactive_grid.clone();
        term.resize(TermSize::new(4, 3));
        legacy_resize(&mut expected, 3, 4, true);
        expected.reset();
        term.reset_state();
        same(&term.grid, &expected);
        assert!(!term.mode.contains(TermMode::ALT_SCREEN));
        assert_eq!(term.inactive_grid.columns(), 4);
    }

    #[test]
    fn many_committed_sizes_are_bounded_and_worker_is_reused_and_reclaimed() {
        let mut term = populated(true);
        term.swap_alt();
        let mut expected = term.inactive_grid.clone();
        for index in 0..1024 {
            let columns = 2 + index % 17;
            let lines = 2 + index % 7;
            term.resize(TermSize::new(columns, lines));
            legacy_resize(&mut expected, lines, columns, true);
        }
        term.swap_alt();
        same(&term.grid, &expected);
        let worker_id = term.inactive_resize.as_ref().unwrap()._thread.thread().id();
        term.swap_alt();
        term.resize(TermSize::new(10, 5));
        assert_eq!(
            term.inactive_resize.as_ref().unwrap()._thread.thread().id(),
            worker_id
        );
        let worker = term.inactive_resize.take().unwrap();
        let InactiveResize {
            commands, _thread, ..
        } = worker;
        drop(commands);
        // Tests may join; production Drop never does. Shutdown drains at most CAPACITY commands.
        _thread.join().unwrap();
    }

    #[test]
    fn held_hidden_worker_does_not_block_active_resize_or_content() {
        let mut term = populated(true);
        let mut config = term.config.clone();
        config.scrolling_history = 100_000;
        term.set_options(config);
        for _ in 0..100_010 {
            term.linefeed();
        }
        term.goto(3, 5);
        assert_eq!(term.grid.history_size(), 100_000);
        term.swap_alt();
        let mut expected = term.inactive_grid.clone();
        term.resize(TermSize::new(11, 6));
        legacy_resize(&mut expected, 6, 11, true);
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        term.inactive_resize
            .as_ref()
            .unwrap()
            .send(Command::Hold(entered_tx, release_rx));
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let owner = thread::spawn(move || {
            let start = Instant::now();
            term.resize(TermSize::new(9, 4));
            term.input('V');
            assert_eq!(term.grid[Line(3)][Column(5)].c, 'V');
            assert_eq!(term.renderable_content().display_iter.count(), 9 * 4);
            done_tx.send((term, start.elapsed())).unwrap();
        });
        // Always release before asserting, including regression failures, so no test thread leaks.
        let result = done_rx.recv_timeout(Duration::from_secs(2));
        release_tx.send(()).unwrap();
        owner.join().unwrap();
        let (mut term, elapsed) = result.expect("active alternate resize waited for hidden worker");
        eprintln!("held hidden worker: active resize + input + renderable capture {elapsed:?}");
        legacy_resize(&mut expected, 4, 9, true);
        term.swap_alt();
        same(&term.grid, &expected);
    }

    #[test]
    fn full_queue_retains_every_committed_size() {
        let mut term = populated(true);
        term.swap_alt();
        let mut expected = term.inactive_grid.clone();
        term.resize(TermSize::new(11, 6));
        legacy_resize(&mut expected, 6, 11, true);
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let worker = term.inactive_resize.as_ref().unwrap();
        worker.send(Command::Hold(entered_tx, release_rx));
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        for index in 0..CAPACITY {
            let lines = 2 + index % 7;
            let columns = 2 + index % 13;
            worker
                .commands
                .try_send(Command::Resize {
                    lines,
                    columns,
                    conpty: true,
                })
                .unwrap();
            legacy_resize(&mut expected, lines, columns, true);
        }
        let full = worker.commands.try_send(Command::History(0));
        release_tx.send(()).unwrap();
        assert!(matches!(full, Err(mpsc::TrySendError::Full(_))));
        term.restore_inactive_grid();
        same(&term.inactive_grid, &expected);
    }

    #[test]
    fn dropping_term_does_not_wait_for_held_hidden_grid() {
        let mut term = populated(true);
        term.swap_alt();
        term.resize(TermSize::new(9, 4));
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        term.inactive_resize
            .as_ref()
            .unwrap()
            .send(Command::Hold(entered_tx, release_rx));
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let owner = thread::spawn(move || {
            drop(term);
            done_tx.send(()).unwrap();
        });
        let result = done_rx.recv_timeout(Duration::from_secs(2));
        release_tx.send(()).unwrap();
        owner.join().unwrap();
        result.expect("Term drop waited for hidden grid");
    }

    #[test]
    fn ordinary_primary_resize_stays_synchronous_without_worker() {
        for conpty in [true, false] {
            let mut term = populated(conpty);
            let mut expected = term.grid.clone();
            for (columns, lines) in [(4, 3), (12, 6), (2, 2), (20, 8)] {
                term.resize(TermSize::new(columns, lines));
                legacy_resize(&mut expected, lines, columns, conpty);
                same(&term.grid, &expected);
                assert!(term.inactive_resize.is_none());
                assert_eq!(term.inactive_grid.columns(), columns);
                assert_eq!(term.inactive_grid.screen_lines(), lines);
            }
        }
    }
}
