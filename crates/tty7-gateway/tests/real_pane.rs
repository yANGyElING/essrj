//! Loopback iroh, the production gateway backend, and a disposable daemon/PTY.
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use iroh::{Endpoint, endpoint::presets};
use tty7_core::client::{ControlClient, PaneClient};
use tty7_core::daemon::control::{ControlHello, ControlRequest, PaneSeed, ReplyOk};
use tty7_core::daemon::protocol::{ShellSpec, WinSize};
use tty7_gateway::{daemon::Daemon, serve, state::State};
use tty7_mobile_client::{Host, PaneItem, PaneReader, Session};
use tty7_mobile_proto::{ALPN, ControlEvent, PairCode};

const WAIT: Duration = Duration::from_secs(20);

#[test]
#[ignore = "child process for loopback_real_pane"]
fn daemon_fixture() {
    let path = std::env::var_os("F03_TEST_DAEMON_DIR").expect("fixture directory");
    tty7_core::core::config::set_config_dir(path.into());
    tty7_core::daemon::server::run_daemon().unwrap();
}

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn output_contains(reader: &mut PaneReader, marker: &str) {
    tokio::time::timeout(WAIT, async {
        let mut out = Vec::new();
        while let Some(item) = reader.next().await.unwrap() {
            if let PaneItem::Output(bytes) = item {
                out.extend(bytes);
                if String::from_utf8_lossy(&out).contains(marker) {
                    return;
                }
            }
        }
        panic!(
            "pane closed before {marker}: {}",
            String::from_utf8_lossy(&out)
        );
    })
    .await
    .expect("waiting for real PTY output");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_real_pane() {
    tokio::time::timeout(Duration::from_secs(90), scenario())
        .await
        .expect("integration timeout");
}

async fn scenario() {
    let dir = tempfile::tempdir().unwrap();
    tty7_core::core::config::set_config_dir(dir.path().to_owned());
    let mut daemon = Fixture(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "daemon_fixture"])
            .env("F03_TEST_DAEMON_DIR", dir.path())
            .env("TTY7_CONFIG_DIR", dir.path())
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let local = PaneClient::local();
    let deadline = std::time::Instant::now() + WAIT;
    while local.version().is_err() {
        assert!(daemon.0.try_wait().unwrap().is_none(), "daemon exited");
        assert!(std::time::Instant::now() < deadline, "daemon did not start");
        std::thread::sleep(Duration::from_millis(25));
    }
    let ctl = ControlClient::connect(&ControlHello::host_rpc("f03-fixture", "f03-test")).unwrap();
    let ReplyOk::WorkspaceTree(ws) = ctl
        .request(ControlRequest::WorkspaceCreate {
            name: Some("F03 test".into()),
            workspace: None,
        })
        .unwrap()
    else {
        panic!("workspace reply");
    };
    let size = WinSize {
        cols: 100,
        rows: 28,
        cell_w: 8,
        cell_h: 16,
    };
    #[cfg(windows)]
    let (program, args, first, second) = (
        "cmd.exe",
        vec!["/d".into(), "/q".into()],
        "echo F03-^",
        "PTY-INPUT\r",
    );
    #[cfg(not(windows))]
    let (program, args, first, second) = ("/bin/sh", vec![], "printf 'F03-%s\n' ", "PTY-INPUT\n");
    let shell = ShellSpec {
        program: program.into(),
        args,
        args_are_tty7_defaults: false,
    };
    let mut desktop = local
        .spawn(
            Some(dir.path().to_owned()),
            size,
            Some(shell.clone()),
            Some(ws.id.to_string()),
            Some(ws.id.to_string()),
        )
        .unwrap();
    let pane = desktop.pane_id();
    let reply = ctl
        .request(ControlRequest::TabCreate {
            workspace: ws.id,
            at: None,
            pane: PaneSeed {
                pane,
                cwd: None,
                ssh_spec: None,
                agent: None,
                shell: Some(shell),
            },
            tab: None,
        })
        .unwrap();
    assert!(matches!(reply, ReplyOk::TabTree(_)), "{reply:?}");
    #[cfg(windows)]
    desktop.input(b"echo F03-^REPLAY\r").unwrap();
    #[cfg(not(windows))]
    desktop
        .input(
            b"printf 'F03-%s\n' REPLAY
",
        )
        .unwrap();
    desktop.set_recv_timeout(Some(WAIT)).unwrap();
    let mut replay = Vec::new();
    while !String::from_utf8_lossy(&replay).contains("F03-REPLAY") {
        if let tty7_core::daemon::protocol::DaemonMsg::Output(bytes) = desktop.recv().unwrap() {
            replay.extend(bytes);
        }
    }
    let state = State::open(dir.path().join("mobile")).unwrap();
    let cfg = |e: iroh::endpoint::Builder| {
        e.clear_ip_transports()
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
    };
    let gateway = cfg(Endpoint::builder(presets::Minimal))
        .secret_key(state.secret_key().unwrap())
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap();
    let phone = cfg(Endpoint::builder(presets::Minimal))
        .bind()
        .await
        .unwrap();
    let server = tokio::spawn(serve::run(
        gateway.clone(),
        state.clone(),
        Arc::new(Daemon::default()),
    ));
    let host = Host {
        id: gateway.id().to_string(),
        name: "F03 test".into(),
        relay: None,
        addrs: gateway
            .bound_sockets()
            .iter()
            .map(ToString::to_string)
            .collect(),
    };
    let denied = Session::connect(&phone, &host).await.unwrap();
    assert!(
        denied
            .pane(None, pane)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("not paired")
    );
    assert!(
        denied
            .control()
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("not paired")
    );
    denied.close();
    let code = PairCode {
        host_id: host.id.clone(),
        host_name: host.name.clone(),
        relay: None,
        addrs: host.addrs.clone(),
        secret: state.open_pairing(60).unwrap(),
    }
    .encode();
    let host = tty7_mobile_client::pair(&phone, &code, "F03 fixture")
        .await
        .unwrap();
    let session = Session::connect(&phone, &host).await.unwrap();
    let (_requests, mut tree) = session.control().await.unwrap().split();
    let Some(ControlEvent::Tree(tree_view)) = tree.next().await.unwrap() else {
        panic!("expected real tree");
    };
    assert!(
        tree_view
            .workspaces
            .iter()
            .flat_map(|ws| &ws.tabs)
            .flat_map(|tab| &tab.panes)
            .any(|p| p.id == pane)
    );
    let (mut keys, mut screen) = session.pane(None, pane).await.unwrap();
    output_contains(&mut screen, "F03-REPLAY").await;
    assert!(session.pane(Some("not-local"), pane).await.is_err());
    keys.input(first.as_bytes()).await.unwrap();
    keys.input(second.as_bytes()).await.unwrap();
    output_contains(&mut screen, "F03-PTY-INPUT").await;
    // Desktop can still resize while the observer is attached.
    desktop.resize(WinSize { cols: 106, ..size }).unwrap();
    loop {
        if matches!(
            screen.next().await.unwrap(),
            Some(PaneItem::Event(tty7_mobile_proto::PaneEvent::Size {
                cols: 106,
                ..
            }))
        ) {
            break;
        }
    }
    let revoke = Command::new(env!("CARGO_BIN_EXE_tty7-gateway"))
        .args(["revoke", &phone.id().to_string()])
        .env("TTY7_CONFIG_DIR", dir.path())
        .output()
        .unwrap();
    assert!(
        revoke.status.success(),
        "{}",
        String::from_utf8_lossy(&revoke.stderr)
    );
    assert!(state.devices().unwrap().is_empty());
    tokio::time::timeout(WAIT, async {
        while !session.is_closed() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(keys.input(b"echo F03-REVOKED\r").await.is_err());
    // QUIC may deliver an already buffered frame before reporting closure.
    tokio::time::timeout(WAIT, async {
        while let Ok(Some(_)) = screen.next().await {}
        while let Ok(Some(_)) = tree.next().await {}
    })
    .await
    .expect("revocation must end both existing streams");
    assert!(
        local
            .list()
            .unwrap()
            .iter()
            .any(|p| p.pane_id == pane && p.alive)
    );
    let fresh = Session::connect(&phone, &host).await.unwrap();
    assert!(
        fresh
            .control()
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("not paired")
    );
    assert!(
        fresh
            .pane(None, pane)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("not paired")
    );
    desktop.kill().unwrap();
    phone.close().await;
    gateway.close().await;
    server.abort();
}
