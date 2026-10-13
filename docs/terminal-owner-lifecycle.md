# Terminal owner and connection lifecycle

`RemoteTerminal` holds the UI-facing handle for one connection. Its reader parses daemon frames, the publication worker executes accepted terminal jobs and captures immutable snapshots, and `LinkWriter` owns socket writes. UI resize and relink never wait for the old connection's `Term` mutex.

## Geometry ordering

For a daemon advertising `FEATURE_RESIZE_ECHO`, `ClientMsg::Resize` is queued immediately. The reader flushes all preceding `Output` bytes before applying each `DaemonMsg::Size`, then parses following bytes with that geometry. Replay uses the same boundaries. An already committed Size frame must not be dropped, even when its dimensions match a later requested size: ConPTY's primary-grid 6 → 4 → 6 row movement differs from keeping six rows throughout.

For an old daemon or a route without the advertised echo, the UI stages the full `(cols, rows, cell_w, cell_h)` in `LegacyResize`. There is at most one queued/running owner job (or its retained retry closure) and one latest pending request. The accepted job takes the latest pending request only after obtaining the Term mutex. Requests replaced before that point have not committed. A request already taken must complete; a newer request occupies the pending slot until the completion's publication wakeup renders the current layout again.

The owner resizes Term before queuing the corresponding PTY Resize, while still holding the grid mutex. A child responding immediately to the PTY's new width therefore cannot parse into the previous grid. The sender clone carries the original per-link `InputLoss` and uses the existing byte backlog bound and oversize-paste accounting.

`PublishedTerminal::enqueue_with_result` is nonblocking. `Full` returns the original closure, which the terminal retains and retries on the next render/publication wakeup. It does not create a retry thread or run an idle polling loop. A retired publication cancels that connection's work. Completion is consumed without waiting.

Deduplication compares cell dimensions as well as row/column dimensions. Identical requested geometry is checked against actual grid geometry with a nonblocking try-lock after outstanding work completes. A late daemon Size/replay that moves the grid away generates a publication wakeup; that render reasserts the existing layout without requiring another user gesture. Echo routes retain their existing echo grace and resend behavior for missing responses.

## Relink ownership

Adoption first retires the old publication and reader, then advances the UI event generation. This does not acquire the old Term mutex or join the reader. A fresh Term is constructed from the current cached terminal options and the adopted geometry. Its own listener, its reader, its writer, and its publication notifier all retain the new immutable generation.

Every mutable connection signal receives a fresh container: cwd, shell/prompt state, remote context, agent and session state, auth prompts, SSH phase, running command, shell mode flags, ConPTY knowledge, exit flags, image store, clipboard queue and clipboard busy flag. Metadata values are copied as relink baselines. The session's cold-attach replay flag is cleared, so a replay against an existing view preserves live status edges. Palette and SSH endpoint/user information stay with the pane. Exit flags and transient clipboard/image state start fresh.

Old readers, deferred image decoders, publication jobs and senders retain only the old containers. Even a producer already past its quit check can mutate only old state. A stale Term listener cannot send protocol/clipboard/exit events into the replacement generation. The publication slot and replay-suppression flag also belong to the connection, so stale callbacks cannot refresh or suppress the new publication.

The UI image owner must drain the old image store's `take_for_release()` into its atlas eviction list before replacing the store. New decoded frames arriving in the old store cannot be painted by the new connection. Old Term/snapshot destruction is handled by the separate retirement mechanism; relink does not synchronously reset the old grid.

## Regression coverage

`remote::owner_lifecycle_tests` covers held-Term UI resize return, latest unsent dimensions and DPI bytes, committed-versus-pending request ordering, no PTY Resize before grid completion, full queue recovery, publication-driven repair after late replay, missing/late echo ordering and DPI, and adoption while an old parser is blocked. The Windows case pins primary-screen 6 → 4 → 6 row movement through committed reader Size frames using the production ConPTY resize configuration. The relink test also resumes old signal/image mutations, input-loss and Term protocol callbacks and verifies that only the new connection's protocol responses and clipboard events remain live.

Existing replay and Windows socket tests continue to cover large/split replay, real daemon pane reattachment, alternate-screen replay state and silent old peers. These correctness tests are not GPU presentation or latency certification.

## UI command generation and gesture ownership

Model result receivers carry their connection generation. The UI removes retired receivers before checking an empty result channel or admitting another command. Adoption and physical input/collection synchronize the mutable generation: only a generation change clears deferred-input counters, delivery tickets and retired selection gestures. A callback checks its captured generation before decrementing a counter or acknowledging delivery; delivery ticket numbers continue increasing across adoption.

Publication jobs and snapshot capture acquire Term with a cancellation-aware try-lock loop. Contention on actual pending work uses a condition-variable wait with 1–8 ms adaptive timeouts; retirement closes the command channel and immediately notifies this wait. With no work, the worker blocks on its command receiver. The retirement regression keeps the old Term locked until the canceled result channel closes.

A publication includes a raw Selection clone alongside its expanded range and rows from the same acquisition. Shift extension preserves its original type, fixed anchor and side. Simple/Block previews clone this selection and update its moving anchor; Semantic/Lines retain pending owner expansion for copy. The core exposes the original anchors without normalizing them and a dimensions-only fixed-anchor rebasing helper.

A left pointer press creates a shared gesture route guard. Its initial presentation decision uses the published mode and Shift, and the ordered owner press sets the authoritative route. Selection autoscroll and viewport commands consult this same guard. Reported drags cannot move history, while Shift-local drags can project scrolling during owner contention. A late route result only clears a gesture with the same guard; middle/right presses do not clear a left selection. Local ownership cleanup is queued after copy-on-select.

Each reported button retains its press encoding and last encodable coordinates. Legacy release/focus cleanup outside the 223-cell limit falls back to those coordinates; SGR keeps actual coordinates. Real release uses current modifiers with the captured wire encoding, while focus cleanup uses the press modifiers. Failed out-of-range presses acquire no reported ownership, and completed cleanup emits no duplicate release.

New regressions: `rv9_relink_delivers_new_input_while_old_term_stays_locked`, `rv10_shift_preview_preserves_original_selection_anchors`, `rv11_reported_drag_cannot_autoscroll_held_owner`, and `rv12_mouse_release_outside_legacy_bounds_uses_last_encodable_cell`. Validation logs are under `target/tmp/rv9-12-*`; final verification status is reported by the delegated worker separately. Input queue/backlog policy and GPU/native-clock changes are outside this slice.
