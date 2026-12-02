//! The gateway proper: accept phones over iroh, check who they are, and bridge
//! each stream they open to the daemon.
//!
//! The daemon's client library is blocking — one thread per connection, the
//! same model as the daemon itself — so every stream gets a thread for its
//! daemon side and a tokio task for its phone side, joined by a channel. The
//! channels are bounded: a phone that stops reading stalls its own thread, and
//! through it only its own daemon connection, never the gateway.

use std::io;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::Endpoint;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc;
use tty7_core::core::cli_agent::{AgentSessionState, CLIAgent};
use tty7_core::core::machine::Machine;
use tty7_core::daemon::control::PaneAgentState;
use tty7_core::daemon::protocol::DaemonMsg;
use tty7_mobile_proto::{
    ControlEvent, ControlRequest, Frame, FrameReader, Open, OpenReply, PROTOCOL_VERSION, PaneEvent,
    Tree, read_frame, write_bytes, write_msg,
};

use crate::state::State;
use crate::tree;

/// How often the tree is re-read while a phone is watching it. Agent status
/// has no event on the control socket yet, so this is also how quickly a
/// "waiting for you" reaches the phone.
const TREE_POLL: Duration = Duration::from_secs(1);
/// How long a new stream has to say what it is for.
const OPEN_WAIT: Duration = Duration::from_secs(10);
/// How often a pane's reader thread looks up from the daemon to check whether
/// the phone is still there.
const FEED_TICK: Duration = Duration::from_millis(500);
/// Output chunks in flight per pane before the reader thread waits.
const PANE_BACKLOG: usize = 256;
/// A wrong pairing secret costs this long, which with single-use offers makes
/// guessing pointless as well as hopeless.
const PAIR_FAILURE_DELAY: Duration = Duration::from_secs(2);

/// What the gateway needs from the machine it serves. The daemon is the real
/// one; tests stand in a fake so they can drive the bridge without a PTY.
pub trait Backend: Send + Sync + 'static {
    fn hostname(&self) -> String;
    fn snapshot(&self) -> io::Result<(Machine, Vec<PaneAgentState>)>;
    fn observe(&self, pane_id: u64) -> io::Result<Box<dyn PaneFeed>>;
    fn send_input(&self, pane_id: u64, bytes: &[u8]) -> io::Result<()>;
}

/// A read-only view onto one pane's output, as the daemon sends it.
pub trait PaneFeed: Send {
    /// The next message, or `Ok(None)` if none arrived within `wait`.
    fn recv(&mut self, wait: Duration) -> io::Result<Option<DaemonMsg>>;
}

pub async fn run(endpoint: Endpoint, state: State, backend: Arc<dyn Backend>) {
    while let Some(incoming) = endpoint.accept().await {
        let state = state.clone();
        let backend = backend.clone();
        tokio::spawn(async move {
            match incoming.await {
                Ok(conn) => serve_connection(conn, state, backend).await,
                Err(e) => log::debug!("mobile gateway: handshake failed: {e}"),
            }
        });
    }
}

// A revoke followed by a re-pair must not revive old streams.
#[derive(Clone)]
struct Grant {
    state: State,
    peer: String,
    generation: String,
}

impl Grant {
    fn get(state: &State, peer: &str) -> Option<Self> {
        let device = state
            .devices()
            .ok()?
            .into_iter()
            .find(|device| device.id == peer)?;
        Some(Self {
            state: state.clone(),
            peer: peer.to_owned(),
            generation: device.generation,
        })
    }

    fn valid(&self) -> bool {
        Self::get(&self.state, &self.peer)
            .is_some_and(|current| current.generation == self.generation)
    }
}

async fn serve_connection(conn: Connection, state: State, backend: Arc<dyn Backend>) {
    let peer = conn.remote_id().to_string();
    let authorized = Arc::new(Mutex::new(Grant::get(&state, &peer)));
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut streams = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if authorized.lock().unwrap().as_ref().is_some_and(|grant| !grant.valid()) {
                    conn.close(1u32.into(), b"pairing revoked");
                    return;
                }
            }
            _ = streams.join_next(), if !streams.is_empty() => {},
            stream = conn.accept_bi() => {
                let Ok((send, recv)) = stream else { return; };
                let (peer, state, backend, authorized) = (peer.clone(), state.clone(), backend.clone(), authorized.clone());
                streams.spawn(async move {
                    if let Err(e) = serve_stream(&peer, send, recv, state, backend, authorized).await {
                        log::debug!("mobile gateway: stream from {}: {e}", short(&peer));
                    }
                });
            }
        }
    }
}

