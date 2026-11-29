//! PTY session manager built on `portable-pty`.
//!
//! Each session owns a master end, a 256 KB replay ring and an exit watch channel. A reader
//! thread streams UTF-8-safe chunks over `pty-output://{id}`, and a waiter thread publishes
//! the exit code over `pty-exit://{id}` and to any task awaiting completion.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::process_group;
use super::ring::{RingBuffer, RING_CAPACITY};
use crate::error::{AppError, AppResult};
use crate::runtime::events::EventSink;

const TERMINATE_GRACE: Duration = Duration::from_millis(1500);
/// How long a session's leftover processes get to exit after its leader has gone.
const SWEEP_GRACE: Duration = Duration::from_millis(1500);
/// How long to wait for the reader to take the last output once nothing can write any more.
const READER_DRAIN_WAIT: Duration = Duration::from_secs(2);
/// Finished sessions whose output stays replayable. Older ones are released, so a long-lived app
/// does not hold a terminal buffer for every agent it ever ran.
const DEFAULT_RETENTION: usize = 64;

#[derive(Clone, Debug)]
pub struct SpawnSpec {
    pub session_id: String,
    pub cwd: PathBuf,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

pub struct PtySession {
    pub id: String,
    pub cwd: PathBuf,
    pub pid: Option<u32>,
    // Both are released when the session closes, which frees their file descriptors while the
    // output stays readable. `None` means closed.
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    ring: Mutex<RingBuffer>,
    exit: watch::Sender<Option<i32>>,
    /// When the session started, and how long after that its terminal last produced output. Zero
    /// until it first does. The watchdog reads these to tell a quiet agent from a working one.
    started: Instant,
    last_output_ms: AtomicU64,
}

impl PtySession {
    pub fn write(&self, data: &[u8]) -> AppResult<()> {
        let mut guard = lock(&self.writer);
        let writer = guard
            .as_mut()
            .ok_or_else(|| AppError::msg("the terminal session has closed"))?;
        writer.write_all(data)?;
        writer.flush()?;
        Ok(())
    }

    /// Resizing a closed session is a no-op: a terminal view can resize after its process ended.
    pub fn resize(&self, cols: u16, rows: u16) -> AppResult<()> {
        match lock(&self.master).as_ref() {
            Some(master) => master
                .resize(PtySize {
                    rows: rows.max(1),
                    cols: cols.max(1),
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(io_err),
            None => Ok(()),
        }
    }

    /// Whether the OS handles behind this session have been released.
    pub fn is_closed(&self) -> bool {
        lock(&self.master).is_none() && lock(&self.writer).is_none()
    }

    fn close_handles(&self) {
        lock(&self.writer).take();
        lock(&self.master).take();
    }

    /// Replays buffered output (lossy UTF-8, ANSI sequences preserved for xterm.js).
    pub fn history(&self) -> String {
        String::from_utf8_lossy(&lock(&self.ring).snapshot()).into_owned()
    }

    pub fn subscribe_exit(&self) -> watch::Receiver<Option<i32>> {
        self.exit.subscribe()
    }

    pub fn exit_code(&self) -> Option<i32> {
        *self.exit.borrow()
    }

    pub fn is_running(&self) -> bool {
        self.exit_code().is_none()
    }

    /// How long the terminal has been quiet: the time since its last output, or since the session
    /// started when it has not printed anything yet.
    pub fn idle_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_output_ms.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last)
    }

    /// Notes that the terminal just produced output.
    fn note_output(&self) {
        let elapsed = self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        self.last_output_ms.store(elapsed, Ordering::Relaxed);
    }
}

/// Live sessions, plus the order in which finished ones are kept for replay.
struct Registry {
    sessions: DashMap<String, Arc<PtySession>>,
    finished: Mutex<VecDeque<String>>,
    retention: usize,
}

impl Registry {
    /// Marks a session finished. Past the retention limit the oldest finished sessions are released.
    fn retire(&self, session_id: &str) {
        let mut finished = lock(&self.finished);
        finished.push_back(session_id.to_string());
        while finished.len() > self.retention {
            if let Some(oldest) = finished.pop_front() {
                self.sessions.remove(&oldest);
            }
        }
    }
}

pub struct PtyManager {
    events: Arc<dyn EventSink>,
    registry: Arc<Registry>,
}

impl PtyManager {
    pub fn new(events: Arc<dyn EventSink>) -> Self {
        Self::with_retention(events, DEFAULT_RETENTION)
    }

