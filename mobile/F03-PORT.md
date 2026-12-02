# F03 fork port

Base: `a5b16411bd9c6eb1c760d7d5d8af8e15989a32fc` (`sync/f03`).

- Source: `24cf458e3bd494884a265d48f54e3c2afb5532f1`. Applied the binary-inclusive patch for the new mobile app, mobile protocol/client, and gateway paths. Kept the upstream pairing wire format, iroh identity and transport, device state layout, terminal drawing on the phone, and raw replay/output frames.
- Follow-up: `c84f761783db31118cdd151f893a0834163d8af2`. Applied the mobile protocol `FrameReader` patch as-is; adapted the four call sites (control/pane on each side) to the original wire vocabulary without later file operations.
- Reviewed `fd8d1d4a705007fd9fdd733a366544adde7c68bd` but did not import it: it fixes server-side drawing through `Mirror`, introduced by `3990a057`. F03 retains the original raw replay rendered by xterm. A real-PTY test checks that pre-existing output is replayed; this does not claim equivalent first-paint behavior on a slow phone connection.
- The existing fork has `Observe`, `SendInput` with ACK, `MachineGet`, `AgentStates` and tab-display helpers. There are **no changes** to `tty7-core`, `tty7-server`, desktop code, settings, ask or F04. Gateway tree compatibility maps the fork's task title directly and maps fork-only agent `Error` to the original wire's `Done` status.
- The gateway starts via CLI only, and serves existing local panes. New-tab and routed-pane requests are denied; the app does not offer them or a size lease. Legacy wire tags are retained for compatibility. No Files, structured ask, release pipeline, or daemon transplant.
- Revocation extends upstream per-open admission with connection-level grant checks (100 ms polling) and another grant check before dispatching queued input. Existing authorized streams are closed, and re-pairing generates a different grant. Already dispatched writes and frames buffered before closure cannot be recalled. Pairing and device mutations are serialized across processes; one offer cannot be spent by two concurrent requests.
- Root Cargo lock resolved with the fork workspace (iroh 1.5.0 instead of source root 1.3.0); the standalone Tauri lock is unchanged (iroh 1.2.0).

## Verified on Windows

- `cargo test --offline --locked -p tty7-gateway -p 'tty7-mobile-*'`: 14 gateway unit, 3 bridge, 1 real-pane, and 10 protocol tests passed. Real iroh over loopback, a temporary config, the production backend and a temporary ConPTY verified denial before pairing; real tree and raw replay; two ordered input writes and output; desktop resize while observed; cross-process CLI revoke cutting the active control and pane streams; denial on a fresh connection; and the desktop pane staying alive. mDNS was not run; the ignored daemon fixture is executed as a subprocess by the real-pane test.
- `cargo test --offline --locked -p tty7-core --lib` against an isolated `TTY7_CONFIG_DIR`: 1513 passed, 5 ignored. `daemon::server::tests::isolated_hibernate_replays_a_stopped_shell_into_a_new_pty` run separately with `--ignored --exact`: passed.
- `npm run build` under `mobile` (TypeScript and Vite only) and `cargo check --locked --manifest-path mobile/src-tauri/Cargo.toml` for Windows: passed. No Android/iOS bundle was built. Real-device QR, keyboard/IME, camera permission, LAN mDNS and relay behavior are not verified.
