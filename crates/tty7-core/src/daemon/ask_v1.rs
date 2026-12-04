//! Pane-local ask/1 endpoint. The PTY and its replay never see questionnaire frames.

use crate::core::ask_v1::{Answer, Ask, now_ms};
use crate::daemon::protocol::DaemonMsg;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock, mpsc as std_mpsc};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::runtime::Runtime;
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::time::{Instant, timeout, timeout_at};

const MAX_FRAME: usize = 256 * 1024;
const CLAIM_WINDOW: Duration = Duration::from_secs(1);
const MAX_CONNECTIONS: usize = 16;
const ENV: &str = "ASK_V1_SOCKET";

fn runtime() -> io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("tty7-ask-v1")
                .enable_all()
                .build()
                .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|err| io::Error::other(err.clone()))
}

pub(super) struct Endpoint {
    path: std::path::PathBuf,
    broker: Arc<Broker>,
    stop: watch::Sender<bool>,
}

impl Endpoint {
    pub fn configure(cmd: &mut portable_pty::CommandBuilder) -> Option<Arc<Self>> {
        // Don't accidentally route a shell nested under another tty7 pane to its parent.
        cmd.env_remove(ENV);
        match Self::bind() {
            Ok(endpoint) => {
                cmd.env(ENV, &endpoint.path);
                Some(Arc::new(endpoint))
            }
            Err(err) => {
                log::warn!("could not bind pane ask/1 endpoint: {err}");
                None
            }
        }
    }

    fn bind() -> io::Result<Self> {
        let runtime = runtime()?;
        let _entered = runtime.enter();
        let (path, listener) = platform::bind()?;
        Ok(Self::start(runtime, path, listener))
    }

    #[cfg(unix)]
    pub fn path(&self) -> std::path::PathBuf {
        self.path.clone()
    }

    #[cfg(unix)]
    pub fn adopt(path: std::path::PathBuf) -> Option<Arc<Self>> {
        let result = (|| {
            let runtime = runtime()?;
            let _entered = runtime.enter();
            let listener = platform::rebind(&path)?;
            Ok::<_, io::Error>(Arc::new(Self::start(runtime, path, listener)))
        })();
        result
            .inspect_err(|err| log::warn!("could not rebind pane ask/1 endpoint: {err}"))
            .ok()
    }

    fn start(runtime: &Runtime, path: std::path::PathBuf, listener: platform::Listener) -> Self {
        let (stop, stopped) = watch::channel(false);
        let broker = Arc::new(Broker::default());
        runtime.spawn(platform::listen(listener, broker.clone(), stopped));
        Self { path, broker, stop }
    }

    pub fn enable(&self, epoch: u64, gui: std_mpsc::Sender<DaemonMsg>) {
        let mut state = self.broker.state.lock().unwrap();
        if !state.closed && state.gui.is_none() {
            let (gone, _) = watch::channel(());
            state.gui = Some(Gui {
                epoch,
                tx: gui,
                gone,
            });
        }
    }

    pub fn disable(&self) {
        let mut state = self.broker.state.lock().unwrap();
        // Dropping the GUI sender also lets the detached pane's writer exit.
        state.requests.clear();
        state.gui = None;
    }

    pub fn command(&self, epoch: u64, id: u64, message: Value) {
        let state = self.broker.state.lock().unwrap();
        if state.gui.as_ref().is_some_and(|gui| gui.epoch == epoch)
            && let Some(tx) = state.requests.get(&id)
        {
            let _ = tx.try_send(message);
        }
    }

    pub fn close(&self) {
        let mut state = self.broker.state.lock().unwrap();
        if state.closed {
            return;
        }
        state.closed = true;
        if let Some(gui) = state.gui.take() {
            for &request_id in state.requests.keys() {
                let _ = gui.tx.send(DaemonMsg::AskV1 {
                    request_id,
                    message: json!({"type":"disconnected"}),
                });
            }
        }
        state.requests.clear();
        let _ = self.stop.send(true);
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.path);
            if let Some(parent) = self.path.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Default)]
struct Broker {
    state: Mutex<BrokerState>,
}

#[derive(Default)]
struct BrokerState {
    closed: bool,
    seq: u64,
    gui: Option<Gui>,
    requests: HashMap<u64, mpsc::Sender<Value>>,
}

struct Gui {
    epoch: u64,
    tx: std_mpsc::Sender<DaemonMsg>,
    gone: watch::Sender<()>,
}

