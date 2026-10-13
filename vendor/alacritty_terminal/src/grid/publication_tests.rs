//! Publication contracts: revisions cover every mutable escape, and history can
//! be updated from the stamp without scanning unchanged historical rows.

use std::collections::{HashSet, VecDeque};

use super::{Dimensions, Grid, GridPublicationStamp, Row, Scroll};
use crate::index::{Column, Line, Point};
use crate::term::cell::Cell;

fn cell(c: char) -> Cell {
    Cell {
        c,
        ..Cell::default()
    }
}

#[test]
fn row_revision_covers_all_mutable_access_categories() {
    let mut row = Row::<Cell>::new(4);
    let identity = row.identity();
    let operations: &[fn(&mut Row<Cell>)] = &[
        |r| {
            let _ = &mut r[Column(0)];
        },
        |r| {
            let _ = &mut r[Column(0)..Column(2)];
        },
        |r| {
            let _ = &mut r[..Column(2)];
        },
        |r| {
            let _ = &mut r[Column(1)..];
        },
        |r| {
            let _ = &mut r[..];
        },
        |r| {
            let _ = &mut r[..=Column(1)];
        },
        |r| {
            let _ = r.last_mut();
        },
        |r| {
            let _ = r.into_iter();
        },
        |r| r.grow(5),
        |r| {
            let _ = r.shrink(4);
        },
        |r| r.append(&mut vec![Cell::default()]),
        |r| r.append_front(vec![Cell::default()]),
        |r| {
            let _ = r.front_split_off(1);
        },
        // Conservative invalidation includes no-op mutations.
        |r| r.grow(r.len()),
        |r| {
            let _ = r.shrink(r.len());
        },
        |r| r.append(&mut Vec::new()),
    ];
    for (category, operation) in operations.iter().enumerate() {
        let before = row.revision();
        operation(&mut row);
        assert!(row.revision() > before, "mutable category {category}");
        assert_eq!(row.identity(), identity, "editing must preserve identity");
    }
    let revision = row.revision();
    row.reset(&Cell::default());
    assert_ne!(row.identity(), identity, "reset creates a new incarnation");
    assert!(row.revision() > revision);
    let identity = row.identity();
    row.reset(&Cell::default());
    assert_ne!(
        row.identity(),
        identity,
        "even an empty recycled row is new"
    );
}

#[test]
fn row_reads_do_not_invalidate_and_clones_are_independent() {
    let row = Row::<Cell>::new(4);
    let before = (row.identity(), row.revision());
    let _ = row[Column(0)];
    let _ = &row[..];
    let _ = row.last();
    let _ = row.into_iter().count();
    let _ = row.is_clear();
    assert_eq!((row.identity(), row.revision()), before);

    let mut cloned = row.clone();
    assert_eq!(cloned, row);
    assert_ne!(cloned.identity(), row.identity());
    cloned[Column(0)] = cell('x');
    assert_eq!((row.identity(), row.revision()), before);
    assert_ne!(cloned, row);

    let mut assigned = Row::<Cell>::default();
    assigned.clone_from(&row);
    assert_ne!(assigned.identity(), row.identity());
    let from_vec = Row::from_vec(vec![Cell::default(); 4], 0);
    assert_ne!(from_vec.identity(), row.identity());
    assert_eq!(from_vec, row);
}

#[test]
fn row_moves_and_storage_swaps_preserve_versions() {
    let mut grid = Grid::<Cell>::new(4, 2, 2);
    grid[Point::new(Line(1), Column(0))] = cell('x');
    let before = (grid[Line(1)].identity(), grid[Line(1)].revision());
    grid.raw.swap(Line(1), Line(2));
    assert_eq!((grid[Line(2)].identity(), grid[Line(2)].revision()), before);
    grid.scroll_up(&(Line(0)..Line(4)), 2);
    assert_eq!((grid[Line(0)].identity(), grid[Line(0)].revision()), before);
    grid.scroll_down(&(Line(0)..Line(4)), 1);
    assert_eq!((grid[Line(1)].identity(), grid[Line(1)].revision()), before);
}

