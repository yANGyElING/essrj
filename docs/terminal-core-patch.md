# Terminal core publication patch

`vendor/alacritty_terminal` is the terminal library from
`https://github.com/l0ng-ai/alacritty`, commit
`1276f128fbaa8832cbc66210675cbe8aeb570499` (`0.26.1-dev`). This local patch adds
runtime metadata and shared copy-on-write row storage for publishing immutable
terminal rows without scanning or copying all retained history on every output
batch. The source checkout/global Cargo cache is unchanged. The actual upstream
Apache and MIT license texts are included.

## Public API

```rust
use std::sync::Arc;
use alacritty_terminal::grid::{GridPublicationStamp, Row};
use alacritty_terminal::term::cell::Cell;

// Live row incarnation, stable across moves and ring-buffer rotations.
let row_id: u64 = row.identity();
// Conservative version, incremented before every mutable exposure/operation.
let revision: u64 = row.revision();
// Clone the row's storage handle, without cloning cells.
let cells: Arc<Vec<Cell>> = row.shared_cells();

let stamp: GridPublicationStamp = grid.publication_stamp();
// Public fields:
// stamp.grid_id: u64
// stamp.topology_epoch: u64
// stamp.history_scrolls: u64
// stamp.history_revision: u64
```

`Row::id()` remains an alias for `identity()`. The individual Grid accessors
`identity()`, `topology_epoch()`, `history_scroll_count()`, and
`dirty_history_revision()` also remain available.

A row reset (including reset of an already empty row) assigns a fresh identity;
editing keeps its identity. Clone/clone_from and deserialization create fresh
live identities for grids and rows, so independently mutable copies cannot share
cache keys. Row revisions use local checked integer increments. Atomic identity
allocation occurs only on row/grid creation, reset, clone, and deserialization,
not on individual cell edits. Storage swaps move complete rows without touching
their versions. Mutable indexing, all supported slice ranges, last_mut,
iteration, grow/shrink, append/front append, front split, and reset invalidate a
row conservatively, including no-op mutable accesses. Grid mutable row exposure
also invalidates it before returning the reference.

All metadata is skipped during serialization. Existing Row/Grid content
equality and reference recording formats are unchanged. These identities are
process-local runtime keys, not persistent logical-line identifiers.

## Shared cell storage and cost

`Row<T>` stores `Arc<Vec<T>>`. `shared_cells()` returns a clone of this same Arc,
so initial history publication and history rebuilds acquire handles without
copying every Cell. Publishers must store this handle directly; converting it to
`Arc<[Cell]>` or collecting an iterator reintroduces a full row copy. Capture the
row identity, revision, and shared handle under the same terminal guard. The Arc
contains cells only; row identity/revision are separate values captured by the
publisher and are not changed retroactively.

All mutable cell exposures use `Arc::make_mut` before returning a reference,
slice, or iterator. A shared row clones its cell vector on the first write;
subsequent writes to the now unique vector do not clone cells or allocate row
storage. Repeated publication of an unchanged row reuses the same allocation.
`Row::clone`/`clone_from` create fresh identities but share cells until either row
is edited. Resets also create fresh identities; an already empty row reset and
no-op grow/shrink/empty append retain shared cells while still advancing the
conservative revision. Serde's existing `rc` feature serializes the underlying
vector as the same cell array; recording files retain their previous schema.

COW adds an Arc allocation/control block per physical row, reference-count
operations when acquiring/releasing handles, and a uniqueness check on mutable
cell access. Shared-row mutation costs O(columns) to clone that row; row resizing
can also allocate or move cells. Holding old snapshots retains old versions of
edited rows and any removed rows until their final handles are dropped. A width
reflow can touch and copy all shared rows. This removes the duplicate cell array
for unchanged live/published history, but does not bound retained snapshot memory
or prove end-to-end latency improvements. Initial/rebuild publication still
visits O(history + visible) row metadata/handles; ordinary incremental batches
visit O(visible + retained new history).

`GridCell` itself remains unchanged and does not require `Clone`. Mutable Row
indexing, iteration, and structural methods now require `T: Clone`; Grid cell
mutation, reset/scroll operations, and resize carry the corresponding constraint.
Creation, shared-handle capture, row-only mutable exposure, read-only indexing,
iteration, and storage moves keep their previous generic bounds. Non-Clone
custom cells can still be stored/read, but callers that mutate their cells must
add `Clone`. For generic cells with interior mutability, `Clone` alone cannot
promise immutable values; this contract requires isolated mutable state. The
terminal's `Cell` uses COW for its optional extras and satisfies that contract.
No new unsafe mutable aliasing is introduced.

## Incremental history algorithm

Capture the stamp, dimensions, and rows while holding the same terminal guard.
Publish visible rows by checking `(row.identity(), row.revision())`. Overlay
state (cursor, selection, mode, colors, display offset, etc.) must be captured
separately from this coherent state; the stamp is not a visible-content or
selection revision.