async fn serve_stream(
    peer: &str,
    mut send: SendStream,
    mut recv: RecvStream,
    state: State,
    backend: Arc<dyn Backend>,
    authorized: Arc<Mutex<Option<Grant>>>,
) -> io::Result<()> {
    let open: Open = match tokio::time::timeout(OPEN_WAIT, read_frame(&mut recv)).await {
        Ok(Ok(Some(frame))) => frame.msg()?,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "no Open")),
    };
    let ok = OpenReply::Ok {
        host: backend.hostname(),
        version: PROTOCOL_VERSION,
    };

    if let Open::Pair {
        secret,
        device_name,
    } = open
    {
        if state
            .pair_device(&secret, peer, &device_name)
            .map_err(io::Error::other)?
        {
            log::info!("mobile gateway: paired {device_name} ({})", short(peer));
            write_msg(&mut send, &ok).await?;
        } else {
            tokio::time::sleep(PAIR_FAILURE_DELAY).await;
            write_msg(
                &mut send,
                &denied("that pairing code is used up or expired"),
            )
            .await?;
        }
        finish(send).await;
        return Ok(());
    }
    let grant = {
        let mut known = authorized.lock().unwrap();
        if known.is_none() {
            *known = Grant::get(&state, peer);
        }
        known.clone().filter(Grant::valid)
    };
    let Some(grant) = grant else {
        write_msg(
            &mut send,
            &denied("this phone is not paired with this machine"),
        )
        .await?;
        finish(send).await;
        return Ok(());
    };
    match open {
        Open::Pair { .. } => unreachable!("handled above"),
        Open::Control => {
            write_msg(&mut send, &ok).await?;
            control_stream(send, recv, backend).await
        }
        Open::NewTab { .. }
        | Open::Pane {
            machine: Some(_), ..
        } => {
            write_msg(
                &mut send,
                &denied("this gateway serves existing local panes only"),
            )
            .await?;
            finish(send).await;
            Ok(())
        }
        Open::Pane {
            pane_id,
            machine: None,
        } => {
            let feed = {
                let backend = backend.clone();
                tokio::task::spawn_blocking(move || backend.observe(pane_id))
                    .await
                    .map_err(io::Error::other)?
            };
            match feed {
                Ok(feed) => {
                    write_msg(&mut send, &ok).await?;
                    pane_stream(pane_id, feed, send, recv, backend, grant).await
                }
                Err(e) => {
                    write_msg(&mut send, &denied(&e.to_string())).await?;
                    finish(send).await;
                    Ok(())
                }
            }
        }
    }
}

fn denied(reason: &str) -> OpenReply {
    OpenReply::Denied {
        reason: reason.to_string(),
    }
}

async fn finish(mut send: SendStream) {
    let _ = send.finish();
    // Give the peer a moment to read the last frame before the stream is
    // dropped, which would otherwise reset it and lose the reply.
    let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
}

async fn control_stream(
    mut send: SendStream,
    recv: RecvStream,
    backend: Arc<dyn Backend>,
) -> io::Result<()> {
    let (events_tx, mut events) = mpsc::channel::<ControlEvent>(4);
    let (refresh_tx, refresh_rx) = std_mpsc::sync_channel::<()>(1);
    std::thread::Builder::new()
        .name("gateway-tree".into())
        .spawn(move || watch_tree(backend, events_tx, refresh_rx))?;

    let mut frames = FrameReader::new(recv);
    loop {
        tokio::select! {
            frame = frames.next() => match frame? {
                Some(frame) => match frame.msg::<ControlRequest>()? {
                    ControlRequest::Refresh => {
                        let _ = refresh_tx.try_send(());
                    }
                },
                None => return Ok(()),
            },
            event = events.recv() => match event {
                Some(event) => write_msg(&mut send, &event).await?,
                None => return Ok(()),
            },
        }
    }
}

/// Re-reads the tree every [`TREE_POLL`] and sends it when it changed, or at
/// once when the phone asks. Ends when the phone's side of the stream does.
fn watch_tree(
    backend: Arc<dyn Backend>,
    events: mpsc::Sender<ControlEvent>,
    refresh: std_mpsc::Receiver<()>,
) {
    let host = backend.hostname();
    let mut last: Option<Tree> = None;
    let mut failing = false;
    let mut forced = true;
    loop {
        if events.is_closed() {
            return;
        }
        let event = match backend.snapshot() {
            Ok((machine, agents)) => {
                failing = false;
                let tree = tree::build(&host, &machine, &agents);
                if forced || last.as_ref() != Some(&tree) {
                    last = Some(tree.clone());
                    Some(ControlEvent::Tree(tree))
                } else {
                    None
                }
            }
            // Said once per outage, not once a second.
            Err(e) if !failing => {
                failing = true;
                last = None;
                Some(ControlEvent::Error {
                    message: server_down(&host, &e),
                })
            }
            Err(_) => None,
        };
        if let Some(event) = event
            && events.blocking_send(event).is_err()
        {
            return;
        }
        forced = match refresh.recv_timeout(TREE_POLL) {
            Ok(()) => true,
            Err(std_mpsc::RecvTimeoutError::Timeout) => false,
            Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
        };
    }
}

pub fn server_down(host: &str, e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            format!("tty7 isn't running on {host} — open it there")
        }
        _ => format!("lost touch with tty7 on {host}: {e}"),
    }
}

enum Down {
    Bytes(Vec<u8>),
    Event(PaneEvent),
}

