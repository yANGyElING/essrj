//! Installed Pi CLI/TUI fixture in a real PTY (ConPTY on Windows).
//!
//! This module does not frame, synthesize, throttle, or measure terminal output.
//! The caller forwards every raw byte through the existing daemon protocol and
//! keeps the reader draining until PTY teardown completes. All filesystem,
//! spawn, resize, input, wait, and teardown operations belong on background
//! workers: ConPTY creation and ClosePseudoConsole can both block.
//!
//! `PERF_PI_READY` proves that the fixture reached the real TUI session_start.
//! It does NOT prove that the parser has filled 10k/100k history, that a grid was
//! published/painted, or that R6 passed. Check those facts in the parent. Pi's
//! fullscreen mode uses the alternate screen; regular mode lets the terminal
//! own scrollback. Neither mode can prefill an exact history count before the
//! real TUI has rendered its synthetic rounds at the requested geometry.

use anyhow::{Context, Result, ensure};
use portable_pty::{Child, ChildKiller, CommandBuilder, ExitStatus, MasterPty, PtySize};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use tempfile::TempDir;

pub(super) const READY_MARKER: &[u8] = b"PERF_PI_READY";

#[derive(Clone, Copy, Debug)]
pub(super) enum TuiMode {
    Regular,
    Fullscreen,
}

impl TuiMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Fullscreen => "fullscreen",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct PiPtyConfig {
    /// Absolute executable path: run Node directly, never a shell/npm shim.
    pub node: PathBuf,
    /// Installed package's dist/bundle/cli.js (1.0.4), supplied by the caller.
    pub cli: PathBuf,
    /// Explicit scripts/perf/pi-offline-fixture.ts; no discovered extensions.
    pub fixture: PathBuf,
    /// Existing artifact directory under which a unique scratch is created.
    pub scratch_parent: PathBuf,
    pub size: PtySize,
    /// 0 disables automatic rounds; the installed fixture permits 0..=10000.
    pub rounds: u32,
    pub tui_mode: TuiMode,
}

/// Owns only this launch's child and PTY, with no global process operations.
/// Move to a background control worker, and move its streams to I/O workers.
pub(super) struct PiPty {
    master: Option<Box<dyn MasterPty + Send>>,
    reader: Option<Box<dyn Read + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    child: Box<dyn Child + Send + Sync>,
    exit: Option<ExitStatus>,
    scratch: Option<TempDir>,
}

impl PiPty {
    /// Starts setup off the UI thread. Do not join this handle on the UI thread.
    /// If the handle is abandoned, dropping the eventual result stops its child.
    pub fn spawn_background(config: PiPtyConfig) -> std::io::Result<JoinHandle<Result<Self>>> {
        std::thread::Builder::new()
            .name("perf-pi-conpty-start".into())
            .spawn(move || Self::spawn(config))
    }

    /// Blocking setup for a caller already on a background worker.
    pub fn spawn(mut config: PiPtyConfig) -> Result<Self> {
        validate_size(config.size)?;
        ensure!(
            config.rounds <= 10_000,
            "Pi fixture rounds must be 0..=10000"
        );
        config.node = absolute_file(&config.node, "Node executable")?;
        config.cli = absolute_file(&config.cli, "installed Pi CLI")?;
        config.fixture = absolute_file(&config.fixture, "Pi offline fixture")?;
        ensure!(
            config.scratch_parent.is_absolute(),
            "Pi scratch parent must be absolute"
        );
        let scratch = tempfile::Builder::new()
            .prefix("perf-pi-")
            .tempdir_in(&config.scratch_parent)
            .context("create isolated Pi scratch")?;
        let paths = ScratchPaths::create(scratch.path())?;
        let command = fixture_command(&config, &paths, std::env::vars_os());
        let pair = portable_pty::native_pty_system()
            .openpty(config.size)
            .context("create real Pi PTY")?;
        // Acquire both streams before spawning, so stream errors cannot orphan
        // a successfully created child. Exactly one consumer reads the output.
        let reader = pair
            .master
            .try_clone_reader()
            .context("clone Pi PTY output")?;
        let writer = pair.master.take_writer().context("take Pi PTY input")?;
        let child = pair
            .slave
            .spawn_command(command)
            .context("spawn installed Pi TUI")?;
        drop(pair.slave);
        Ok(Self {
            master: Some(pair.master),
            reader: Some(reader),
            writer: Some(writer),
            child,
            exit: None,
            scratch: Some(scratch),
        })
    }

