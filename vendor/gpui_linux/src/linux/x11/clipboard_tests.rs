//! In-process X11 wire server; never connects to the user's display/clipboard.
use super::*;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};
use x11rb::{
    connection::RequestConnection,
    protocol::{xfixes, xproto},
    rust_connection::DefaultStream,
    x11_utils::Serialize,
};

#[derive(Default)]
struct MockState {
    owner: u32,
    events: Vec<Vec<u8>>,
    requests: Vec<u8>,
    sets: usize,
    retire_at_barrier: Option<Arc<AtomicU64>>,
}

fn mock() -> (
    Arc<Inner>,
    Receiver<WriteCommand>,
    Arc<Mutex<MockState>>,
    JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    stream.set_nodelay(true).unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    peer.set_nodelay(true).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let state = Arc::new(Mutex::new(MockState {
        owner: 7,
        ..Default::default()
    }));
    let thread_state = state.clone();
    let handle = std::thread::spawn(move || {
        let mut sequence = 0u16;
        let mut atoms = HashMap::<String, u32>::new();
        loop {
            let mut header = [0; 4];
            if peer.read_exact(&mut header).is_err() {
                break;
            }
            sequence += 1;
            let length = u16::from_ne_bytes([header[2], header[3]]) as usize * 4;
            let mut body = vec![0; length - 4];
            peer.read_exact(&mut body).unwrap();
            let mut reply = [0u8; 32];
            reply[0] = 1;
            reply[2..4].copy_from_slice(&sequence.to_ne_bytes());
            let mut state = thread_state.lock();
            state.requests.push(header[0]);
            match header[0] {
                16 => {
                    // InternAtom
                    let len = u16::from_ne_bytes([body[0], body[1]]) as usize;
                    let name = String::from_utf8(body[4..4 + len].to_vec()).unwrap();
                    let next = atoms.len() as u32 + 10;
                    let atom = *atoms.entry(name).or_insert(next);
                    reply[8..12].copy_from_slice(&atom.to_ne_bytes());
                }
                98 => {
                    // QueryExtension
                    let len = u16::from_ne_bytes([body[0], body[1]]) as usize;
                    if &body[4..4 + len] == b"XFIXES" {
                        reply[8] = 1;
                        reply[9] = 200;
                        reply[10] = 80;
                    }
                }
                23 => {
                    // GetSelectionOwner, also the service's server barrier
                    for mut event in state.events.drain(..) {
                        event.resize(32, 0);
                        event[2..4].copy_from_slice(&sequence.to_ne_bytes());
                        peer.write_all(&event).unwrap();
                    }
                    if let Some(epoch) = state.retire_at_barrier.take() {
                        epoch.fetch_add(1, Ordering::AcqRel);
                    }
                    reply[8..12].copy_from_slice(&state.owner.to_ne_bytes());
                }
                22 => {
                    // SetSelectionOwner
                    state.owner = u32::from_ne_bytes(body[0..4].try_into().unwrap());
                    state.sets += 1;
                    continue;
                }
                36 | 37 => continue, // GrabServer / UngrabServer
                43 => {}             // GetInputFocus, x11rb's checked-void-request barrier
                opcode => panic!("Unexpected mock X11 request {opcode}"),
            }
            peer.write_all(&reply).unwrap();
        }
    });
    let (stream, _) = DefaultStream::from_tcp_stream(stream).unwrap();
    let conn = RustConnection::for_connected_stream(
        stream,
        xproto::Setup {
            resource_id_base: 0x200000,
            resource_id_mask: 0x1fffff,
            maximum_request_length: u16::MAX,
            roots: vec![xproto::Screen::default()],
            ..Default::default()
        },
    )
    .unwrap();
    conn.extension_information("XFIXES").unwrap().unwrap();
    let atoms = Atoms::new(&conn).unwrap().reply().unwrap();
    let (commands, receiver) = mpsc::channel();
    let inner = Arc::new(Inner {
        server: XContext { conn, win_id: 42 },
        atoms,
        clipboard: Selection::default(),
        primary: Selection::default(),
        secondary: Selection::default(),
        handover_state: Mutex::new(ManagerHandoverState::Idle),
        handover_cv: Condvar::new(),
        serve_stopped: AtomicBool::new(false),
        change_marker: AtomicU64::new(0),
        change_tracking: true,
        commands,
    });
    (inner, receiver, state, handle)
}

fn external(inner: &Inner, owner: u32) -> Vec<u8> {
    let mut bytes = xfixes::SelectionNotifyEvent {
        response_type: 80,
        subtype: xfixes::SelectionEvent::SET_SELECTION_OWNER,
        sequence: 0,
        window: inner.server.win_id,
        owner,
        selection: inner.atoms.CLIPBOARD,
        timestamp: 100,
        selection_timestamp: 100,
    }
    .serialize()
    .to_vec();
    bytes.resize(32, 0);
    bytes
}

fn command(inner: &Inner, control: Arc<WriteControl>) -> WriteCommand {
    WriteCommand {
        data: vec![ClipboardData {
            bytes: b"prepared".to_vec(),
            format: inner.atoms.UTF8_STRING,
        }],
        item: None,
        selection: ClipboardKind::Clipboard,
        expected_marker: Some(0),
        control,
    }
}