async fn pane_stream(
    pane_id: u64,
    feed: Box<dyn PaneFeed>,
    mut send: SendStream,
    recv: RecvStream,
    backend: Arc<dyn Backend>,
    grant: Grant,
) -> io::Result<()> {
    let (down_tx, mut down) = mpsc::channel::<Down>(PANE_BACKLOG);
    // Weak, so the stream still ends when the pane's feed does.
    let refused = down_tx.downgrade();
    std::thread::Builder::new()
        .name(format!("gateway-pane-{pane_id}"))
        .spawn(move || read_pane(feed, down_tx))?;

    // Keystrokes go through one thread so they reach the pane in the order
    // they were typed; each `send_input` is its own daemon round trip. One
    // that fails is said to the phone. Do not drain queued input after close
    // or revocation. An already dispatched daemon write can finish.
    let (input_tx, mut input_rx) = mpsc::channel::<Vec<u8>>(16);
    std::thread::Builder::new()
        .name(format!("gateway-input-{pane_id}"))
        .spawn(move || {
            let tell = |event: PaneEvent| {
                if let Some(down) = refused.upgrade() {
                    let _ = down.blocking_send(Down::Event(event));
                }
            };
            while let Some(bytes) = input_rx.blocking_recv() {
                if input_rx.is_closed() || !grant.valid() {
                    break;
                }
                if let Err(e) = backend.send_input(pane_id, &bytes) {
                    tell(PaneEvent::Error {
                        message: format!("typing didn't reach the pane: {e}"),
                    });
                    break;
                }
            }
        })?;

    let mut frames = FrameReader::new(recv);
    // Hold at most one extra frame while waiting for room in the FIFO. Stop
    // reading input so QUIC applies backpressure, but keep sending output.
    // Reserving capacity (rather than sending the frame in this select) keeps
    // the bytes intact if a downlink event wins while the queue is full.
    let mut pending = None;
    loop {
        tokio::select! {
            frame = frames.next(), if pending.is_none() => match frame? {
                Some(Frame::Bytes(bytes)) => pending = Some(bytes),
                Some(Frame::Json(_)) => {},
                None => return Ok(()),
            },
            permit = input_tx.reserve(), if pending.is_some() => {
                let bytes = pending.take().expect("waiting for input capacity");
                if let Ok(permit) = permit {
                    permit.send(bytes);
                }
                // If the worker stopped, it already reported the failure or
                // detected revocation; leave the downlink free to report it.
            }
            item = down.recv() => match item {
                Some(Down::Bytes(bytes)) => write_bytes(&mut send, &bytes).await?,
                Some(Down::Event(event)) => {
                    let last = matches!(event, PaneEvent::Exited { .. });
                    write_msg(&mut send, &event).await?;
                    if last {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    drop(input_tx);
    finish(send).await;
    Ok(())
}

fn read_pane(mut feed: Box<dyn PaneFeed>, down: mpsc::Sender<Down>) {
    // The daemon reports the agent and its status in separate messages; the
    // phone gets both together.
    let mut agent: Option<CLIAgent> = None;
    let mut status: Option<AgentSessionState> = None;
    loop {
        if down.is_closed() {
            return;
        }
        let msg = match feed.recv(FEED_TICK) {
            Ok(Some(msg)) => msg,
            Ok(None) => continue,
            Err(e) => {
                let _ = down.blocking_send(Down::Event(PaneEvent::Error {
                    message: e.to_string(),
                }));
                return;
            }
        };
        let item = match msg {
            DaemonMsg::Size(size) => Down::Event(PaneEvent::Size {
                cols: size.cols,
                rows: size.rows,
            }),
            DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => Down::Bytes(bytes),
            DaemonMsg::Cwd(path) => Down::Event(PaneEvent::Cwd {
                path: path.to_string_lossy().into_owned(),
            }),
            DaemonMsg::Agent(a) => {
                agent = a;
                Down::Event(agent_event(agent, status.as_ref()))
            }
            DaemonMsg::AgentStatus(s) => {
                status = s;
                Down::Event(agent_event(agent, status.as_ref()))
            }
            DaemonMsg::Exited { code } => {
                let _ = down.blocking_send(Down::Event(PaneEvent::Exited { code }));
                return;
            }
            DaemonMsg::Error(message) => Down::Event(PaneEvent::Error { message }),
            _ => continue,
        };
        if down.blocking_send(item).is_err() {
            return;
        }
    }
}

fn agent_event(agent: Option<CLIAgent>, status: Option<&AgentSessionState>) -> PaneEvent {
    PaneEvent::Agent {
        agent: agent.map(|agent| {
            let idle = AgentSessionState::default();
            tree::agent_view(agent, status.unwrap_or(&idle))
        }),
    }
}

fn short(id: &str) -> &str {
    &id[..id.len().min(10)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_server_names_the_fix() {
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::ConnectionRefused] {
            let message = server_down("studio", &io::Error::from(kind));
            assert!(message.contains("open it there"), "{message}");
            assert!(message.contains("studio"), "{message}");
        }
        let other = server_down("studio", &io::Error::other("bad dialect"));
        assert!(other.contains("bad dialect"), "{other}");
    }
}