    /// Returns the already-cloned raw PTY output stream exactly once. It includes
    /// ConPTY's ANSI and Pi diagnostics; do not strip/replace bytes before parsing.
    pub fn take_reader(&mut self) -> Result<Box<dyn Read + Send>> {
        self.reader.take().context("Pi PTY reader already taken")
    }

    /// Returns the PTY input stream exactly once. The caller orders all terminal
    /// replies and input bytes, and retains it through child shutdown if needed.
    pub fn take_writer(&mut self) -> Result<Box<dyn Write + Send>> {
        self.writer.take().context("Pi PTY writer already taken")
    }

    pub fn resize(&self, size: PtySize) -> Result<()> {
        validate_size(size)?;
        self.master.as_ref().context("Pi PTY closed")?.resize(size)
    }

    pub fn size(&self) -> Result<PtySize> {
        self.master.as_ref().context("Pi PTY closed")?.get_size()
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Portable-pty clones the owned process handle on Windows. This can cancel
    /// a waiter independently; it does not search process names or reuse a PID.
    pub fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        self.child.clone_killer()
    }

    pub fn scratch_dir(&self) -> &Path {
        self.scratch
            .as_ref()
            .expect("scratch exists until drop")
            .path()
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.exit.is_none() {
            self.exit = self.child.try_wait()?;
        }
        Ok(self.exit.clone())
    }

    /// Idempotent blocking stop of this child only. Keep the output reader
    /// draining during stop AND subsequent drop (ClosePseudoConsole may flush).
    /// Does not inject a key sequence, invoke taskkill, or affect other sessions.
    pub fn stop(&mut self) -> std::io::Result<ExitStatus> {
        if let Some(exit) = self.try_wait()? {
            return Ok(exit);
        }
        self.child.kill()?;
        let exit = self.child.wait()?;
        self.exit = Some(exit.clone());
        Ok(exit)
    }
}

impl Drop for PiPty {
    fn drop(&mut self) {
        // A launch abandoned before take_reader still needs an output drain:
        // ClosePseudoConsole can otherwise block while flushing an unread pipe.
        let drain = self.reader.take().and_then(|mut reader| {
            std::thread::Builder::new()
                .name("perf-pi-abandoned-output".into())
                .spawn(move || std::io::copy(&mut reader, &mut std::io::sink()))
                .ok()
        });
        let stopped = self.stop().is_ok();
        drop(self.writer.take());
        drop(self.master.take());
        if let Some(drain) = drain {
            let _ = drain.join();
        }
        if !stopped {
            // Preserve this task's scratch if the OS refused termination;
            // deleting files beneath a possibly-live child obscures diagnosis.
            if let Some(scratch) = self.scratch.take() {
                let _ = scratch.keep();
            }
        }
    }
}

fn validate_size(size: PtySize) -> Result<()> {
    // ConPTY's COORD fields are signed i16; portable-pty casts from u16.
    ensure!(
        (1..=i16::MAX as u16).contains(&size.cols) && (1..=i16::MAX as u16).contains(&size.rows),
        "Pi PTY columns/rows must be 1..=32767"
    );
    Ok(())
}

fn absolute_file(path: &Path, label: &str) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "{label} path must be absolute");
    ensure!(path.is_file(), "{label} must be an existing file");
    // Keep explicit Windows paths in ordinary drive syntax for Node/jiti.
    // No shell, PATH lookup, or global package/config discovery is performed.
    Ok(path.to_path_buf())
}