Rebuild history when the grid ID, topology epoch, or history revision changes.
This includes screen switches, geometry/reflow, clear/reset, actual history
capacity reduction, initialization of reference-test history, and direct
mutable exposure/reset/reordering of existing history. Mere history limit
increase, display scrolling, and raw storage compaction do not rebuild retained
history. Main/alternate swaps preserve each live grid's own ID; entering the
alternate screen resets its rows to fresh identities.

Otherwise, let `H` be the current history size and `delta` be the difference
between successive `history_scrolls`. Keep the newest `H - min(delta, H)` rows
from previously published history, discard older rows, and append current grid
rows `Line(-min(delta, H))..Line(0)` in order. Check/acquire the visible screen row
handles as usual. The work to locate/acquire rows is
O(visible + retained new history), independent of the number of unchanged history
rows. The publisher's own index
must likewise support incremental insertion and eviction without full-history
copying.

`history_scrolls` counts cumulative top-origin upward scroll positions, even
when history is already full or disabled. Eviction is thus represented even
when `history_size()` does not change. A top-origin region ending above the
screen bottom **does append history** in this core: fixed bottom rows are
restored by swaps. A region beginning below row zero does not append history;
downward viewport scrolling also leaves history alone. History-region
operations invalidate `history_revision` for a rebuild. Do not infer history
advance from arbitrary viewport movement or row damage.

Counters use checked increments; exhaustion fails instead of silently aliasing
an old cache key. For a consumer comparing stamps across discontinuous
lifecycles, a changed grid identity requires a full rebuild.

## Resize scope

Both generic and ConPTY resize keep the existing behavior and bump the topology
epoch on geometry changes. The existing ConPTY row-anchoring regression tests
remain in the suite. Hidden-primary resize/reflow while alternate is active is
still immediate. Deferring it safely requires preserving the sequence of
geometry operations: intermediate ConPTY height changes can move content into
history and alter cursor anchors, and intermediate width reflow can discard
content at the history limit. The new
`hidden_primary_conpty_resize_sequence_cannot_be_collapsed_to_final_size` test
provides a concrete counterexample: a primary screen with six occupied rows and
a cursor on row three, hidden behind alternate, resized 6 -> 4 -> 6, retains two
history rows and finishes with the cursor on row one. Applying only the final
six-row size retains zero history and leaves the cursor on row three. Thus even
an unchanged final geometry does not justify skipping the intermediate resize.
The safe contract keeps every primary geometry operation in order with its
existing generic/ConPTY semantics. A future deferral must preserve those effects
and subsequent cursor/content operations, and needs independent validation;
this patch does not introduce resize deferral.

## Validation

Run in isolation with the vendored standalone `[workspace]` and its own lock:

```powershell
cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --locked
cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --locked --no-default-features --lib
```

On the current Windows build environment, the default suite passes **163 unit
tests, 45 recorded terminal regressions, and 1 doctest**; the suite without
default features passes **161 unit tests**. Fourteen publication contract tests
cover all row mutable escapes, clone/move/reset identity, history advance and overflow,
top and non-top partial regions, direct history mutation, clear/reset/history
limit, reflow and ConPTY geometry, screen swaps, serialization/equality, and
incremental publication versus full history across 120 mixed output batches.
Eight additional COW tests cover Arc pointer/reference-count reuse, detaching only
the edited row, clone/clone_from isolation, every supported row mutator, empty
recycling, unique writes with unchanged allocation pointers and zero Cell clones,
resize/reflow/history recycling/reset isolation, wide/combining CellExtra
isolation, and the hidden-primary ConPTY resize counterexample.
All versions in the standalone lock also occur in the parent repository lock
(including `home 0.5.12`, which requires Rust 1.88); standalone manifest metadata
retains the upstream declared Rust version. These tests do not establish native
UI latency or GPU/presentation performance. Parent integration must validate the
publisher, root dependency wiring/lock, terminal owner, and actual UI behavior.

## Hidden primary resize worker (R4/R5 follow-up)

This follow-up supersedes the immediate hidden-primary behavior described in
"Resize scope" above. During an active alternate screen, the first changed
geometry transfers the primary `Grid<Cell>` to a dedicated thread. The active
alternate grid stays in `Term` and remains available to render/publication.
`Term` keeps only a 1-row, 2-column placeholder for the inactive grid while the
worker owns the primary; production direct inactive-grid accesses have an
explicit restoration barrier before swap/reset. Tests that need the inactive
primary must call `restore_inactive_grid()` before reading it.

A bounded synchronous channel holds at most 64 pending commands, plus one
currently executing operation. Every committed size is retained in FIFO order,
with the generic/ConPTY policy captured when it is committed. No geometry is
coalesced. History-limit updates are commands in that same FIFO, so later config
changes cannot retroactively change previous resizes. The worker never acquires
the terminal lock and owns its grid exclusively; there is no unsafe aliasing.
Ordinary primary-screen resize remains synchronous with its previous semantics.

