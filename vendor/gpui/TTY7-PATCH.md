# tty7 clipboard tickets

Source: `l0ng-ai/zed`, commit `ece710e365575bc08656c4a8d20488769b2de9a6` (`crates/gpui` and `crates/gpui_linux`). The repository Cargo patches route both upstream GPUI references and the fork's GPUI references to this single copy. Standalone manifests resolve the original workspace dependencies without editing Cargo's global checkouts. Cargo.lock keeps those git dependencies at the fixed fork revision.

Changes to `gpui`:

- `App::write_to_clipboard` advances a per-App write epoch, so every pane, UI component, OSC handler and image writer invalidates older async copy tickets through the common entry point. Accepted async copies also call `App::invalidate_clipboard_writes`, ordering pending copies across panes before any one of them writes; refused copies preserve the prior ticket.
- `App::clipboard_write_epoch` reads that epoch without cloning payloads.
- `Platform::clipboard_change_marker` / `App::clipboard_change_marker` expose a nonblocking external change ticket; the default backend implementation returns `None`.

Changes to `gpui_linux`:

- Wayland increments a ticket for every `wl_data_device.selection` offer, including replacement/clearing. Keyboard focus departure also advances it because compositors need not publish clipboard changes while the client lacks focus.
- X11 subscribes the existing clipboard service connection to XFixes selection changes, including the same owner asserting new contents. The service thread advances an atomic ticket; the UI reads only that atomic. Extension setup runs once during clipboard initialization. `None` reports an unavailable/stopped XFixes tracker.
- No marker operation reads, requests, hashes or copies clipboard text/image bytes.

Windows and macOS use their native `GetClipboardSequenceNumber` and `NSPasteboard.changeCount` in tty7's copy guard, combined with the common App epoch. Test builds use a mock platform ticket and GPUI's mock clipboard; they never touch the real system clipboard.

Remaining verification: the Windows host cannot compile/run the Linux or macOS backend. X11 without a live XFixes tracker exposes no external ticket; the App epoch still guards application writes but cannot protect external replacements on that backend. Clipboard write and platform event delivery are not an atomic OS compare-and-set transaction. Keep these limits explicit until supported-platform compilation and event ordering validation are available.