struct ScratchPaths {
    cwd: PathBuf,
    home: PathBuf,
    agent: PathBuf,
    sessions: PathBuf,
    config: PathBuf,
    cache: PathBuf,
    temp: PathBuf,
}

impl ScratchPaths {
    fn create(root: &Path) -> Result<Self> {
        let paths = Self {
            cwd: root.join("work"),
            home: root.join("home"),
            agent: root.join("agent"),
            sessions: root.join("sessions"),
            config: root.join("config"),
            cache: root.join("cache"),
            temp: root.join("tmp"),
        };
        for path in [
            &paths.cwd,
            &paths.home,
            &paths.agent,
            &paths.sessions,
            &paths.config,
            &paths.cache,
            &paths.temp,
        ] {
            std::fs::create_dir(path).context("create Pi scratch subdirectory")?;
        }
        Ok(paths)
    }
}

fn fixture_command(
    config: &PiPtyConfig,
    paths: &ScratchPaths,
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
) -> CommandBuilder {
    let mut command = CommandBuilder::new(config.node.as_os_str());
    // CommandBuilder starts with base/registry environment. Always clear that
    // too, then copy only Windows runtime essentials from the caller process.
    command.env_clear();
    for (key, value) in inherited {
        if ["SystemRoot", "TMP", "TEMP", "PATH"]
            .iter()
            .any(|allowed| key.to_string_lossy().eq_ignore_ascii_case(allowed))
        {
            command.env(key, value);
        }
    }
    for (key, value) in [
        ("HOME", &paths.home),
        ("USERPROFILE", &paths.home),
        ("APPDATA", &paths.config),
        ("LOCALAPPDATA", &paths.cache),
        ("XDG_CONFIG_HOME", &paths.config),
        ("XDG_CACHE_HOME", &paths.cache),
        ("PI_CODING_AGENT_DIR", &paths.agent),
        ("PI_CODING_AGENT_SESSION_DIR", &paths.sessions),
        ("TMP", &paths.temp),
        ("TEMP", &paths.temp),
        ("TMPDIR", &paths.temp),
    ] {
        command.env(key, value.as_os_str());
    }
    for (key, value) in [
        ("PI_OFFLINE", "1"),
        ("PI_SKIP_VERSION_CHECK", "1"),
        ("PI_TELEMETRY", "0"),
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
    ] {
        command.env(key, value);
    }
    command.cwd(paths.cwd.as_os_str());
    command.arg(config.cli.as_os_str());
    command.args([
        "--offline",
        "--no-session",
        "--no-tools",
        "--no-extensions",
        "--no-skills",
        "--no-context-files",
        "--no-mcp",
        "--no-prompt-templates",
        "--no-themes",
        // Decline project-resource trust in this fresh scratch, rather than
        // waiting for a dialog or altering the user's saved trust decisions.
        "--no-approve",
        "--extension",
    ]);
    command.arg(config.fixture.as_os_str());
    command.args([
        "--provider",
        "tty7-performance-offline",
        "--model",
        "fixture",
        "--api-key",
        "synthetic-not-a-credential",
        "--tty7-fixture-rounds",
    ]);
    command.arg(config.rounds.to_string());
    command.args(["--tui-mode", config.tui_mode.as_str()]);
    command
}

/// Bounded streaming marker detector for the parent's raw ANSI log consumer.
/// This never buffers a transcript or changes output. ANSI inserted *inside*
/// the literal marker is intentionally not matched; use the published grid as
/// the alternative readiness proof when a renderer does that.
#[derive(Default)]
pub(super) struct ReadyMarker {
    matched: usize,
    ready: bool,
}