    /// Keeps the output of the `retention` most recently finished sessions.
    pub fn with_retention(events: Arc<dyn EventSink>, retention: usize) -> Self {
        Self {
            events,
            registry: Arc::new(Registry {
                sessions: DashMap::new(),
                finished: Mutex::new(VecDeque::new()),
                retention,
            }),
        }
    }

    pub fn spawn(&self, spec: SpawnSpec) -> AppResult<Arc<PtySession>> {
        if self.registry.sessions.contains_key(&spec.session_id) {
            crate::error::bail!("session '{}' already exists", spec.session_id);
        }

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: spec.rows.max(1),
                cols: spec.cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io_err)?;

        let (program, args) = launch_argv(&spec.program, &spec.args);
        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.cwd(&spec.cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        for (key, value) in &spec.env {
            command.env(key, value);
        }

        let child = pair.slave.spawn_command(command).map_err(io_err)?;
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(io_err)?;
        let writer = pair.master.take_writer().map_err(io_err)?;
        let pid = child.process_id();

        let (exit_tx, _) = watch::channel(None::<i32>);
        let session = Arc::new(PtySession {
            id: spec.session_id.clone(),
            cwd: spec.cwd.clone(),
            pid,
            writer: Mutex::new(Some(writer)),
            master: Mutex::new(Some(pair.master)),
            ring: Mutex::new(RingBuffer::new(RING_CAPACITY)),
            exit: exit_tx,
            started: Instant::now(),
            last_output_ms: AtomicU64::new(0),
        });
        self.registry.sessions.insert(spec.session_id, session.clone());

        let (reader_done, drained) = mpsc::channel();
        spawn_reader(self.events.clone(), session.clone(), reader, reader_done);
        spawn_waiter(self.events.clone(), session.clone(), child, drained, self.registry.clone());
        Ok(session)
    }

    pub fn get(&self, session_id: &str) -> AppResult<Arc<PtySession>> {
        self.registry
            .sessions
            .get(session_id)
            .map(|entry| entry.value().clone())
            .ok_or_else(|| AppError::msg(format!("no terminal session '{session_id}'")))
    }

    /// Drops a finished session and its replay buffer now, instead of waiting for it to age out.
    /// A session that is still running is left alone. Returns whether one was released.
    pub fn release(&self, session_id: &str) -> bool {
        let finished = self
            .registry
            .sessions
            .get(session_id)
            .is_some_and(|entry| !entry.value().is_running());
        if finished {
            self.registry.sessions.remove(session_id);
            lock(&self.registry.finished).retain(|id| id != session_id);
        }
        finished
    }

    /// Blocking: sends SIGTERM to the process group and escalates after a grace period.
    pub fn terminate(&self, session_id: &str) {
        if let Some(session) = self.registry.sessions.get(session_id).map(|e| e.value().clone()) {
            if let Some(pid) = session.pid {
                process_group::terminate_tree(pid, TERMINATE_GRACE);
            }
        }
    }

