//! A local protocol peer. All bytes go through RemoteTerminal's real reader/parser.
use super::options::Options;
use crate::daemon::protocol::{ClientMsg, DaemonMsg};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(super) const ORDINARY_PRIME_BYTES: u64 = 16 * 1024;
const BURST_CYCLE_BYTES: u64 = 1024 * 1024 + 64 * 1024;

/// Each complete burst follows a 1MiB ordinary prefix in this fixture.
pub(super) fn parsed_burst_count(parsed: u64, warm: u64) -> u64 {
    parsed
        .saturating_sub(warm)
        .saturating_sub(ORDINARY_PRIME_BYTES)
        / BURST_CYCLE_BYTES
}

pub(super) fn valid_active_load(
    seconds: f64,
    panes: usize,
    counts: &[u64],
    sent: &[u64],
    parsed: &[u64],
) -> bool {
    if !seconds.is_finite()
        || seconds <= 0.
        || panes == 0
        || counts.len() != panes
        || sent.len() != panes
        || parsed.len() != panes
    {
        return false;
    }
    let bursts = seconds.floor() as u64;
    let minimum = (seconds * 1048576.).ceil() as u64 + bursts.saturating_mul(65536);
    counts
        .iter()
        .zip(sent)
        .zip(parsed)
        .all(|((count, sent), parsed)| {
            *count >= minimum && *sent >= bursts && *parsed >= bursts && parsed <= sent
        })
}

pub(super) struct Peer {
    pub burst_count: Arc<AtomicU64>,
    pub sent_bytes: Arc<AtomicU64>,
    pub warm_bytes: Arc<AtomicU64>,
    pub warm_sent: Arc<AtomicBool>,
    pub registered: Arc<AtomicBool>,
    pub finished: Arc<AtomicBool>,
}