Leaving alternate or resetting waits for all preceding commands and retrieves
the final primary before any following primary output/cursor operation. This
barrier can block the terminal/parser owner. A full queue also backpressures that
owner rather than losing committed geometry; this is a sustained overload
limitation, not a latency guarantee. The application's UI must continue using
published snapshots and must not synchronously wait for that owner. UI snapshot
routing and real Windows latency/250ms convergence remain parent integration
work; this core change does not establish those performance requirements.

The thread is created lazily and reused across screen cycles (one per Term that
has needed hidden-primary resize). Idle workers block on channel receive, with
no polling. Dropping Term closes its sender without joining. The worker drains
the bounded queue and drops any retained large primary grid on its own thread;
when restored, that grid is again owned by Term. An inactive idle worker exits on
channel disconnection. Grid/Row serialization, protocol, dependency pins and
license texts are unchanged.

Nine added tests compare every retained primary cell, geometry, history,
display offset, current/saved cursor against synchronous Grid resize, including
ConPTY 6 -> 4 -> 6, generic/ConPTY width and height cycles, wide/combining cells,
config/history changes during alternate, protocol exit, repeated screen cycles,
reset, 1024 committed resizes, bounded full-queue retention, worker reuse and
reclamation, nonblocking Term drop, and ordinary primary resize. With the hidden
worker deliberately held and 100,000 retained history rows, the default debug
test measured **38.8 microseconds** (full suite) and **25.3 microseconds**
(final focused rerun) for active alternate resize + input +
renderable-content traversal; these are synthetic CPU samples, not UI or
presentation benchmarks. After release, the final primary matches the
synchronous reference including all retained cells and cursor state.

Final validation for this follow-up:

- `cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --locked`:
  172 unit tests, 45 recorded regressions and 1 doctest passed.
- `cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --locked --no-default-features`:
  170 unit tests and 1 doctest passed (recorded serde regressions are disabled).
- After strengthening the post-exit saved-cursor/output comparison, focused
  `inactive_resize` reruns passed all 9 tests with both default and no-default
  features; production code was unchanged after the full suites.

## Immutable snapshot search adapter

`Row::from_shared_cells`, `Grid::from_shared_rows`, and
`Term::from_search_rows` construct read-only search input from `Arc<Vec<Cell>>`
rows in logical order, oldest history first and bottom screen row last. Storage
reverses row handles into its bottom-origin physical order. It allocates row
metadata/handles, never blank full-history cell vectors or copies of source
Cells. Ancillary Term state starts with a constant-size bootstrap grid, then
installs the search grid, dimensions and source mode. Only read APIs should be
used on this adapter; it is not an authoritative mutable terminal.

The application acquires one published snapshot on the UI, builds this adapter
on the background executor, and uses the existing `RegexSearch` and
`Term::search_next` behavior for wide cells, wrapped lines and regex boundaries.
Search no longer occupies the publication owner's ordered command queue or
locks the live Term. Selection clearing and navigation remain ordered control
commands. Navigation checks the captured viewport epoch; output rescans retain
the 120 ms debounce with four windows (480 ms) of maximum deferral.

Adapter grid/row identities are fresh and must never validate published search
results. Results carry the original snapshot's content tuple and endpoint row
identity/revision stamps, then rebase by cumulative scroll and reject changed
or evicted endpoints and changed topology before presentation. Superseding or
closing a query drops its foreground task and sets its cancellation flag;
dropping the view also signals cancellation through the search task guard.
A per-pane execution gate permits only one synchronous regex traversal at a
time; canceled waiters exit before constructing their row index. The current
query can wait for the previous traversal without occupying the model queue.
Background work checks cancellation while acquiring each row handle and between
`search_next` calls. A single `search_next` call, including a no-match traversal,
can run to completion before cancellation is observed. This is a cancellation
latency limitation, not a live Term lock or owner queue dependency.

Validation for this search follow-up:

- `cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --locked --lib`:
  172 passed.
- `cargo test --manifest-path vendor/alacritty_terminal/Cargo.toml --locked --no-default-features --lib`:
  170 passed.
- `cargo test -p tty7 --bin tty7-app terminal:: -- --test-threads=2`:
  923 passed with the final production implementation.
- After strengthening cancellation and owner-retirement/drop assertions,
  `cargo test -p tty7 --bin tty7-app terminal::search:: -- --test-threads=2`:
  56 passed. No production code changed between these two application runs.

The new tests verify original row stamps, immutable history search completion
while holding the live Term lock, shared Arc identity for every adapter row,
edit/eviction/geometry rejection, cancellation between matches, retained input
after owner retirement and live Term drop, and ordered core scroll/selection
completion while search is paused after its first actual match. The paused
control test exercises publication-owner controls, not GPUI wheel/selection
routing. No end-to-end performance measurement is claimed.