impl ReadyMarker {
    pub fn observe(&mut self, bytes: &[u8]) -> bool {
        if self.ready {
            return true;
        }
        for &byte in bytes {
            while self.matched > 0 && byte != READY_MARKER[self.matched] {
                // Only the P at position 5 repeats a prefix of this marker.
                self.matched = if self.matched == 6 { 1 } else { 0 };
            }
            if byte == READY_MARKER[self.matched] {
                self.matched += 1;
                if self.matched == READY_MARKER.len() {
                    self.ready = true;
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn readiness_survives_all_chunk_boundaries_without_retaining_output() {
        let stream = b"\x1b[2Jnot ready\r\nPERF_PERF_PI_READY: offline synthetic\x1b[0m";
        for chunk in 1..=stream.len() {
            let mut marker = ReadyMarker::default();
            assert!(!marker.observe(b"PERF_PI_REA"));
            assert!(!marker.observe(b"x"));
            for bytes in stream.chunks(chunk) {
                marker.observe(bytes);
            }
            assert!(marker.observe(b""), "chunk size {chunk}");
            assert!(marker.observe(b"later output"));
            assert_eq!(marker.matched, READY_MARKER.len());
        }
    }

    #[test]
    fn launch_uses_only_explicit_tui_fixture_and_isolated_runtime_environment() {
        let root = tempfile::tempdir().unwrap();
        let paths = ScratchPaths::create(root.path()).unwrap();
        let config = PiPtyConfig {
            node: root.path().join("node.exe"),
            cli: root.path().join("cli.js"),
            fixture: root.path().join("fixture with spaces.ts"),
            scratch_parent: root.path().into(),
            size: PtySize::default(),
            rounds: 23,
            tui_mode: TuiMode::Regular,
        };
        let inherited = [
            ("SystemRoot", "C:\\Windows"),
            ("Path", "runtime-path"),
            ("OPENAI_API_KEY", "must-not-inherit"),
            ("ANTHROPIC_API_KEY", "must-not-inherit"),
            ("HTTP_PROXY", "must-not-inherit"),
            ("NODE_OPTIONS", "must-not-inherit"),
            ("PI_CODING_AGENT_DIR", "user-agent"),
            ("HOME", "user-home"),
            ("PI_SESSION_FILE", "private-session"),
            ("PI_PACKAGE_DIR", "private-package"),
            ("PI_TUI_WRITE_LOG", "private-log"),
        ]
        .map(|(key, value)| (key.into(), value.into()));
        let command = fixture_command(&config, &paths, inherited);
        for key in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "HTTP_PROXY",
            "NODE_OPTIONS",
            "PI_SESSION_FILE",
            "PI_PACKAGE_DIR",
            "PI_TUI_WRITE_LOG",
        ] {
            assert!(command.get_env(key).is_none(), "inherited {key}");
        }
        assert_eq!(
            command.get_env("SystemRoot"),
            Some(OsStr::new("C:\\Windows"))
        );
        assert_eq!(command.get_env("Path"), Some(OsStr::new("runtime-path")));
        for (key, expected) in [
            ("HOME", &paths.home),
            ("PI_CODING_AGENT_DIR", &paths.agent),
            ("PI_CODING_AGENT_SESSION_DIR", &paths.sessions),
            ("TEMP", &paths.temp),
        ] {
            assert_eq!(command.get_env(key), Some(expected.as_os_str()));
            assert!(expected.is_dir());
            assert!(expected.starts_with(root.path()));
        }
        assert_eq!(
            command.get_cwd(),
            Some(&paths.cwd.as_os_str().to_os_string())
        );
        let argv = command.get_argv();
        assert_eq!(argv[0], config.node.as_os_str());
        assert_eq!(argv[1], config.cli.as_os_str());
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "--extension" && pair[1] == config.fixture.as_os_str())
        );
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "--tty7-fixture-rounds" && pair[1] == "23")
        );
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "--tui-mode" && pair[1] == "regular")
        );
        for forbidden in ["--print", "--mode", "--continue", "--resume", "--session"] {
            assert!(!argv.iter().any(|arg| arg == forbidden));
        }
        let command = fixture_command(
            &PiPtyConfig {
                tui_mode: TuiMode::Fullscreen,
                ..config
            },
            &paths,
            [],
        );
        assert_eq!(command.get_argv().last().unwrap(), "fullscreen");
    }

    /// A smoke test of the installed CLI/TUI boundary, not a performance test.
    /// Opt in with explicit TTY7_PERF_PI_NODE, TTY7_PERF_PI_CLI and
    /// TTY7_PERF_PI_FIXTURE absolute paths, then run this ignored test.
    #[cfg(windows)]
    #[test]
    #[ignore = "launches the explicitly configured installed Pi CLI in ConPTY"]
    fn installed_pi_tui_conpty_readiness_resize_and_owned_shutdown() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::time::{Duration, Instant};

        let explicit_path = |key| PathBuf::from(std::env::var_os(key).expect(key));
        let scratch_parent = tempfile::tempdir().unwrap();
        let config = PiPtyConfig {
            node: explicit_path("TTY7_PERF_PI_NODE"),
            cli: explicit_path("TTY7_PERF_PI_CLI"),
            fixture: explicit_path("TTY7_PERF_PI_FIXTURE"),
            scratch_parent: scratch_parent.path().into(),
            size: PtySize::default(),
            rounds: 1,
            tui_mode: TuiMode::Regular,
        };
        let mut pty = PiPty::spawn_background(config)
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
        assert!(pty.process_id().is_some());
        let scratch = pty.scratch_dir().to_path_buf();
        let mut reader = pty.take_reader().unwrap();
        let mut writer = pty.take_writer().unwrap();
        let ready = Arc::new(AtomicBool::new(false));
        let byte_count = Arc::new(AtomicU64::new(0));
        let read_ready = ready.clone();
        let read_count = byte_count.clone();
        let log_path = std::env::var_os("TTY7_PERF_PI_SMOKE_LOG").map(PathBuf::from);
        let output = std::thread::spawn(move || -> std::io::Result<()> {
            let mut log = log_path.map(|path| std::fs::OpenOptions::new().create_new(true).write(true).open(path)).transpose()?;
            let mut marker = ReadyMarker::default();
            let mut bytes = [0; 8192];
            loop {
                let length = reader.read(&mut bytes)?;
                if length == 0 {
                    return Ok(());
                }
                if let Some(log) = log.as_mut() { log.write_all(&bytes[..length])?; }
                read_count.fetch_add(length as u64, Ordering::Relaxed);
                if marker.observe(&bytes[..length]) {
                    read_ready.store(true, Ordering::Release);
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(45);
        while !ready.load(Ordering::Acquire) && Instant::now() < deadline {
            if pty.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let was_ready = ready.load(Ordering::Acquire);
        let resized = PtySize {
            cols: 96,
            rows: 32,
            pixel_width: 768,
            pixel_height: 544,
        };
        let resize_result = pty.resize(resized).and_then(|_| {
            ensure!(pty.size()? == resized, "ConPTY size metadata mismatch");
            Ok(())
        });
        // Real ordered terminal reply through the writer, not a prompt/tool.
        let input_result = writer.write_all(b"\x1b[1;1R");
        let stop_result = pty.stop();
        let again = pty.stop();
        drop(writer);
        drop(pty);
        let output_result = output.join().unwrap();
        stop_result.unwrap();
        again.unwrap();
        resize_result.unwrap();
        input_result.unwrap();
        output_result.unwrap();
        assert!(was_ready, "installed Pi TUI did not publish PERF_PI_READY");
        assert!(byte_count.load(Ordering::Relaxed) > READY_MARKER.len() as u64);
        assert!(
            !scratch.exists(),
            "owned scratch should be removed after stop"
        );
    }

    #[test]
    fn reject_geometry_that_conpty_would_wrap_and_relative_launch_paths() {
        for cols in [0, 32768, u16::MAX] {
            assert!(
                validate_size(PtySize {
                    cols,
                    ..PtySize::default()
                })
                .is_err()
            );
        }
        for rows in [0, 32768, u16::MAX] {
            assert!(
                validate_size(PtySize {
                    rows,
                    ..PtySize::default()
                })
                .is_err()
            );
        }
        assert!(
            validate_size(PtySize {
                rows: 32767,
                cols: 32767,
                ..PtySize::default()
            })
            .is_ok()
        );
        assert!(absolute_file(Path::new("node.exe"), "Node executable").is_err());
    }
}
