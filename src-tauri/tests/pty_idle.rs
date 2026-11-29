//! The watchdog stops an agent that has gone quiet, so a session must report how long its terminal
//! has been quiet: short right after output, growing while it stays silent, and counted from the
//! start for a process that has not printed anything yet.

#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use condurence_lib::pty::{PtyManager, SpawnSpec};
use condurence_lib::runtime::events::EventSink;
use serde_json::Value;

struct NullSink;

impl EventSink for NullSink {
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn spawn(manager: &PtyManager, id: &str, script: &str) -> Arc<condurence_lib::pty::PtySession> {
    manager
        .spawn(SpawnSpec {
            session_id: id.into(),
            cwd: std::env::temp_dir(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![],
            cols: 120,
            rows: 36,
        })
        .unwrap()
}

async fn until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    condition()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_prints_then_goes_quiet_reports_the_time_since_its_last_output() {
    let manager = PtyManager::new(Arc::new(NullSink));
    let session = spawn(&manager, "talks-then-waits", "echo hello; sleep 30");

    assert!(until(Duration::from_secs(5), || session.history().contains("hello")).await, "no output arrived");
    // Right after output the terminal is not quiet.
    assert!(session.idle_for() < Duration::from_millis(900), "idle right after output: {:?}", session.idle_for());

    // It stays silent, so the idle time grows with the clock.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let idle = session.idle_for();
    assert!(idle >= Duration::from_millis(600), "idle time did not grow: {idle:?}");

    manager.terminate("talks-then-waits");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_never_prints_is_quiet_since_it_started() {
    let manager = PtyManager::new(Arc::new(NullSink));
    let session = spawn(&manager, "never-talks", "sleep 30");

    tokio::time::sleep(Duration::from_millis(600)).await;
    let idle = session.idle_for();
    assert!(idle >= Duration::from_millis(500), "silence is counted from the start: {idle:?}");
    assert!(session.history().is_empty(), "the script prints nothing");

    manager.terminate("never-talks");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_output_resets_the_idle_time() {
    let manager = PtyManager::new(Arc::new(NullSink));
    let session = spawn(&manager, "talks-twice", "echo first; sleep 1; echo second; sleep 30");

    assert!(until(Duration::from_secs(5), || session.history().contains("first")).await);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let before_second = session.idle_for();
    assert!(before_second >= Duration::from_millis(600), "{before_second:?}");

    assert!(until(Duration::from_secs(5), || session.history().contains("second")).await, "second line never arrived");
    assert!(
        session.idle_for() < before_second,
        "output must reset the idle time: {:?} vs {before_second:?}",
        session.idle_for()
    );

    manager.terminate("talks-twice");
}