#[test]
fn delayed_external_notification_cancels_before_set_and_releases_grab() {
    let (inner, _, state, handle) = mock();
    state.lock().events.push(external(&inner, 9));
    state.lock().owner = 9;
    let control = Arc::new(WriteControl::default());
    inner
        .commit_command(command(&inner, control.clone()), &mut VecDeque::new())
        .unwrap();
    inner.server.conn.sync().unwrap();
    assert_eq!(control.result.load(Ordering::Acquire), COMMAND_SUPERSEDED);
    let state = state.lock();
    assert_eq!(state.owner, 9);
    assert_eq!(state.sets, 0);
    assert!(state.requests.ends_with(&[36, 23, 37, 43]));
    drop(state);
    drop(inner);
    handle.join().unwrap();
}

#[test]
fn same_owner_equal_timestamp_replacements_are_distinct_versions() {
    let (inner, _, state, handle) = mock();
    state
        .lock()
        .events
        .extend([external(&inner, 7), external(&inner, 7)]);
    let control = Arc::new(WriteControl::default());
    inner
        .commit_command(command(&inner, control.clone()), &mut VecDeque::new())
        .unwrap();
    assert_eq!(inner.change_marker.load(Ordering::Acquire), 2);
    assert_eq!(control.result.load(Ordering::Acquire), COMMAND_SUPERSEDED);
    assert_eq!(state.lock().sets, 0);
    drop(inner);
    handle.join().unwrap();
}

#[test]
fn late_own_event_does_not_cancel_next_copy() {
    let (inner, _, state, handle) = mock();
    state.lock().owner = 42;
    state.lock().events.push(external(&inner, 42));
    let control = Arc::new(WriteControl::default());
    inner
        .commit_command(command(&inner, control.clone()), &mut VecDeque::new())
        .unwrap();
    assert_eq!(inner.change_marker.load(Ordering::Acquire), 0);
    assert_eq!(control.result.load(Ordering::Acquire), COMMAND_WRITTEN);
    assert_eq!(state.lock().sets, 1);
    assert_eq!(
        inner.clipboard.data.read().as_ref().unwrap()[0].bytes,
        b"prepared"
    );
    drop(inner);
    handle.join().unwrap();
}

#[test]
fn buffered_command_is_retired_without_ui_wait_or_payload_copy() {
    let (inner, receiver, state, handle) = mock();
    let data = vec![ClipboardData {
        bytes: vec![b'x'; 1024 * 1024],
        format: inner.atoms.UTF8_STRING,
    }];
    let original_pointer = data[0].bytes.as_ptr();
    let control = Arc::new(WriteControl::default());
    let mut prepared = PreparedX11Write {
        inner: inner.clone(),
        data: Some((data, ClipboardItem::new_string(String::new()))),
        control: control.clone(),
        allocation_bytes: 1024 * 1024,
    };
    // There is no service running and no server response can complete this
    // command. UI commit still returns Busy immediately after moving ownership.
    assert_eq!(prepared.commit(0).unwrap(), ClipboardCommit::Busy);
    let queued = receiver.try_recv().unwrap();
    assert_eq!(queued.data[0].bytes.as_ptr(), original_pointer);
    assert_eq!(state.lock().sets, 0);
    drop(prepared);
    inner.commit_command(queued, &mut VecDeque::new()).unwrap();
    assert_eq!(control.result.load(Ordering::Acquire), COMMAND_SUPERSEDED);
    assert_eq!(state.lock().sets, 0);
    drop(inner);
    handle.join().unwrap();
}

#[test]
fn retirement_during_barrier_is_checked_before_native_write() {
    let (inner, _, state, handle) = mock();
    let epoch = Arc::new(AtomicU64::new(5));
    state.lock().retire_at_barrier = Some(epoch.clone());
    let control = Arc::new(WriteControl {
        epoch: Some((epoch, 5)),
        ..Default::default()
    });
    inner
        .commit_command(command(&inner, control.clone()), &mut VecDeque::new())
        .unwrap();
    assert_eq!(control.result.load(Ordering::Acquire), COMMAND_SUPERSEDED);
    assert_eq!(state.lock().sets, 0);
    drop(inner);
    handle.join().unwrap();
}

#[test]
fn unrelated_request_is_deferred_and_old_clear_precedes_new_data() {
    let (inner, _, state, handle) = mock();
    state.lock().owner = 42;
    let request = xproto::SelectionRequestEvent {
        response_type: 30,
        owner: 42,
        requestor: 66,
        selection: inner.atoms.PRIMARY,
        target: inner.atoms.TARGETS,
        property: inner.atoms.ARBOARD_CLIPBOARD,
        ..Default::default()
    };
    let clear = xproto::SelectionClearEvent {
        response_type: 29,
        owner: 42,
        selection: inner.atoms.CLIPBOARD,
        ..Default::default()
    };
    let mut clear_bytes = clear.serialize().to_vec();
    clear_bytes.resize(32, 0);
    state
        .lock()
        .events
        .extend([request.serialize().to_vec(), clear_bytes]);
    let control = Arc::new(WriteControl::default());
    let mut deferred = VecDeque::new();
    inner
        .commit_command(command(&inner, control), &mut deferred)
        .unwrap();
    assert!(
        matches!(deferred.pop_front(), Some(Event::SelectionRequest(event)) if event.requestor == 66)
    );
    assert!(deferred.is_empty());
    assert!(inner.clipboard.data.read().is_some());
    drop(inner);
    handle.join().unwrap();
}