pub(super) fn connect(
    options: &Options,
    start: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<(TcpStream, Peer)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (mut writer, _) = listener.accept()?;
    client.set_nodelay(true)?;
    writer.set_nodelay(true)?;
    writer.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = writer.try_clone()?;
    // The peer drains input and echoes real Size frames in the exact order of
    // its own output writes. It never forwards to any daemon or child process.
    let (size_tx, size_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("perf-peer-input".into())
        .spawn(move || {
            while let Ok(msg) = ClientMsg::read(&mut reader) {
                if let ClientMsg::Resize(size) = msg {
                    let _ = size_tx.send(size);
                }
            }
        })?;
    let burst_count = Arc::new(AtomicU64::new(0));
    let bursts = burst_count.clone();
    let sent_bytes = Arc::new(AtomicU64::new(0));
    let warm_bytes = Arc::new(AtomicU64::new(0));
    let warm_sent = Arc::new(AtomicBool::new(false));
    let registered = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let sent = sent_bytes.clone();
    let warm_count = warm_bytes.clone();
    let warmed = warm_sent.clone();
    let ready = registered.clone();
    let done = finished.clone();
    let options = options.clone();
    std::thread::Builder::new()
        .name("perf-peer-output".into())
        .spawn(move || {
            let result = (|| -> std::io::Result<()> {
                // Registration precedes the first byte, otherwise the parser
                // can race the term-key counter registration during construction.
                while !ready.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let first_size = loop {
                    if stop.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    match size_rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(size) => break size,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::BrokenPipe,
                                "probe geometry receiver closed",
                            ));
                        }
                    }
                };
                // Establish the window's actual grid before filling its history.
                // A later height increase can otherwise borrow 13 history rows
                // and leave a fast Release parser permanently below the target.
                DaemonMsg::Size(first_size).encode(&mut writer)?;
                let mut warm = Vec::with_capacity(65536);
                for row in 0..options.history + 100 {
                    warm.extend_from_slice(line(row as u64, &options.text).as_bytes());
                    if warm.len() >= 60000 {
                        let length = warm.len();
                        DaemonMsg::Output(std::mem::take(&mut warm)).encode(&mut writer)?;
                        warm_count.fetch_add(length as u64, Ordering::Relaxed);
                    }
                }
                if !warm.is_empty() {
                    let length = warm.len();
                    DaemonMsg::Output(warm).encode(&mut writer)?;
                    warm_count.fetch_add(length as u64, Ordering::Relaxed);
                }
                let marker = b"\r\x1b[2KWARM-PROBE-READY";
                DaemonMsg::Output(marker.to_vec()).encode(&mut writer)?;
                warm_count.fetch_add(marker.len() as u64, Ordering::Relaxed);
                warmed.store(true, Ordering::Release);
                while !start.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                    while let Ok(size) = size_rx.try_recv() {
                        warmed.store(false, Ordering::Release);
                        DaemonMsg::Size(size).encode(&mut writer)?;
                        let mut top_up = Vec::new();
                        for row in 0..usize::from(size.rows).saturating_mul(2).max(100) {
                            top_up.extend_from_slice(line(row as u64, &options.text).as_bytes());
                        }
                        top_up.extend_from_slice(marker);
                        let bytes = top_up.len();
                        DaemonMsg::Output(top_up).encode(&mut writer)?;
                        warm_count.fetch_add(bytes as u64, Ordering::Relaxed);
                        warmed.store(true, Ordering::Release);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                // 16KiB each 15.625ms = 1MiB/s, plus one 64KiB burst per second.
                // Deadlines stay absolute: backpressure becomes recorded shortfall,
                // never silently lowers the requested rate to make UI look faster.
                let block = repeated_block(&options.text);
                let started = Instant::now();
                // Cover tick quantization with ordinary bytes, without borrowing
                // the required burst budget or lowering the minimum rate.
                if options.continuous {
                    DaemonMsg::Output(block[..ORDINARY_PRIME_BYTES as usize].to_vec())
                        .encode(&mut writer)?;
                    sent.fetch_add(ORDINARY_PRIME_BYTES, Ordering::Relaxed);
                }
                let mut tick = 0u64;
                while !stop.load(Ordering::Acquire) {
                    while let Ok(size) = size_rx.try_recv() {
                        DaemonMsg::Size(size).encode(&mut writer)?;
                    }
                    if options.continuous {
                        DaemonMsg::Output(
                            block[(tick as usize % 4) * 16384..(tick as usize % 4 + 1) * 16384]
                                .to_vec(),
                        )
                        .encode(&mut writer)?;
                        sent.fetch_add(16384, Ordering::Relaxed);
                        if tick % 64 == 63 {
                            DaemonMsg::Output(block.clone()).encode(&mut writer)?;
                            sent.fetch_add(65536, Ordering::Relaxed);
                            bursts.fetch_add(1, Ordering::Release);
                        }
                    }
                    tick += 1;
                    let deadline = started + Duration::from_nanos(tick * 15_625_000);
                    if let Some(delay) = deadline.checked_duration_since(Instant::now()) {
                        std::thread::sleep(delay);
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                super::native::record(
                    serde_json::json!({"event":"peer_error", "error":error.to_string()}),
                );
            }
            // The input reader's cloned socket keeps the peer open until
            // TerminalView tears it down; EOF must not paint a disconnected
            // pane during final convergence.
            done.store(true, Ordering::Release);
        })?;
    Ok((
        client,
        Peer {
            burst_count,
            sent_bytes,
            warm_bytes,
            warm_sent,
            registered,
            finished,
        },
    ))
}

fn line(row: u64, text: &str) -> String {
    match text {
        "ansi" => format!(
            "\x1b[38;5;{}m{row:08} native ANSI color payload\x1b[0m\r\n",
            16 + row % 216
        ),
        "cjk" => format!(
            "{row:08} native {}\r\n",
            "终端长历史 漢字 日本語 한국어 👩‍💻🙂 ".repeat(12)
        ),
        _ => format!("{row:08} native performance repeatable ASCII payload\r\n"),
    }
}

fn repeated_block(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(65536 + 128);
    let mut row = 0;
    loop {
        let next = line(row, text);
        if bytes.len() + next.len() + 2 > 65536 {
            break;
        }
        bytes.extend_from_slice(next.as_bytes());
        row += 1;
    }
    // Every 64KiB cycle ends at a complete ANSI/UTF-8 line boundary. Chunk
    // boundaries inside that cycle can split sequences; the parser resumes them.
    bytes.resize(65534, b' ');
    bytes.extend_from_slice(b"\r\n");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_completion_requires_its_actual_parser_prefix() {
        let warm = 700_000;
        let boundary = warm + ORDINARY_PRIME_BYTES + 60 * BURST_CYCLE_BYTES;
        assert_eq!(parsed_burst_count(boundary - 1, warm), 59);
        assert_eq!(parsed_burst_count(boundary, warm), 60);
        assert_eq!(parsed_burst_count(boundary + 1, warm), 60);
        assert!(!valid_active_load(60., 1, &[60 * 1048576], &[60], &[56]));
        assert!(!valid_active_load(
            60.,
            1,
            &[60 * BURST_CYCLE_BYTES],
            &[60],
            &[59]
        ));
        assert!(valid_active_load(
            60.,
            1,
            &[60 * BURST_CYCLE_BYTES],
            &[60],
            &[60]
        ));
    }
    use crate::terminal::TermSize;
    use alacritty_terminal::{
        event::VoidListener,
        grid::Dimensions,
        index::{Column, Line},
        term::{Config, Term},
        vte::ansi,
    };

    fn snapshot(bytes: &[u8], chunk: usize) -> Vec<String> {
        let mut term = Term::new(
            Config {
                scrolling_history: 10_000,
                ..Config::default()
            },
            &TermSize::new(72, 20),
            VoidListener,
        );
        let mut processor: ansi::Processor = ansi::Processor::new();
        for bytes in bytes.chunks(chunk) {
            processor.advance(&mut term, bytes);
        }
        let grid = term.grid();
        let mut cells = Vec::new();
        for line in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            for col in 0..grid.columns() {
                let cell = &grid[Line(line)][Column(col)];
                assert_ne!(
                    cell.c, '\u{fffd}',
                    "synthetic UTF-8 must remain valid across protocol chunks"
                );
                cells.push(format!(
                    "{}{:?}{:?}{:?}{:?}",
                    cell.c,
                    cell.fg,
                    cell.bg,
                    cell.flags,
                    cell.zerowidth()
                ));
            }
        }
        cells.push(format!("{:?}", grid.cursor.point));
        cells
    }

    #[test]
    fn native_probe_workload_chunks_preserve_real_parser_cells() {
        for text in ["ascii", "ansi", "cjk"] {
            let block = repeated_block(text);
            assert_eq!(block.len(), 65536);
            assert!(std::str::from_utf8(&block).is_ok());
            assert!(block.ends_with(b"\r\n"));
            let whole = snapshot(&block, block.len());
            assert_eq!(
                snapshot(&block, 16384),
                whole,
                "{text} socket output chunk boundary"
            );
            assert_eq!(
                snapshot(&block, 17),
                whole,
                "{text} reader UTF-8/ANSI boundary"
            );
        }
    }

    #[test]
    fn native_probe_tcp_peer_gates_warm_output_and_echoes_real_size_frames() {
        let options = Options::parse(&[
            "--output-dir".into(),
            "unused-test-artifacts".into(),
            "--text".into(),
            "ansi".into(),
            "--static".into(),
        ])
        .unwrap();
        let start = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (mut client, peer) = connect(&options, start, stop.clone()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let failure = DaemonMsg::read(&mut client).unwrap_err();
        assert!(matches!(
            failure.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ));
        let requested = crate::daemon::protocol::WinSize {
            cols: 72,
            rows: 48,
            cell_w: 8,
            cell_h: 17,
        };
        ClientMsg::Resize(requested).encode(&mut client).unwrap();
        peer.registered.store(true, Ordering::Release);
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut term = Term::new(
            Config {
                scrolling_history: options.history,
                ..Config::default()
            },
            &TermSize::new(72, 48),
            VoidListener,
        );
        let mut processor: ansi::Processor = ansi::Processor::new();
        let mut received_bytes = 0;
        let mut marker = false;
        assert!(
            matches!(DaemonMsg::read(&mut client).unwrap(), DaemonMsg::Size(size) if size == requested),
            "the size boundary must precede every warm output byte"
        );
        let mut size_echo = true;
        while !marker || !size_echo {
            match DaemonMsg::read(&mut client).unwrap() {
                DaemonMsg::Output(bytes) => {
                    marker |= bytes.ends_with(b"WARM-PROBE-READY");
                    received_bytes += bytes.len() as u64;
                    processor.advance(&mut term, &bytes);
                }
                DaemonMsg::Size(size) => {
                    assert_eq!(size, requested);
                    size_echo = true;
                }
                msg => panic!("unexpected synthetic peer frame: {msg:?}"),
            }
        }
        assert_eq!(term.grid().history_size(), options.history);
        let grown = crate::daemon::protocol::WinSize {
            rows: 64,
            ..requested
        };
        ClientMsg::Resize(grown).encode(&mut client).unwrap();
        assert!(
            matches!(DaemonMsg::read(&mut client).unwrap(), DaemonMsg::Size(size) if size == grown)
        );
        term.resize(TermSize::new(grown.cols as usize, grown.rows as usize));
        assert!(
            term.grid().history_size() < options.history,
            "growing the visible screen borrows history"
        );
        match DaemonMsg::read(&mut client).unwrap() {
            DaemonMsg::Output(bytes) => {
                assert!(bytes.ends_with(b"WARM-PROBE-READY"));
                received_bytes += bytes.len() as u64;
                processor.advance(&mut term, &bytes);
                assert_eq!(
                    term.grid().history_size(),
                    options.history,
                    "late geometry must refill history before readiness"
                );
            }
            msg => panic!("unexpected top-up frame: {msg:?}"),
        }
        assert_eq!(peer.sent_bytes.load(Ordering::Relaxed), 0);
        stop.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !peer.finished.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(peer.finished.load(Ordering::Acquire));
        assert_eq!(peer.warm_bytes.load(Ordering::Relaxed), received_bytes);
    }

    #[test]
    fn native_probe_warmup_saturates_exact_history_and_preserves_marker() {
        for text in ["ascii", "ansi", "cjk"] {
            for history in [10_000, 100_000] {
                let mut term = Term::new(
                    Config {
                        scrolling_history: history,
                        ..Config::default()
                    },
                    &TermSize::new(72, 48),
                    VoidListener,
                );
                let mut processor: ansi::Processor = ansi::Processor::new();
                for row in 0..history + 100 {
                    processor.advance(&mut term, line(row as u64, text).as_bytes());
                }
                processor.advance(&mut term, b"\r\x1b[2KWARM-PROBE-READY");
                let grid = term.grid();
                assert_eq!(grid.history_size(), history, "{text}");
                for (column, byte) in b"WARM-PROBE-READY".iter().enumerate() {
                    assert_eq!(
                        grid[grid.cursor.point.line][Column(column)].c,
                        *byte as char
                    );
                }
            }
        }
    }
}
