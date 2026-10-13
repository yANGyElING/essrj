//! Shared row storage must keep published cells immutable across every mutable escape.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Dimensions, Grid, Row};
use crate::event::VoidListener;
use crate::index::{Column, Line, Point};
use crate::term::cell::{Cell, Flags};
use crate::term::test::TermSize;
use crate::term::{Config, Term};
use crate::vte::ansi::Handler;

fn cell(c: char) -> Cell {
    Cell {
        c,
        ..Cell::default()
    }
}

#[test]
fn repeated_publication_shares_cells_and_only_edited_row_detaches() {
    let mut grid = Grid::<Cell>::new(3, 4, 4);
    grid[Point::new(Line(0), Column(0))] = cell('h');
    grid.scroll_up(&(Line(0)..Line(3)), 1);
    let history = grid[Line(-1)].shared_cells();
    let visible: Vec<_> = (0..3).map(|i| grid[Line(i)].shared_cells()).collect();
    let again = grid[Line(-1)].shared_cells();
    assert!(Arc::ptr_eq(&history, &again));
    assert_eq!(Arc::strong_count(&history), 3);
    drop(again);
    assert_eq!(Arc::strong_count(&history), 2);

    grid[Point::new(Line(1), Column(0))] = cell('x');
    assert_eq!(visible[1][0].c, ' ');
    assert_eq!(Arc::strong_count(&visible[1]), 1);
    for i in [0, 2] {
        assert!(Arc::ptr_eq(
            &visible[i],
            &grid[Line(i as i32)].shared_cells()
        ));
    }
    assert!(Arc::ptr_eq(&history, &grid[Line(-1)].shared_cells()));
    assert_eq!(history[0].c, 'h');
}

#[test]
fn clones_share_cells_until_mutated_but_have_fresh_identities() {
    let mut row = Row::from_vec(vec![cell('a'), cell('b')], 2);
    let shared = row.shared_cells();
    let mut cloned = row.clone();
    let mut assigned = Row::<Cell>::default();
    assigned.clone_from(&row);
    assert_eq!(Arc::strong_count(&shared), 4);
    assert_ne!(cloned.identity(), row.identity());
    assert_ne!(assigned.identity(), row.identity());
    assert_ne!(assigned.identity(), cloned.identity());
    assert!(Arc::ptr_eq(&shared, &cloned.shared_cells()));
    assert!(Arc::ptr_eq(&shared, &assigned.shared_cells()));

    cloned[Column(0)].c = 'x';
    assigned.last_mut().unwrap().c = 'y';
    row[Column(0)].c = 'z';
    assert_eq!(shared[0].c, 'a');
    assert_eq!(shared[1].c, 'b');
    assert_eq!(Arc::strong_count(&shared), 1);
    assert_eq!(cloned[Column(0)].c, 'x');
    assert_eq!(assigned[Column(1)].c, 'y');
    assert_eq!(row[Column(0)].c, 'z');
}

#[test]
fn snapshots_survive_all_row_mutators() {
    let operations: &[fn(&mut Row<Cell>)] = &[
        |r| r[Column(0)].c = 'x',
        |r| r[Column(0)..Column(2)][0].c = 'x',
        |r| r[..Column(2)][0].c = 'x',
        |r| r[Column(1)..][0].c = 'x',
        |r| r[..][0].c = 'x',
        |r| r[..=Column(1)][0].c = 'x',
        |r| r.last_mut().unwrap().c = 'x',
        |r| r.into_iter().next().unwrap().c = 'x',
        |r| r.grow(5),
        |r| {
            assert!(r.shrink(2).is_some());
        },
        |r| r.append(&mut vec![cell('x')]),
        |r| r.append_front(vec![cell('x')]),
        |r| {
            assert_eq!(r.front_split_off(2).len(), 2);
        },
        |r| r.reset(&Cell::default()),
    ];
    for (category, operation) in operations.iter().enumerate() {
        let original = vec![cell('a'), cell('b'), cell('c'), cell('d')];
        let mut row = Row::from_vec(original.clone(), 4);
        let snapshot = row.shared_cells();
        let (id, revision) = (row.identity(), row.revision());
        operation(&mut row);
        assert_eq!(*snapshot, original, "mutable category {category}");
        assert!(
            !Arc::ptr_eq(&snapshot, &row.shared_cells()),
            "category {category}"
        );
        assert_eq!(Arc::strong_count(&snapshot), 1, "category {category}");
        assert!(row.revision() > revision);
        if category == operations.len() - 1 {
            assert_ne!(row.identity(), id);
        } else {
            assert_eq!(row.identity(), id);
        }
    }
}

#[test]
fn no_op_structure_and_empty_reset_keep_shared_storage() {
    let mut row = Row::<Cell>::new(4);
    let snapshot = row.shared_cells();
    let before = (row.identity(), row.revision());
    row.grow(4);
    assert!(row.shrink(4).is_none());
    row.append(&mut Vec::new());
    row.append_front(Vec::new());
    row.reset(&Cell::default());
    assert!(Arc::ptr_eq(&snapshot, &row.shared_cells()));
    assert_ne!(row.identity(), before.0);
    assert!(row.revision() > before.1);
    let empty_id = row.identity();
    row.reset(&Cell::default());
    assert_ne!(row.identity(), empty_id);
    assert!(Arc::ptr_eq(&snapshot, &row.shared_cells()));
    // A later real edit must still detach the recycled row.
    row[Column(0)].c = 'x';
    assert!(snapshot.iter().all(|c| *c == Cell::default()));
}