impl Broker {
    fn offer(
        &self,
        message: Value,
    ) -> Option<(Request<'_>, mpsc::Receiver<Value>, watch::Receiver<()>)> {
        let mut state = self.state.lock().unwrap();
        state.seq = state.seq.checked_add(1)?;
        let id = state.seq;
        let gui = state.gui.as_ref()?;
        let gone = gui.gone.subscribe();
        let (tx, rx) = mpsc::channel(4);
        gui.tx
            .send(DaemonMsg::AskV1 {
                request_id: id,
                message,
            })
            .ok()?;
        state.requests.insert(id, tx);
        Some((
            Request {
                broker: self,
                id,
                terminal: false,
            },
            rx,
            gone,
        ))
    }
}

struct Request<'a> {
    broker: &'a Broker,
    id: u64,
    terminal: bool,
}

impl Request<'_> {
    fn emit(&self, message: Value) -> Option<()> {
        let state = self.broker.state.lock().unwrap();
        if !state.requests.contains_key(&self.id) {
            return None;
        }
        state
            .gui
            .as_ref()?
            .tx
            .send(DaemonMsg::AskV1 {
                request_id: self.id,
                message,
            })
            .ok()
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        let mut state = self.broker.state.lock().unwrap();
        if state.requests.remove(&self.id).is_some()
            && !self.terminal
            && let Some(gui) = &state.gui
        {
            let _ = gui.tx.send(DaemonMsg::AskV1 {
                request_id: self.id,
                message: json!({"type":"disconnected"}),
            });
        }
    }
}

#[derive(Deserialize)]
struct Answers {
    answers: Vec<Answer>,
    #[serde(default)]
    note: Option<String>,
}

fn kind(message: &Value) -> Option<&str> {
    message.get("type")?.as_str()
}

fn valid_answer(ask: &Ask, message: &Value) -> bool {
    if message.get("note").is_some_and(Value::is_null)
        || message
            .get("answers")
            .and_then(Value::as_array)
            .is_some_and(|answers| {
                answers.iter().any(|a| {
                    !a.is_object()
                        || ["text", "note"]
                            .iter()
                            .any(|f| a.get(f).is_some_and(Value::is_null))
                })
            })
    {
        return false;
    }
    serde_json::from_value::<Answers>(message.clone())
        .is_ok_and(|a| ask.valid_answer(&a.answers, a.note.as_deref()))
}

#[derive(PartialEq)]
enum Pending {
    None,
    Answer,
    Cancel,
}

fn valid_close(ask: &Ask, message: &Value, pending: &Pending) -> bool {
    if message.get("note").is_some() {
        return false;
    }
    match message.get("status").and_then(Value::as_str) {
        Some("autopilot") => ask.is_pi() && ask.expired() && valid_answer(ask, message),
        Some("answered") if *pending == Pending::Answer => message.get("answers").is_none(),
        Some("cancelled") if *pending == Pending::Cancel => message.get("answers").is_none(),
        Some("timeout" | "disconnected" | "aborted") => message.get("answers").is_none(),
        _ => false,
    }
}

// read_until is cancellation-safe. Keep its partial bytes outside the select
// and cap the read before parsing; incomplete last lines never become frames.
async fn frame(reader: &mut BufReader<impl AsyncRead + Unpin>, buf: &mut Vec<u8>) -> Option<Value> {
    use tokio::io::AsyncReadExt;
    let remaining = MAX_FRAME.checked_sub(buf.len())?;
    let _ = reader
        .take(remaining as u64)
        .read_until(b'\n', buf)
        .await
        .ok()?;
    if buf.last() != Some(&b'\n') {
        return None;
    }
    let value = serde_json::from_slice::<Value>(buf).ok()?;
    buf.clear();
    value.is_object().then_some(value)
}

async fn send(writer: &mut (impl AsyncWrite + Unpin), value: &Value) -> Option<()> {
    let mut bytes = serde_json::to_vec(value).ok()?;
    bytes.push(b'\n');
    if bytes.len() > MAX_FRAME {
        return None;
    }
    timeout(CLAIM_WINDOW, writer.write_all(&bytes))
        .await
        .ok()?
        .ok()
}