#[test]
fn mutable_grid_row_point_and_cursor_access_invalidate() {
    let mut grid = Grid::<Cell>::new(2, 2, 2);
    let before = grid[Line(0)].revision();
    let _ = &mut grid[Line(0)];
    assert!(grid[Line(0)].revision() > before);
    let before = grid[Line(0)].revision();
    let _ = &mut grid[Point::new(Line(0), Column(0))];
    assert!(grid[Line(0)].revision() > before);
    let before = grid[Line(0)].revision();
    let _ = grid.cursor_cell();
    assert!(grid[Line(0)].revision() > before);
    assert_eq!(grid.publication_stamp().history_revision, 0);

    grid.scroll_up(&(Line(0)..Line(2)), 1);
    let before = grid.publication_stamp();
    let _ = &mut grid[Line(-1)];
    assert!(grid.publication_stamp().history_revision > before.history_revision);
    let before = grid.publication_stamp();
    let _ = &mut grid[Point::new(Line(-1), Column(0))];
    assert!(grid.publication_stamp().history_revision > before.history_revision);
    let before = grid.publication_stamp();
    grid.reset_region(Line(-1)..Line(0));
    assert!(grid.publication_stamp().history_revision > before.history_revision);
}

#[test]
fn history_scrolls_are_cumulative_across_overflow() {
    let mut grid = Grid::<Cell>::new(3, 1, 2);
    let mut emitted = VecDeque::new();
    for c in 'a'..='h' {
        grid[Point::new(Line(0), Column(0))] = cell(c);
        let id = grid[Line(0)].identity();
        let revision = grid[Line(0)].revision();
        emitted.push_back((id, revision, c));
        grid.scroll_up(&(Line(0)..Line(3)), 1);
        if emitted.len() > 2 {
            emitted.pop_front();
        }
        assert_eq!(grid.history_size(), emitted.len());
        assert_eq!(
            grid.publication_stamp().history_scrolls,
            (c as u8 - b'a' + 1) as u64
        );
        assert_eq!(grid.publication_stamp().topology_epoch, 0);
        assert_eq!(grid.publication_stamp().history_revision, 0);
        for (i, &(id, revision, c)) in emitted.iter().enumerate() {
            let row = &grid[Line(i as i32 - emitted.len() as i32)];
            assert_eq!(
                (row.identity(), row.revision(), row[Column(0)].c),
                (id, revision, c)
            );
        }
    }
}

#[test]
fn partial_regions_only_append_when_starting_at_top() {
    let mut grid = Grid::<Cell>::new(5, 1, 3);
    for i in 0..5 {
        grid[Point::new(Line(i), Column(0))] = cell((b'a' + i as u8) as char);
    }
    let fixed = (grid[Line(4)].identity(), grid[Line(4)].revision());
    grid.scroll_up(&(Line(0)..Line(3)), 2);
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid.publication_stamp().history_scrolls, 2);
    assert_eq!(grid[Line(-2)][Column(0)].c, 'a');
    assert_eq!(grid[Line(-1)][Column(0)].c, 'b');
    assert_eq!((grid[Line(4)].identity(), grid[Line(4)].revision()), fixed);
    let before = grid.publication_stamp();
    let ids = (grid[Line(-2)].identity(), grid[Line(-1)].identity());
    grid.scroll_up(&(Line(1)..Line(4)), 1);
    grid.scroll_down(&(Line(0)..Line(3)), 1);
    grid.scroll_up(&(Line(1)..Line(4)), 3);
    grid.scroll_down(&(Line(1)..Line(4)), 3);
    assert_eq!(grid.publication_stamp(), before);
    assert_eq!((grid[Line(-2)].identity(), grid[Line(-1)].identity()), ids);
}

#[test]
fn history_clear_capacity_reset_and_initialization_invalidate_topology() {
    let mut grid = Grid::<Cell>::new(3, 1, 3);
    grid.scroll_up(&(Line(0)..Line(3)), 3);
    let before = grid.publication_stamp();
    grid.update_history(2);
    assert_eq!(grid.history_size(), 2);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    let before = grid.publication_stamp();
    grid.update_history(8);
    assert_eq!(
        grid.publication_stamp(),
        before,
        "raising limit retains history ordering"
    );
    grid.clear_history();
    assert_eq!(grid.history_size(), 0);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    let before = grid.publication_stamp();
    let ids: Vec<_> = (0..3).map(|i| grid[Line(i)].identity()).collect();
    grid.reset();
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    for i in 0..3 {
        assert_ne!(grid[Line(i)].identity(), ids[i as usize]);
    }
    let before = grid.publication_stamp();
    grid.initialize_all();
    assert_eq!(grid.history_size(), 8);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    let before = grid.publication_stamp();
    grid.truncate();
    assert_eq!(
        grid.publication_stamp(),
        before,
        "storage compaction preserves logical rows"
    );
}