#[test]
fn unique_cell_mutation_preserves_allocations_and_never_clones_cells() {
    struct CountedCell {
        value: usize,
        clones: Arc<AtomicUsize>,
    }
    impl Clone for CountedCell {
        fn clone(&self) -> Self {
            self.clones.fetch_add(1, Ordering::Relaxed);
            Self {
                value: self.value,
                clones: Arc::clone(&self.clones),
            }
        }
    }

    let clones = Arc::new(AtomicUsize::new(0));
    let mut row = Row::from_vec(
        (0..4)
            .map(|value| CountedCell {
                value,
                clones: Arc::clone(&clones),
            })
            .collect(),
        4,
    );
    let handle = row.shared_cells();
    let allocation = Arc::as_ptr(&handle);
    let cells = handle.as_ptr();
    let id = row.identity();
    drop(handle);
    for _ in 0..32 {
        row[Column(0)].value += 1;
        row[Column(0)..Column(2)][0].value += 1;
        row[..Column(2)][0].value += 1;
        row[Column(1)..][0].value += 1;
        row[..][0].value += 1;
        row[..=Column(1)][0].value += 1;
        row.last_mut().unwrap().value += 1;
        for c in &mut row {
            c.value += 1;
        }
    }
    let handle = row.shared_cells();
    assert_eq!(Arc::as_ptr(&handle), allocation);
    assert_eq!(handle.as_ptr(), cells);
    assert_eq!(clones.load(Ordering::Relaxed), 0);
    assert_eq!(row.identity(), id);
    drop(handle);

    let snapshot = row.shared_cells();
    row[Column(0)].value += 1;
    assert_eq!(clones.load(Ordering::Relaxed), 4);
    row[Column(1)].value += 1;
    assert_eq!(
        clones.load(Ordering::Relaxed),
        4,
        "only the first shared edit copies the row"
    );
    assert_eq!(Arc::strong_count(&snapshot), 1);
}

#[test]
fn snapshots_survive_reflow_conpty_resize_history_recycling_and_grid_reset() {
    for conpty in [false, true] {
        let mut grid = Grid::<Cell>::new(3, 6, 4);
        for i in 0..6 {
            grid[Point::new(Line(0), Column(i))] = cell((b'a' + i as u8) as char);
        }
        grid.scroll_up(&(Line(0)..Line(3)), 1);
        grid[Point::new(Line(0), Column(0))] = cell('x');
        let captured: Vec<_> = (grid.topmost_line().0..3)
            .map(|i| {
                let shared = grid[Line(i)].shared_cells();
                let expected = (*shared).clone();
                (shared, expected)
            })
            .collect();
        for (lines, columns) in [(3, 3), (5, 8), (2, 2), (3, 6)] {
            if conpty {
                grid.resize_conpty(true, lines, columns);
            } else {
                grid.resize(true, lines, columns);
            }
        }
        grid.scroll_up(&(Line(0)..Line(3)), 3);
        grid.scroll_up(&(Line(0)..Line(3)), 3);
        grid.reset();
        for (snapshot, expected) in captured {
            assert_eq!(*snapshot, expected, "ConPTY {conpty}");
        }
    }
}

#[test]
fn snapshots_isolate_combining_wide_cells_and_cell_extra() {
    let mut term = Term::new(Config::default(), &TermSize::new(8, 3), VoidListener);
    term.input('\u{2764}');
    let narrow = term.grid()[Line(0)].shared_cells();
    term.input('\u{FE0F}');
    assert_eq!(narrow[0].c, '\u{2764}');
    assert!(!narrow[0].flags.contains(Flags::WIDE_CHAR));
    assert!(narrow[0].zerowidth().is_none());
    assert_eq!(narrow[1], Cell::default());
    let wide = term.grid()[Line(0)].shared_cells();
    assert!(wide[0].flags.contains(Flags::WIDE_CHAR));
    assert!(wide[1].flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(wide[0].zerowidth(), Some(&['\u{FE0F}'][..]));
    term.input('\u{0301}');
    assert_eq!(wide[0].zerowidth(), Some(&['\u{FE0F}'][..]));
    let combined = term.grid()[Line(0)].shared_cells();
    assert_eq!(combined[0].zerowidth(), Some(&['\u{FE0F}', '\u{0301}'][..]));
    let expected = (*combined).clone();
    term.grid_mut()[Point::new(Line(0), Column(0))].clear_wide();
    term.resize(TermSize::new(3, 3));
    term.grid_mut().reset();
    assert_eq!(*combined, expected);
    assert!(wide[0].flags.contains(Flags::WIDE_CHAR));
}

#[test]
fn hidden_primary_conpty_resize_sequence_cannot_be_collapsed_to_final_size() {
    fn primary_in_alt() -> Term<VoidListener> {
        let mut term = Term::new(
            Config {
                conpty_resize: true,
                ..Config::default()
            },
            &TermSize::new(4, 6),
            VoidListener,
        );
        for i in 0..6 {
            term.grid_mut()[Point::new(Line(i), Column(0))] = cell((b'a' + i as u8) as char);
        }
        term.grid_mut().cursor.point = Point::new(Line(3), Column(0));
        term.swap_alt();
        term
    }

    let mut immediate = primary_in_alt();
    let mut collapsed = primary_in_alt();
    immediate.resize(TermSize::new(4, 4));
    immediate.resize(TermSize::new(4, 6));
    collapsed.resize(TermSize::new(4, 6));
    immediate.swap_alt();
    collapsed.swap_alt();
    assert_eq!(immediate.grid().history_size(), 2);
    assert_eq!(collapsed.grid().history_size(), 0);
    assert_eq!(immediate.grid().cursor.point.line, Line(1));
    assert_eq!(collapsed.grid().cursor.point.line, Line(3));
    assert_eq!(immediate.grid()[Line(-2)][Column(0)].c, 'a');
    assert_eq!(collapsed.grid()[Line(0)][Column(0)].c, 'a');
}