    pub fn terminate_all(&self) {
        let ids: Vec<String> = self.registry.sessions.iter().map(|e| e.key().clone()).collect();
        for id in ids {
            self.terminate(&id);
        }
    }
}

fn spawn_reader(events: Arc<dyn EventSink>, session: Arc<PtySession>, mut reader: Box<dyn Read + Send>, done: Sender<()>) {
    let event = format!("pty-output://{}", session.id);
    let thread_name = format!("pty-read-{}", short(&session.id));
    let spawned = std::thread::Builder::new().name(thread_name).spawn(move || {
        let mut buffer = vec![0u8; 8192];
        let mut carry: Vec<u8> = Vec::new();
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    session.note_output();
                    lock(&session.ring).push(&buffer[..n]);
                    carry.extend_from_slice(&buffer[..n]);
                    loop {
                        let complete = complete_utf8_prefix(&carry);
                        if complete == 0 {
                            break;
                        }
                        let chunk = String::from_utf8_lossy(&carry[..complete]).into_owned();
                        carry.drain(..complete);
                        events.emit(&event, Value::String(chunk));
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if !carry.is_empty() {
            events.emit(&event, Value::String(String::from_utf8_lossy(&carry).into_owned()));
        }
        let _ = done.send(());
    });
    if let Err(e) = spawned {
        eprintln!("failed to start PTY reader thread: {e}");
    }
}

fn spawn_waiter(
    events: Arc<dyn EventSink>,
    session: Arc<PtySession>,
    mut child: Box<dyn Child + Send + Sync>,
    drained: Receiver<()>,
    registry: Arc<Registry>,
) {
    let thread_name = format!("pty-wait-{}", short(&session.id));
    let spawned = std::thread::Builder::new().name(thread_name).spawn(move || {
        let code = match child.wait() {
            Ok(status) => status.exit_code() as i32,
            Err(_) => -1,
        };
        // Announce the exit first so whoever is waiting on it is not held up by the cleanup below.
        session.exit.send_replace(Some(code));
        events.emit(&format!("pty-exit://{}", session.id), json!({ "exitCode": code }));

        // The leader is reaped. Stop whatever it left behind in its process group, so a background
        // dev server or watcher cannot outlive the session.
        if let Some(pid) = session.pid {
            process_group::sweep_group(pid, SWEEP_GRACE);
        }
        // With nothing left to write, the reader sees end of file after the last output. Wait for it,
        // so the history is complete before the handles are released.
        let _ = drained.recv_timeout(READER_DRAIN_WAIT);
        session.close_handles();
        registry.retire(&session.id);
    });
    if let Err(e) = spawned {
        eprintln!("failed to start PTY waiter thread: {e}");
    }
}

/// Length of the longest prefix that is valid UTF-8 and can be emitted now. Invalid
/// sequences are consumed (replacement char later); an incomplete trailing sequence is
/// held back until the next read completes it.
fn complete_utf8_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(e) => match e.error_len() {
            Some(invalid) => e.valid_up_to() + invalid,
            None => e.valid_up_to(),
        },
    }
}

/// On Windows, npm-installed CLIs are `.cmd` shims that CreateProcess cannot launch
/// directly, so they are routed through `cmd.exe /c`.
#[cfg(windows)]
fn launch_argv(program: &str, args: &[String]) -> (String, Vec<String>) {
    let lower = program.to_ascii_lowercase();
    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        let mut argv = vec!["/d".to_string(), "/s".to_string(), "/c".to_string(), program.to_string()];
        argv.extend(args.iter().cloned());
        return ("cmd.exe".to_string(), argv);
    }
    (program.to_string(), args.to_vec())
}

#[cfg(not(windows))]
fn launch_argv(program: &str, args: &[String]) -> (String, Vec<String>) {
    (program.to_string(), args.to_vec())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panicked reader must not wedge input or history access for the whole app.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn io_err(error: impl std::fmt::Display) -> AppError {
    AppError::msg(error.to_string())
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_back_incomplete_utf8_tail() {
        // "é" is 0xC3 0xA9; split across two reads.
        assert_eq!(complete_utf8_prefix(b"ab\xC3"), 2);
        assert_eq!(complete_utf8_prefix(b"ab\xC3\xA9"), 4);
    }

    #[test]
    fn consumes_invalid_bytes_without_stalling() {
        assert_eq!(complete_utf8_prefix(b"a\xFFb"), 2);
    }
}