#[test]
fn viewport_scroll_and_clear_have_distinct_publication_effects() {
    let mut grid = Grid::<Cell>::new(3, 1, 3);
    grid[Point::new(Line(0), Column(0))] = cell('a');
    grid[Point::new(Line(1), Column(0))] = cell('b');
    let a = grid[Line(0)].identity();
    grid.clear_viewport();
    assert_eq!(grid.publication_stamp().history_scrolls, 2);
    assert_eq!(grid.publication_stamp().topology_epoch, 0);
    assert_eq!(grid[Line(-2)].identity(), a);
    assert!(grid[Line(0)].is_clear());
    let before = grid.publication_stamp();
    grid.scroll_display(Scroll::Top);
    grid.scroll_display(Scroll::Bottom);
    assert_eq!(grid.publication_stamp(), before);
}

#[test]
fn geometry_and_reflow_invalidate_topology() {
    let mut grid = Grid::<Cell>::new(2, 6, 10);
    for i in 0..6 {
        grid[Point::new(Line(0), Column(i))] = cell((b'a' + i as u8) as char);
    }
    grid.scroll_up(&(Line(0)..Line(2)), 1);
    let before = grid.publication_stamp();
    grid.resize(true, 2, 3);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    assert_eq!(grid.history_size(), 2);
    assert_eq!(grid[Line(-2)][Column(0)].c, 'a');
    assert_eq!(grid[Line(-1)][Column(0)].c, 'd');
    let before = grid.publication_stamp();
    grid.resize(true, 2, 6);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    assert_eq!(grid[Line(-1)][Column(5)].c, 'f');
    let before = grid.publication_stamp();
    grid.resize(true, 2, 6);
    assert_eq!(grid.publication_stamp(), before);
    grid.resize_conpty(true, 4, 6);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
    let before = grid.publication_stamp();
    grid.resize_conpty(true, 2, 4);
    assert!(grid.publication_stamp().topology_epoch > before.topology_epoch);
}

#[test]
fn history_region_mutation_requires_rebuild() {
    let mut grid = Grid::<Cell>::new(4, 1, 4);
    grid.scroll_up(&(Line(0)..Line(4)), 3);
    let before = grid.publication_stamp();
    grid.scroll_down(&(Line(-2)..Line(2)), 1);
    assert!(grid.publication_stamp().history_revision > before.history_revision);
    let before = grid.publication_stamp();
    grid.scroll_up(&(Line(-2)..Line(2)), 1);
    assert!(grid.publication_stamp().history_revision > before.history_revision);
}

#[test]
fn grid_clone_has_distinct_live_grid_and_row_identities() {
    let grid = Grid::<Cell>::new(3, 1, 3);
    let mut cloned = grid.clone();
    assert_ne!(
        cloned.publication_stamp().grid_id,
        grid.publication_stamp().grid_id
    );
    let identities: HashSet<_> = (0..3)
        .flat_map(|i| [grid[Line(i)].identity(), cloned[Line(i)].identity()])
        .collect();
    assert_eq!(identities.len(), 6);
    cloned[Point::new(Line(0), Column(0))] = cell('x');
    assert_eq!(grid[Line(0)][Column(0)].c, ' ');
}

#[test]
fn main_alt_switches_preserve_screen_identity_and_reset_alt_rows() {
    use crate::event::VoidListener;
    use crate::term::test::TermSize;
    use crate::term::{Config, Term};

    for conpty_resize in [false, true] {
        let size = TermSize::new(6, 3);
        let mut term = Term::new(
            Config {
                conpty_resize,
                ..Config::default()
            },
            &size,
            VoidListener,
        );
        term.grid_mut()[Point::new(Line(0), Column(0))] = cell('x');
        term.grid_mut().scroll_up(&(Line(0)..Line(3)), 1);
        let primary = term.grid().publication_stamp();
        let history_id = term.grid()[Line(-1)].identity();
        term.swap_alt();
        let alternate = term.grid().publication_stamp();
        assert_ne!(alternate.grid_id, primary.grid_id);
        assert_eq!(term.grid().history_size(), 0);
        let alt_id = term.grid()[Line(0)].identity();
        term.swap_alt();
        assert_eq!(term.grid().publication_stamp(), primary);
        assert_eq!(term.grid()[Line(-1)].identity(), history_id);
        term.swap_alt();
        assert_eq!(term.grid().publication_stamp().grid_id, alternate.grid_id);
        assert_ne!(term.grid()[Line(0)].identity(), alt_id);
        term.resize(TermSize::new(4, 5));
        assert!(term.grid().publication_stamp().topology_epoch > alternate.topology_epoch);
        term.swap_alt();
        assert_eq!(term.grid().publication_stamp().grid_id, primary.grid_id);
        assert!(term.grid().publication_stamp().topology_epoch > primary.topology_epoch);
        assert_eq!((term.grid().columns(), term.grid().screen_lines()), (4, 5));
    }
}

