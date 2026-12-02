# tty7 mobile

Watch and drive your desktop's tty7 panes and agents from a phone.

```
phone (Tauri: WebView + Rust)  ──iroh──▶  tty7-gateway  ──local sockets──▶  tty7 server
   xterm.js ◀─ raw bytes ─ tty7-mobile-client          (crates/tty7-gateway)
```

- **Transport**: [iroh](https://iroh.computer). The phone dials the desktop by public key.
  Connections hole-punch to a direct path when the network allows and fall back to a relay
  when it doesn't. Either way they're end-to-end encrypted. No port forwarding, no VPN.
- **Protocol**: `crates/tty7-mobile-proto`. The phone never speaks the daemon's own
  protocols. The gateway exposes a small vocabulary: pair, a live tree of workspaces, tabs,
  panes and agent status, and one stream per open pane.
- **Panes are observed, not attached.** A phone never takes a pane away from the desktop
  window showing it. Keystrokes go in beside the observer (`SendInput`). The terminal keeps
  the desktop's size, and the app shrinks the font to fit the width.
- **Auth**: the gateway verifies the phone's iroh identity and requires a one-time
  pairing code, valid for 10 minutes by default. Revocation denies fresh requests
  and closes already-authorized connections. Keystrokes already delivered to the
  PTY cannot be undone.
- **Scope**: existing local panes only; no phone-side tab creation, resize, remote
  routing, Files, or structured ask. The desktop remains the controller.

## Run it

Open a pane in tty7, then run the standalone gateway under the same account and
`TTY7_CONFIG_DIR` as that daemon. For an isolated trial, give the daemon and both
commands the same **new, private** `TTY7_CONFIG_DIR`; do not use your live profile.

```sh
cargo run --locked -p tty7-gateway -- serve    # keep this running
cargo run --locked -p tty7-gateway -- pair     # prints a QR code + tty7pair:…
cargo run --locked -p tty7-gateway -- devices  # lists paired phones
cargo run --locked -p tty7-gateway -- revoke '<device-name-or-id-prefix>'
```

The gateway is opt-in: no new desktop setting or daemon autostart. A paired
phone can run commands in an exposed pane, so pair only a trusted device.

### The app on the desktop (fastest loop)

Tauri builds the same app for macOS, which is the quickest way to work on the UI:

```sh
cd mobile
npm install
npm run tauri dev
```

Paste the `tty7pair:` code and tap **Pair**.

### iOS

Needs the full Xcode, not just the Command Line Tools, plus an Apple developer account to
run on a device.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cd mobile
npm run tauri ios init       # once: generates src-tauri/gen/apple
npm run tauri ios dev        # simulator, or pick a connected device
```

### Android

Needs Android Studio's SDK and NDK, with `ANDROID_HOME` and `NDK_HOME` set.

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cd mobile
npm run tauri android init
npm run tauri android dev
```

### Without a phone

`crates/tty7-mobile-client/examples/probe.rs` is a phone in a shell. It pairs, prints the
tree, and times keystroke echo on a pane:

```sh
cargo run -p tty7-mobile-client --example probe -- pair '<code>'
cargo run -p tty7-mobile-client --example probe -- tree
cargo run -p tty7-mobile-client --example probe -- type 1 'echo hi'
```

## Finding the computer again

A pairing code carries the gateway's addresses at the time it was made. Those
stay good across restarts: `serve` listens on the same UDP port every time
(`<config dir>/mobile/port`, a fresh one only if it is taken). When they go stale
anyway — a new DHCP lease, a new IPv6 prefix — the phone looks the gateway up by
key: through n0's relay and DNS where those are reachable, and by mDNS
(`_tty7._udp`) on the same local network where they are not.

mDNS needs the OS's local-network permission on both ends. On macOS that belongs
to whatever launched the gateway (your terminal), and it answers "Allow … to find
devices on local networks" once. On iOS the app declares it in
`src-tauri/Info.ios.plist`. Without it, known addresses and the relay still work.

## Not done yet

- **Device validation.** The app supports QR scanning or pasting the code; the
  iOS/Android flows still need real-device validation here.
- **Push notifications** when an agent starts waiting. The gateway sees the status change,
  but APNs/FCM delivery needs a small native plugin and a push relay.
- **Keychain / Keystore** for the phone's key. It lives in the app's private data
  directory today.
- **A self-hosted iroh relay** for production, instead of n0's public ones.