async fn converse(stream: impl AsyncRead + AsyncWrite + Unpin, broker: &Broker) -> Option<()> {
    let (read, mut writer) = tokio::io::split(stream);
    let mut read = BufReader::new(read);
    let mut buf = Vec::new();
    let message = timeout(CLAIM_WINDOW, frame(&mut read, &mut buf))
        .await
        .ok()??;
    if kind(&message)? != "ask" || message.get("deadlineAt").is_some_and(Value::is_null) {
        return None;
    }
    if message.get("questions")?.as_array()?.iter().any(|q| {
        !q.is_object()
            || q.get("options")
                .and_then(Value::as_array)
                .is_some_and(|options| options.iter().any(|o| !o.is_object()))
    }) {
        return None;
    }
    let ask: Ask = serde_json::from_value(message.clone()).ok()?;
    if !ask.valid() || ask.expired() {
        return None;
    }
    let claim_deadline = Instant::now()
        + Duration::from_millis(
            ask.deadline_at
                .map_or(1000, |at| at.saturating_sub(now_ms()).min(1000)),
        );
    let (mut request, mut gui, mut gone) = broker.offer(message)?;
    // Give the adapter time to publish its result, but do not retain an
    // expired card forever if the adapter stops responding.
    let settle_by = ask.deadline_at.map(|at| {
        Instant::now() + Duration::from_millis(at.saturating_sub(now_ms())) + CLAIM_WINDOW
    });
    tokio::select! {
        biased;
        _ = gone.changed() => None,
        _ = async {
            match settle_by {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        } => None,
        result = claimed_exchange(&mut read, &mut writer, &mut buf, &ask, claim_deadline, &mut request, &mut gui) => result,
    }
}

async fn claimed_exchange(
    read: &mut BufReader<impl AsyncRead + Unpin>,
    writer: &mut (impl AsyncWrite + Unpin),
    buf: &mut Vec<u8>,
    ask: &Ask,
    claim_deadline: Instant,
    request: &mut Request<'_>,
    gui: &mut mpsc::Receiver<Value>,
) -> Option<()> {
    tokio::select! {
        biased;
        // Any data (including EOF) before claim is invalid. Never wait out
        // the reservation when the adapter has already gone away.
        _ = frame(read, buf) => return None,
        command = timeout_at(claim_deadline, gui.recv()) => {
            if kind(&command.ok()??) != Some("claim") || Instant::now() >= claim_deadline {
                return None;
            }
        }
    }
    timeout_at(claim_deadline, send(writer, &json!({"type":"claim"})))
        .await
        .ok()??;
    // The adapter owns the acceptance cutoff. A claimed acknowledgement may
    // arrive just after it has accepted a claim at the end of that window.
    let claimed = timeout(CLAIM_WINDOW, frame(read, buf)).await.ok()??;
    if kind(&claimed)? != "claimed" {
        return None;
    }
    request.emit(claimed)?;

    let mut pending = Pending::None;
    loop {
        tokio::select! {
            biased;
            message = frame(read, buf) => {
                let message = message?;
                match kind(&message)? {
                    "closed" if valid_close(ask, &message, &pending) => {
                        request.emit(message)?;
                        request.terminal = true;
                        return Some(());
                    }
                    "rejected" if pending == Pending::Answer
                        && message.get("message").is_none_or(Value::is_string) => {
                        pending = Pending::None;
                        request.emit(message)?;
                    }
                    _ => return None,
                }
            }
            command = gui.recv() => {
                let command = command?;
                if pending != Pending::None { continue; }
                if ask.expired() {
                    request.emit(json!({"type":"rejected", "message":"Question deadline passed"}))?;
                    continue;
                }
                let next = match kind(&command) {
                    Some("answer") if valid_answer(ask, &command) => Pending::Answer,
                    Some("cancel") => Pending::Cancel,
                    Some("answer") => {
                        request.emit(json!({"type":"rejected", "message":"Invalid or incomplete answer"}))?;
                        continue;
                    }
                    _ => continue,
                };
                if serde_json::to_vec(&command).ok()?.len() >= MAX_FRAME {
                    request.emit(json!({"type":"rejected", "message":"Answer exceeds the frame limit"}))?;
                    continue;
                }
                send(writer, &command).await?;
                pending = next;
            }
        }
    }
}

fn connection(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    broker: &Arc<Broker>,
    stopped: &watch::Receiver<bool>,
    limit: &Arc<Semaphore>,
) {
    let Ok(permit) = limit.clone().try_acquire_owned() else {
        return;
    };
    let broker = broker.clone();
    let mut stopped = stopped.clone();
    tokio::spawn(async move {
        let _permit = permit;
        if *stopped.borrow() {
            return;
        }
        tokio::select! {
            biased;
            _ = stopped.changed() => {},
            _ = converse(stream, &broker) => {},
        }
    });
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::PathBuf;
    use tokio::net::UnixListener;

    pub(super) type Listener = UnixListener;

    pub(super) fn rebind(path: &std::path::Path) -> io::Result<Listener> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        // The listener had close-on-exec, but its filesystem entry and directory
        // outlive exec. Only remove the socket from our own private directory.
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("no ask directory"))?;
        let dir = std::fs::symlink_metadata(parent)?;
        let socket = std::fs::symlink_metadata(path)?;
        let uid = unsafe { libc::geteuid() };
        if !path.is_absolute()
            || !dir.is_dir()
            || dir.uid() != uid
            || dir.mode() & 0o077 != 0
            || !socket.file_type().is_socket()
            || socket.uid() != uid
        {
            return Err(io::Error::other("not a private ask/1 endpoint"));
        }
        std::fs::remove_file(path)?;
        UnixListener::bind(path)
    }

    pub(super) fn bind() -> io::Result<(PathBuf, Listener)> {
        use std::os::unix::ffi::OsStrExt;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = format!("tty7-a-{id}");
        let bases = [
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            Some(std::env::temp_dir()),
            Some(PathBuf::from("/tmp")),
        ];
        let mut last = io::Error::other("no absolute ask/1 runtime directory");
        for base in bases
            .into_iter()
            .flatten()
            .filter(|base| base.is_absolute())
        {
            let dir = base.join(&name);
            let socket = dir.join("s");
            if socket.as_os_str().as_bytes().len() > 100 {
                continue;
            }
            if let Err(err) = std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                last = err;
                continue;
            }
            match UnixListener::bind(&socket) {
                Ok(listener) => return Ok((socket, listener)),
                Err(err) => {
                    last = err;
                    let _ = std::fs::remove_dir(&dir);
                }
            }
        }
        Err(last)
    }

    pub(super) async fn listen(
        listener: UnixListener,
        broker: Arc<Broker>,
        mut stopped: watch::Receiver<bool>,
    ) {
        let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        loop {
            tokio::select! {
                biased;
                _ = stopped.changed() => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => connection(stream, &broker, &stopped, &limit),
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                },
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use std::ptr::null_mut;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // Build a protected ACL with a single allow ACE for the daemon's user SID.
    // The Windows default named pipe DACL also admits other local identities.
    fn user_sddl() -> io::Result<&'static Vec<u16>> {
        static SDDL: OnceLock<Vec<u16>> = OnceLock::new();
        if let Some(value) = SDDL.get() {
            return Ok(value);
        }
        let value = unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let _token = OwnedHandle::from_raw_handle(token.cast());
            let mut bytes = 0;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut bytes);
            if (bytes as usize) < size_of::<TOKEN_USER>() {
                return Err(io::Error::last_os_error());
            }
            let mut info = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
            if GetTokenInformation(
                token,
                TokenUser,
                info.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let user = &*info.as_ptr().cast::<TOKEN_USER>();
            let mut sid = null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0;
            while *sid.add(len) != 0 {
                len += 1;
            }
            let mut sddl = "D:P(A;;GA;;;".encode_utf16().collect::<Vec<_>>();
            sddl.extend_from_slice(std::slice::from_raw_parts(sid, len));
            LocalFree(sid.cast());
            sddl.extend_from_slice(&[b')' as u16, 0]);
            sddl
        };
        Ok(SDDL.get_or_init(|| value))
    }

    fn create(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
        let sddl = user_sddl()?;
        // Both Windows APIs consume the descriptor during the call. It has no
        // handles of its own and is freed before returning.
        unsafe {
            let mut descriptor = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let server = ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    path.as_os_str(),
                    (&mut attrs as *mut SECURITY_ATTRIBUTES).cast(),
                );
            LocalFree(descriptor.cast());
            server
        }
    }

    pub(super) type Listener = (PathBuf, NamedPipeServer);

    pub(super) fn bind() -> io::Result<(PathBuf, Listener)> {
        let path = PathBuf::from(format!(r"\\.\pipe\tty7-ask-{}", uuid::Uuid::new_v4()));
        let listener = create(&path, true)?;
        Ok((path.clone(), (path, listener)))
    }

    pub(super) async fn listen(
        (path, mut listener): (PathBuf, NamedPipeServer),
        broker: Arc<Broker>,
        mut stopped: watch::Receiver<bool>,
    ) {
        let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        loop {
            tokio::select! {
                biased;
                _ = stopped.changed() => break,
                result = listener.connect() => {
                    if result.is_err() { break; }
                    // Put a fresh instance into the kernel's accept pool before
                    // starting the conversation on the connected one.
                    let Ok(next) = create(&path, false) else { break; };
                    connection(std::mem::replace(&mut listener, next), &broker, &stopped, &limit);
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn terminal_frames_do_not_accept_mistyped_answer_notes() {
        let ask: Ask =
            serde_json::from_str(r#"{"agent":"pi","questions":[{"question":"Format?"}]}"#).unwrap();
        assert!(valid_close(
            &ask,
            &json!({"type":"closed","status":"answered"}),
            &Pending::Answer
        ));
        assert!(!valid_close(
            &ask,
            &json!({"type":"closed","status":"answered","note":42}),
            &Pending::Answer
        ));
        assert!(!valid_close(
            &ask,
            &json!({"type":"closed","status":"answered"}),
            &Pending::None
        ));
    }

    #[tokio::test]
    async fn expired_submit_unlocks_gui_then_disconnects_a_silent_adapter() {
        let endpoint = Endpoint::bind().unwrap();
        let (tx, gui) = std_mpsc::channel();
        endpoint.enable(1, tx);
        let mut peer = BufReader::new(connect(&endpoint).await);
        let deadline = now_ms() + 1000;
        send(&mut peer, &json!({"type":"ask","agent":"pi","deadlineAt":deadline,"questions":[{"question":"Format?"}]})).await.unwrap();
        let id = next(&gui, "ask").await;
        endpoint.command(1, id, json!({"type":"claim"}));
        assert_eq!(read(&mut peer).await, json!({"type":"claim"}));
        send(&mut peer, &json!({"type":"claimed"})).await.unwrap();
        assert_eq!(next(&gui, "claimed").await, id);
        tokio::time::sleep(Duration::from_millis(
            deadline.saturating_sub(now_ms()) + 20,
        ))
        .await;
        endpoint.command(
            1,
            id,
            json!({"type":"answer","answers":[{"text":"Markdown"}]}),
        );
        assert_eq!(next(&gui, "rejected").await, id);
        assert_eq!(next(&gui, "disconnected").await, id);
        assert!(
            timeout(Duration::from_secs(1), peer.read_u8())
                .await
                .unwrap()
                .is_err()
        );
    }

    const ASK: &str =
        "{\"type\":\"ask\",\"agent\":\"pi\",\"questions\":[{\"question\":\"Format?\"}]}\n";

    #[cfg(unix)]
    async fn connect(endpoint: &Endpoint) -> tokio::net::UnixStream {
        tokio::net::UnixStream::connect(&endpoint.path)
            .await
            .unwrap()
    }

    #[cfg(windows)]
    async fn connect(endpoint: &Endpoint) -> tokio::net::windows::named_pipe::NamedPipeClient {
        tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&endpoint.path)
            .unwrap()
    }

    async fn next(gui: &std_mpsc::Receiver<DaemonMsg>, expected: &str) -> u64 {
        let msg = timeout(Duration::from_secs(2), async {
            loop {
                match gui.try_recv() {
                    Ok(msg) => break msg,
                    Err(std_mpsc::TryRecvError::Empty) => {
                        tokio::time::sleep(Duration::from_millis(1)).await
                    }
                    Err(err) => panic!("pane session closed: {err}"),
                }
            }
        })
        .await
        .unwrap();
        let DaemonMsg::AskV1 {
            request_id,
            message,
        } = msg
        else {
            panic!("unexpected event: {msg:?}")
        };
        assert_eq!(kind(&message), Some(expected));
        request_id
    }

    async fn read(reader: &mut BufReader<impl AsyncRead + Unpin>) -> Value {
        timeout(Duration::from_secs(2), frame(reader, &mut Vec::new()))
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn independent_panes_reject_retry_cancel_and_close() {
        let (left, right) = (Endpoint::bind().unwrap(), Endpoint::bind().unwrap());
        assert_ne!(left.path, right.path);
        let (left_tx, left_gui) = std_mpsc::channel();
        let (right_tx, right_gui) = std_mpsc::channel();
        left.enable(1, left_tx);
        right.enable(2, right_tx);
        let mut l = BufReader::new(connect(&left).await);
        let mut r = BufReader::new(connect(&right).await);
        l.write_all(ASK.as_bytes()).await.unwrap();
        r.write_all(ASK.as_bytes()).await.unwrap();
        let left_id = next(&left_gui, "ask").await;
        let right_id = next(&right_gui, "ask").await;
        left.command(2, left_id, json!({"type":"decline"})); // wrong GUI epoch
        left.command(1, left_id, json!({"type":"claim"}));
        right.command(2, right_id, json!({"type":"claim"}));
        assert_eq!(read(&mut l).await, json!({"type":"claim"}));
        assert_eq!(read(&mut r).await, json!({"type":"claim"}));
        for s in [&mut l, &mut r] {
            s.write_all(b"{\"type\":\"claimed\"}\n").await.unwrap();
        }
        assert_eq!(next(&left_gui, "claimed").await, left_id);
        assert_eq!(next(&right_gui, "claimed").await, right_id);
        let answer = json!({"type":"answer","answers":[{"text":"Markdown"}]});
        left.command(1, left_id, answer.clone());
        assert_eq!(read(&mut l).await, answer);
        l.write_all(b"{\"type\":\"rejected\"}\n").await.unwrap();
        assert_eq!(next(&left_gui, "rejected").await, left_id);
        left.command(1, left_id, answer.clone());
        assert_eq!(read(&mut l).await, answer);
        l.write_all(b"{\"type\":\"closed\",\"status\":\"answered\"}\n")
            .await
            .unwrap();
        assert_eq!(next(&left_gui, "closed").await, left_id);
        right.command(2, right_id, json!({"type":"cancel"}));
        assert_eq!(read(&mut r).await, json!({"type":"cancel"}));
        r.write_all(b"{\"type\":\"closed\",\"status\":\"cancelled\"}\n")
            .await
            .unwrap();
        assert_eq!(next(&right_gui, "closed").await, right_id);
    }

    #[tokio::test]
    async fn pane_close_releases_reservation_and_invalidates_connection() {
        let endpoint = Endpoint::bind().unwrap();
        let (tx, gui) = std_mpsc::channel();
        endpoint.enable(1, tx);
        let mut client = connect(&endpoint).await;
        client.write_all(ASK.as_bytes()).await.unwrap();
        next(&gui, "ask").await;
        endpoint.close();
        next(&gui, "disconnected").await;
        let end = timeout(Duration::from_secs(2), client.read_u8())
            .await
            .unwrap();
        assert!(end.is_err());
        #[cfg(unix)]
        assert!(!endpoint.path.exists());
    }

    #[tokio::test]
    async fn declined_offer_and_claimed_detach_close_their_connections() {
        let endpoint = Endpoint::bind().unwrap();
        let (tx, gui) = std_mpsc::channel();
        endpoint.enable(1, tx);
        let mut declined = connect(&endpoint).await;
        declined.write_all(ASK.as_bytes()).await.unwrap();
        let id = next(&gui, "ask").await;
        endpoint.command(1, id, json!({"type":"decline"}));
        assert_eq!(next(&gui, "disconnected").await, id);
        assert!(
            timeout(Duration::from_secs(2), declined.read_u8())
                .await
                .unwrap()
                .is_err()
        );

        let mut claimed = BufReader::new(connect(&endpoint).await);
        claimed.write_all(ASK.as_bytes()).await.unwrap();
        let id = next(&gui, "ask").await;
        endpoint.command(1, id, json!({"type":"claim"}));
        assert_eq!(read(&mut claimed).await, json!({"type":"claim"}));
        claimed
            .write_all(b"{\"type\":\"claimed\"}\n")
            .await
            .unwrap();
        assert_eq!(next(&gui, "claimed").await, id);
        endpoint.disable();
        assert!(
            timeout(Duration::from_secs(2), claimed.read_u8())
                .await
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn frame_limit_counts_lf_and_disallows_partial_lines() {
        let prefix = b"{\"type\":\"claimed\"}";
        let mut bytes = prefix.to_vec();
        bytes.resize(MAX_FRAME - 1, b' ');
        bytes.push(b'\n');
        assert_eq!(
            frame(&mut BufReader::new(bytes.as_slice()), &mut Vec::new())
                .await
                .unwrap(),
            json!({"type":"claimed"})
        );
        bytes.insert(0, b' ');
        assert!(
            frame(&mut BufReader::new(bytes.as_slice()), &mut Vec::new())
                .await
                .is_none()
        );
        assert!(
            frame(&mut BufReader::new(prefix.as_slice()), &mut Vec::new())
                .await
                .is_none()
        );
    }
}