#[cfg(feature = "serde")]
#[test]
fn publication_metadata_is_skipped_by_serde_and_equality() {
    let mut row = Row::<Cell>::new(2);
    let _ = &mut row[..];
    let json = serde_json::to_value(&row).unwrap();
    let restored: Row<Cell> = serde_json::from_value(json.clone()).unwrap();
    assert_ne!(row.identity(), restored.identity());
    assert_eq!(row, restored);
    assert_eq!(restored.revision(), 0);
    let _ = &mut row[..];
    assert_eq!(serde_json::to_value(&row).unwrap(), json);
    assert!(!json.as_object().unwrap().contains_key("identity"));
    assert!(!json.as_object().unwrap().contains_key("revision"));

    let mut grid = Grid::<Cell>::new(2, 2, 3);
    grid.scroll_up(&(Line(0)..Line(2)), 1);
    grid.resize(true, 2, 3);
    grid.truncate();
    let json = serde_json::to_value(&grid).unwrap();
    let restored: Grid<Cell> = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(restored, grid);
    assert_ne!(restored.identity(), grid.identity());
    assert_eq!(restored.publication_stamp().topology_epoch, 0);
    assert_eq!(restored.publication_stamp().history_scrolls, 0);
    assert_eq!(serde_json::to_value(&restored).unwrap(), json);
    for field in [
        "identity",
        "topology_epoch",
        "history_scroll_count",
        "dirty_history_revision",
    ] {
        assert!(!json.as_object().unwrap().contains_key(field));
    }
}

// Exercise the consumer algorithm across batches of output and structural
// changes. In the ordinary case this visits only new history, not retained rows.
#[test]
fn incremental_history_matches_full_grid_across_mixed_batches() {
    type VersionedCell = (u64, u64, char);
    fn capture(grid: &Grid<Cell>, line: Line) -> VersionedCell {
        let row = &grid[line];
        (row.identity(), row.revision(), row[Column(0)].c)
    }
    fn publish(
        grid: &Grid<Cell>,
        old: GridPublicationStamp,
        history: &mut VecDeque<VersionedCell>,
    ) {
        let stamp = grid.publication_stamp();
        if stamp.grid_id != old.grid_id
            || stamp.topology_epoch != old.topology_epoch
            || stamp.history_revision != old.history_revision
        {
            *history = (grid.topmost_line().0..0)
                .map(|i| capture(grid, Line(i)))
                .collect();
        } else {
            let appended = (stamp.history_scrolls - old.history_scrolls)
                .min(grid.history_size() as u64) as usize;
            let retained = grid.history_size() - appended;
            while history.len() > retained {
                history.pop_front();
            }
            history.extend((-(appended as i32)..0).map(|i| capture(grid, Line(i))));
        }
        let actual: VecDeque<_> = (grid.topmost_line().0..0)
            .map(|i| capture(grid, Line(i)))
            .collect();
        assert_eq!(*history, actual);
    }

    let mut grid = Grid::<Cell>::new(5, 4, 7);
    let mut history = VecDeque::new();
    for batch in 0..120 {
        let old = grid.publication_stamp();
        for step in 0..(batch % 11 + 1) {
            grid[Point::new(Line(0), Column(0))] = cell((b'a' + (step % 26) as u8) as char);
            grid.scroll_up(&(Line(0)..Line(grid.screen_lines() as i32)), 1);
        }
        match batch % 12 {
            0 => grid.scroll_up(&(Line(1)..Line(4)), 1),
            1 => grid.scroll_up(&(Line(0)..Line(3)), 2),
            2 => grid.scroll_down(&(Line(0)..Line(4)), 1),
            3 => grid.clear_viewport(),
            4 => grid[Point::new(Line(-1), Column(0))] = cell('!'),
            5 => grid.resize(true, 5, 2),
            6 => grid.resize(true, 5, 4),
            7 => grid.clear_history(),
            8 => grid.update_history(3),
            9 => grid.update_history(7),
            10 => grid.reset_region(Line(-1)..Line(0)),
            _ => grid.scroll_display(Scroll::Top),
        }
        publish(&grid, old, &mut history);
    }
}
