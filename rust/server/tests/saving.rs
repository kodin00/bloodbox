#![allow(clippy::unwrap_used)] // A failed unwrap is a failed test.

//! Pausing, snapshots and forks.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use bloodbox::api::{ApiKey, router};
use bloodbox::fake::FakeOrchestrator;
use bloodbox::orchestrator::{Orchestrator, Stream, VmError, VmSpec};
use bloodbox::outbound::Rules;
use bloodbox::sandboxes::{Limits, Sandboxes};
use bloodbox::store::{Move, Sandbox, Snapshot, State, Store};
use http_body_util::BodyExt;
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::oneshot;
use tower::ServiceExt;

const KEY: &str = "test-key-0123456789-0123456789-abc";
const LIMITS: Limits = Limits {
    max_sandboxes: 5,
    cpus: 4,
    memory_mb: 2048,
    min_free_memory_mb: 0,
    max_saved: 2,
};

/// Something that happens at a bad moment.
type Surprise = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The fake backend, with switches to make it fail.
#[derive(Clone, Default)]
struct Backend {
    fake: FakeOrchestrator,
    /// Pausing and saving fail, but the sandbox keeps running.
    disk_full: Arc<AtomicBool>,
    /// Resuming fails, but the sandbox stays saved.
    no_slot: Arc<AtomicBool>,
    /// The VM dies while it's being paused.
    dies: Arc<AtomicBool>,
    /// Pauses this sandbox right after the VMs were listed, like a client at a bad moment.
    pause_after_list: Arc<Mutex<Option<(Store, String)>>>,
    /// The last one of these happens right after the saves were listed.
    after_saved: Arc<Mutex<Vec<Surprise>>>,
    /// How many more sandboxes can start.
    starts_left: Arc<Mutex<Option<u32>>>,
    /// Never answers, and ends the connection once it's told to.
    cut: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
}

fn on(switch: &AtomicBool, message: &str) -> Result<(), VmError> {
    if switch.load(Ordering::Relaxed) {
        Err(VmError(message.into()))
    } else {
        Ok(())
    }
}

impl Orchestrator for Backend {
    async fn start(&self, spec: &VmSpec) -> Result<(), VmError> {
        if let Some(left) = self.starts_left.lock().unwrap().as_mut() {
            *left = left.checked_sub(1).ok_or(VmError("no kvm".into()))?;
        }
        self.fake.start(spec).await
    }
    async fn stop(&self, id: &str) -> Result<(), VmError> {
        self.fake.stop(id).await
    }
    async fn list(&self) -> Result<Vec<String>, VmError> {
        let alive = self.fake.list().await?;
        let pausing = self.pause_after_list.lock().unwrap().take();
        if let Some((store, id)) = pausing {
            store.begin_pause(id.clone(), 9, None).await.unwrap();
            self.fake.pause(&id).await?;
            let paused = store.finish_pause(id, State::Pausing, String::new());
            assert!(paused.await.unwrap().is_some());
        }
        Ok(alive)
    }
    async fn images(&self) -> Result<Vec<String>, VmError> {
        self.fake.images().await
    }
    async fn connect(&self, id: &str) -> Result<Box<dyn Stream>, VmError> {
        let cut = self.cut.lock().unwrap().take();
        if let Some(cut) = cut {
            let (here, there) = tokio::io::duplex(1024);
            tokio::spawn(async move {
                let _ = cut.await;
                drop(there);
            });
            return Ok(Box::new(here));
        }
        self.fake.connect(id).await
    }
    fn can_save(&self) -> bool {
        true
    }
    async fn pause(&self, id: &str) -> Result<(), VmError> {
        on(&self.disk_full, "the disk is full")?;
        if self.dies.load(Ordering::Relaxed) {
            self.fake.stop(id).await?;
        }
        self.fake.pause(id).await
    }
    async fn resume(&self, spec: &VmSpec) -> Result<(), VmError> {
        on(&self.no_slot, "no free network slot")?;
        self.fake.resume(spec).await
    }
    async fn snapshot(&self, id: &str, snapshot: &str) -> Result<(), VmError> {
        on(&self.disk_full, "the disk is full")?;
        self.fake.snapshot(id, snapshot).await
    }
    async fn saved(&self) -> Result<Vec<String>, VmError> {
        let saved = self.fake.saved().await?;
        let surprise = self.after_saved.lock().unwrap().pop();
        if let Some(surprise) = surprise {
            surprise.await;
        }
        Ok(saved)
    }
    async fn delete_saved(&self, id: &str) -> Result<(), VmError> {
        self.fake.delete_saved(id).await
    }
}

fn spec(id: &str) -> VmSpec {
    VmSpec {
        id: id.into(),
        image: "default".into(),
        cpus: 1,
        memory_mb: 512,
        internet: true,
        snapshot: None,
        last_use: false,
        rules: Rules::default(),
    }
}

/// A second connection to the database of a server, and the folder that it's in.
#[derive(Clone)]
struct Database(Arc<(Mutex<Connection>, TempDir)>);

impl Database {
    /// Does something while the results of pauses and resumes can't be written, as if the disk was full.
    async fn while_broken<T>(&self, work: impl Future<Output = T>) -> T {
        let run = |sql| self.0.0.lock().unwrap().execute_batch(sql).unwrap();
        run("CREATE TRIGGER broken BEFORE UPDATE ON sandboxes
             WHEN NEW.state NOT IN ('starting', 'pausing')
             BEGIN SELECT RAISE(ABORT, 'the disk is full'); END");
        let done = work.await;
        run("DROP TRIGGER broken");
        done
    }
}

struct Server {
    api: Router,
    sandboxes: Sandboxes<Backend>,
    store: Store,
    backend: Backend,
}

impl Server {
    fn new() -> Self {
        Self::with_store(Store::in_memory().unwrap())
    }

    fn with_database() -> (Self, Database) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.db");
        let server = Self::with_store(Store::open(&path).unwrap());
        let connection = Connection::open(path).unwrap();
        (server, Database(Arc::new((Mutex::new(connection), folder))))
    }

    fn with_store(store: Store) -> Self {
        let backend = Backend::default();
        let sandboxes = Sandboxes::new(store.clone(), backend.clone(), LIMITS);
        let api = router(
            sandboxes.clone(),
            ApiKey::new(KEY).unwrap(),
            "http://preview.test".parse().unwrap(),
        );
        Self {
            api,
            sandboxes,
            store,
            backend,
        }
    }

    async fn call(&self, method: &str, path: &str, body: &str) -> (StatusCode, Vec<u8>) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/v1{path}"))
            .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
            .body(Body::from(body.to_owned()))
            .unwrap();
        let answer = self.api.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        (status, body.to_vec())
    }

    /// Sends a request that must work.
    async fn ok<T: DeserializeOwned>(&self, method: &str, path: &str, body: &str) -> T {
        let (status, body) = self.call(method, path, body).await;
        assert!(status.is_success(), "{method} {path}: {status}");
        serde_json::from_slice(&body).unwrap()
    }

    /// Sends a request that must fail, and returns the error code.
    async fn refused(&self, method: &str, path: &str, body: &str) -> String {
        let (status, body) = self.call(method, path, body).await;
        assert!(!status.is_success(), "{method} {path} worked");
        let error: Value = serde_json::from_slice(&body).unwrap();
        error["code"].as_str().unwrap().to_owned()
    }

    /// Creates a sandbox that has a file with its own ID in it.
    async fn create(&self) -> String {
        let made: Sandbox = self.ok("POST", "/sandboxes", r#"{"name":"demo"}"#).await;
        let path = format!("/sandboxes/{}/files?path=/work/mark", made.id);
        self.call("PUT", &path, &made.id).await;
        made.id
    }

    async fn mark(&self, id: &str) -> String {
        let path = format!("/sandboxes/{id}/files?path=/work/mark");
        String::from_utf8(self.call("GET", &path, "").await.1).unwrap()
    }

    async fn state(&self, id: &str) -> State {
        self.store.get(id.into()).await.unwrap().unwrap().state
    }
}

#[tokio::test]
async fn a_paused_sandbox_keeps_its_files_and_frees_its_place() {
    let server = Server::new();
    let id = server.create().await;
    let path = format!("/sandboxes/{id}");

    let paused: Sandbox = server.ok("POST", &format!("{path}/pause"), "").await;
    assert_eq!(
        (paused.state, paused.expires_at.as_str()),
        (State::Paused, "")
    );
    let info: Value = server.ok("GET", "/server", "").await;
    let used = json!({ "sandboxes": 0, "cpus": 0, "memory_mb": 0, "saved": 1 });
    assert_eq!((&info["used"], &info["can_save"]), (&used, &json!(true)));

    let exec = format!("{path}/exec");
    let command = r#"{"command":"ls"}"#;
    assert_eq!(server.refused("POST", &exec, command).await, "paused");
    let again = server.refused("POST", &format!("{path}/pause"), "").await;
    assert_eq!(again, "paused");

    server.sandboxes.clean_up().await.unwrap();
    let resumed: Sandbox = server
        .ok(
            "POST",
            &format!("{path}/resume"),
            r#"{"timeout_minutes":5}"#,
        )
        .await;
    assert_eq!(resumed.state, State::Running);
    assert!(!resumed.expires_at.is_empty());
    assert_eq!(server.mark(&id).await, id);
    let again = server.refused("POST", &format!("{path}/resume"), "").await;
    assert_eq!(again, "already_running");
}

#[tokio::test]
async fn a_sandbox_can_only_resume_if_there_is_room() {
    let server = Server::new();
    let id = server.create().await;
    let _: Sandbox = server
        .ok("POST", &format!("/sandboxes/{id}/pause"), "")
        .await;
    let _: Sandbox = server
        .ok("POST", "/sandboxes", r#"{"memory_mb":2000}"#)
        .await;
    let resume = format!("/sandboxes/{id}/resume");
    assert_eq!(server.refused("POST", &resume, "").await, "no_capacity");
    assert_eq!(server.state(&id).await, State::Paused);
}

#[tokio::test]
async fn a_failed_pause_or_resume_loses_nothing() {
    let server = Server::new();
    let id = server.create().await;
    let expires_at = server
        .store
        .get(id.clone())
        .await
        .unwrap()
        .unwrap()
        .expires_at;
    let (pause, resume) = (
        format!("/sandboxes/{id}/pause"),
        format!("/sandboxes/{id}/resume"),
    );

    server.backend.disk_full.store(true, Ordering::Relaxed);
    assert_eq!(server.refused("POST", &pause, "").await, "backend_failed");
    let kept = server.store.get(id.clone()).await.unwrap().unwrap();
    assert_eq!((kept.state, kept.expires_at), (State::Running, expires_at));
    assert_eq!(server.mark(&id).await, id);

    server.backend.disk_full.store(false, Ordering::Relaxed);
    let _: Sandbox = server.ok("POST", &pause, "").await;
    server.backend.no_slot.store(true, Ordering::Relaxed);
    assert_eq!(server.refused("POST", &resume, "").await, "start_failed");
    let kept = server.store.get(id.clone()).await.unwrap().unwrap();
    assert_eq!((kept.state, kept.expires_at.as_str()), (State::Paused, ""));

    server.backend.no_slot.store(false, Ordering::Relaxed);
    let _: Sandbox = server.ok("POST", &resume, "").await;
    assert_eq!(server.mark(&id).await, id);
}

#[tokio::test]
async fn a_sandbox_that_dies_while_pausing_is_failed() {
    let server = Server::new();
    let id = server.create().await;
    server.backend.dies.store(true, Ordering::Relaxed);
    let pause = format!("/sandboxes/{id}/pause");
    assert_eq!(server.refused("POST", &pause, "").await, "backend_failed");
    assert_eq!(server.state(&id).await, State::Failed);
}

#[tokio::test]
async fn sandboxes_start_from_a_snapshot() {
    let server = Server::new();
    let id = server.create().await;
    let saved: Snapshot = server
        .ok(
            "POST",
            &format!("/sandboxes/{id}/snapshot"),
            r#"{"name":"ready"}"#,
        )
        .await;
    assert_eq!((saved.name.as_str(), saved.memory_mb), ("ready", 512));
    assert_eq!(server.state(&id).await, State::Running);
    server.sandboxes.clean_up().await.unwrap();

    let body = json!({ "snapshot": saved.id }).to_string();
    let copy: Sandbox = server.ok("POST", "/sandboxes", &body).await;
    assert_ne!(copy.id, id);
    let with_size = json!({ "snapshot": saved.id, "cpus": 1 }).to_string();
    assert_eq!(
        server.refused("POST", "/sandboxes", &with_size).await,
        "invalid_snapshot"
    );

    let path = format!("/snapshots/{}", saved.id);
    let listed: Vec<Snapshot> = server.ok("GET", "/snapshots", "").await;
    assert_eq!(listed, [server.ok::<Snapshot>("GET", &path, "").await]);
    for _ in 0..2 {
        let (status, _) = server.call("DELETE", &path, "").await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(server.refused("GET", &path, "").await, "not_found");
    assert_eq!(
        server.refused("POST", "/sandboxes", &body).await,
        "not_found"
    );
    assert!(server.backend.saved().await.unwrap().is_empty());
    assert_eq!(server.mark(&copy.id).await, id);
}

#[tokio::test]
async fn a_fork_makes_all_copies_or_none() {
    let server = Server::new();
    let id = server.create().await;
    let fork = format!("/sandboxes/{id}/fork");
    let copies: Vec<Sandbox> = server.ok("POST", &fork, r#"{"count":2}"#).await;
    assert_eq!(copies.len(), 2);
    for copy in &copies {
        assert_eq!((copy.state, copy.name.as_str()), (State::Running, "demo"));
        assert_eq!(server.mark(&copy.id).await, id);
    }

    // Only one more fits.
    let full = server.refused("POST", &fork, r#"{"count":2}"#).await;
    assert_eq!(full, "no_capacity");
    let _: Value = server.ok("GET", "/server", "").await;
    let (status, _) = server
        .call("DELETE", &format!("/sandboxes/{}", copies[0].id), "")
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The second copy can't start, so the first one is removed again.
    *server.backend.starts_left.lock().unwrap() = Some(1);
    let failed = server.refused("POST", &fork, r#"{"count":2}"#).await;
    assert_eq!(failed, "start_failed");
    assert_eq!(server.store.list().await.unwrap().len(), 2);
    assert_eq!(server.backend.list().await.unwrap().len(), 2);
    assert!(server.backend.saved().await.unwrap().is_empty());

    for count in [0, 6] {
        let body = json!({ "count": count }).to_string();
        assert_eq!(server.refused("POST", &fork, &body).await, "invalid_count");
    }
}

#[tokio::test]
async fn only_so_much_can_be_saved() {
    let server = Server::new();
    let id = server.create().await;
    let snapshot = format!("/sandboxes/{id}/snapshot");
    for _ in 0..2 {
        let _: Snapshot = server.ok("POST", &snapshot, "").await;
    }
    let pause = format!("/sandboxes/{id}/pause");
    for path in [&snapshot, &pause] {
        assert_eq!(server.refused("POST", path, "").await, "save_limit_reached");
    }
    assert_eq!(server.state(&id).await, State::Running);
}

#[tokio::test]
async fn a_crash_while_saving_is_cleaned_up() {
    let server = Server::new();
    // This one was completely saved before the crash, and the next one was not.
    let (saved, lost) = (server.create().await, server.create().await);
    for id in [&saved, &lost] {
        let moved = server.store.begin_pause(id.clone(), 2, None).await.unwrap();
        assert_eq!(moved, Move::Moved);
    }
    server.backend.fake.pause(&saved).await.unwrap();
    server.backend.fake.stop(&lost).await.unwrap();
    // A snapshot whose record was never written.
    let other = server.create().await;
    server
        .backend
        .fake
        .snapshot(&other, "orphan")
        .await
        .unwrap();

    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.state(&saved).await, State::Paused);
    assert_eq!(server.state(&lost).await, State::Failed);
    assert_eq!(server.backend.saved().await.unwrap().join(","), saved);

    // Deleting a paused sandbox also deletes what was saved.
    server
        .call("DELETE", &format!("/sandboxes/{saved}"), "")
        .await;
    assert!(server.backend.saved().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_sandbox_that_is_paused_during_clean_up_is_kept() {
    let server = Server::new();
    let id = server.create().await;
    *server.backend.pause_after_list.lock().unwrap() = Some((server.store.clone(), id.clone()));
    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.state(&id).await, State::Paused);
    let resume = format!("/sandboxes/{id}/resume");
    let _: Sandbox = server.ok("POST", &resume, "").await;
    assert_eq!(server.mark(&id).await, id);
}

#[tokio::test]
async fn a_sandbox_goes_on_if_its_refused_pause_could_not_be_recorded() {
    let (server, database) = Server::with_database();
    let id = server.create().await;
    let before = server.store.get(id.clone()).await.unwrap();
    server.backend.disk_full.store(true, Ordering::Relaxed);
    let pause = format!("/sandboxes/{id}/pause");
    let refused = database.while_broken(server.refused("POST", &pause, ""));
    assert_eq!(refused.await, "internal");
    assert_eq!(server.state(&id).await, State::Pausing);
    // As long as the database doesn't work, nothing happens to the sandbox.
    let cleaned = database.while_broken(server.sandboxes.clean_up()).await;
    assert!(cleaned.is_err());

    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.store.get(id.clone()).await.unwrap(), before);
    assert_eq!(server.mark(&id).await, id);
}

#[tokio::test]
async fn a_resumed_sandbox_goes_on_if_that_could_not_be_recorded() {
    let (server, database) = Server::with_database();
    let id = server.create().await;
    let path = format!("/sandboxes/{id}");
    let _: Sandbox = server.ok("POST", &format!("{path}/pause"), "").await;
    let resume = format!("{path}/resume");
    let refused = database.while_broken(server.refused("POST", &resume, ""));
    assert_eq!(refused.await, "internal");
    let left = server.store.get(id.clone()).await.unwrap().unwrap();
    assert_eq!(left.state, State::Starting);
    // A create that never finished has the same record, but nobody was told about it.
    let half = Sandbox {
        id: "half".into(),
        ..left
    };
    server.store.insert(vec![half], LIMITS).await.unwrap();
    server.backend.fake.start(&spec("half")).await.unwrap();

    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.state(&id).await, State::Running);
    assert_eq!(server.mark(&id).await, id);
    assert_eq!(server.state("half").await, State::Failed);
    assert_eq!(server.backend.list().await.unwrap(), [id]);
}

/// Clean-up lists everything first, so each of these happens when its lists are already old.
#[tokio::test]
async fn a_result_that_is_lost_during_clean_up_loses_no_files() {
    let (server, database) = Server::with_database();
    let id = server.create().await;
    let surprise = |pause: bool, resume: bool| -> Surprise {
        let (sandboxes, database, id) = (server.sandboxes.clone(), database.clone(), id.clone());
        Box::pin(async move {
            if pause && resume {
                sandboxes.pause(&id).await.unwrap();
            } else if pause {
                let paused = database.while_broken(sandboxes.pause(&id)).await;
                assert!(paused.is_err());
            }
            if resume {
                let resumed = database.while_broken(sandboxes.resume(&id, None)).await;
                assert!(resumed.is_err());
            }
        })
    };
    let surprises = |all| *server.backend.after_saved.lock().unwrap() = all;

    // It's still in the list of VMs, but now it's saved.
    surprises(vec![surprise(true, false)]);
    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.state(&id).await, State::Paused);

    // It's still in the list of saves, but now it runs.
    surprises(vec![surprise(false, true)]);
    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.state(&id).await, State::Running);
    assert_eq!(server.mark(&id).await, id);

    // Its record was already checked. Correcting the next one lists the saves again.
    let other = server.create().await;
    server.store.begin_pause(other, 9, None).await.unwrap();
    surprises(vec![surprise(true, true), Box::pin(async {})]);
    for state in [State::Starting, State::Running] {
        server.sandboxes.clean_up().await.unwrap();
        assert_eq!(server.state(&id).await, state);
    }
    assert_eq!(server.mark(&id).await, id);
}

#[tokio::test]
async fn records_of_lost_files_are_corrected() {
    let server = Server::new();
    let (id, other) = (server.create().await, server.create().await);
    let _: Sandbox = server
        .ok("POST", &format!("/sandboxes/{id}/pause"), "")
        .await;
    let snapshot: Snapshot = server
        .ok("POST", &format!("/sandboxes/{other}/snapshot"), "")
        .await;
    for saved in [&id, &snapshot.id] {
        server.backend.fake.delete_saved(saved).await.unwrap();
    }
    server.sandboxes.clean_up().await.unwrap();
    assert_eq!(server.state(&id).await, State::Failed);
    assert!(server.store.snapshots().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_lost_answer_is_explained() {
    let server = Server::new();
    let id = server.create().await;
    let exec = format!("/sandboxes/{id}/exec");
    for (action, code) in [
        ("", "backend_failed"),
        ("snapshot", "interrupted"),
        ("pause", "paused"),
    ] {
        let (cut, receiver) = oneshot::channel();
        *server.backend.cut.lock().unwrap() = Some(receiver);
        let command = server.refused("POST", &exec, r#"{"command":"sleep 9"}"#);
        let other = async {
            // Until the command is on its way.
            while server.backend.cut.lock().unwrap().is_some() {
                tokio::task::yield_now().await;
            }
            if !action.is_empty() {
                let path = format!("/sandboxes/{id}/{action}");
                let (status, _) = server.call("POST", &path, "").await;
                assert!(status.is_success());
            }
            cut.send(()).unwrap();
        };
        assert_eq!(tokio::join!(command, other).0, code);
    }
}

#[tokio::test]
async fn a_sandbox_can_be_paused_instead_of_deleted_when_its_time_is_up() {
    let server = Server::new();
    let made: Sandbox = server
        .ok("POST", "/sandboxes", r#"{"pause_on_timeout":true}"#)
        .await;
    assert!(made.pause_on_timeout);
    // Created sandboxes can't be over already, so this makes the records directly.
    for id in ["paused", "kept"] {
        let over = Sandbox {
            id: id.into(),
            state: State::Starting,
            expires_at: "2026-01-01T00:00:00Z".into(),
            ..made.clone()
        };
        server.store.insert(vec![over], LIMITS).await.unwrap();
        server.store.finish_start(id.into(), Ok(())).await.unwrap();
        server.backend.fake.start(&spec(id)).await.unwrap();
        // An extension at the last moment counts.
        let early = Some("2025-12-31T23:59:59Z".to_owned());
        let moved = server.store.begin_pause(id.into(), 9, early).await.unwrap();
        assert_eq!(moved, Move::WrongState);
        // Clean-up must leave it alone.
        server.sandboxes.clean_up().await.unwrap();
        assert_eq!(server.state(id).await, State::Running);

        let disk_full = id == "kept";
        server.backend.disk_full.store(disk_full, Ordering::Relaxed);
        server.sandboxes.pause_expired().await.unwrap();
    }
    assert_eq!(server.state("paused").await, State::Paused);
    // It could not be saved, so it goes on for a while instead of being lost.
    let kept = server.store.get("kept".into()).await.unwrap().unwrap();
    assert_eq!(kept.state, State::Running);
    assert!(kept.expires_at.as_str() > "2026-12-01");
    assert_eq!(server.state(&made.id).await, State::Running);
}

#[tokio::test]
async fn only_a_sandbox_that_may_be_saved_outlives_its_time() {
    let server = Server::new();
    let made: Sandbox = server
        .ok("POST", "/sandboxes", r#"{"pause_on_timeout":true}"#)
        .await;
    for (id, reason) in [
        ("crashed", "the VM stopped"),
        ("saved", "the sandbox stopped while it was being paused"),
        ("crash", "the server stopped while this was being paused"),
    ] {
        let over = Sandbox {
            id: id.into(),
            state: State::Starting,
            expires_at: "2026-01-01T00:00:00Z".into(),
            ..made.clone()
        };
        server.store.insert(vec![over], LIMITS).await.unwrap();
        let failed = server.store.finish_start(id.into(), Err(reason.into()));
        failed.await.unwrap();
    }
    let fake = &server.backend.fake;
    fake.snapshot(&made.id, "saved").await.unwrap();
    server.sandboxes.clean_up().await.unwrap();
    assert!(server.store.get("crashed".into()).await.unwrap().is_none());
    assert_eq!(server.state("crash").await, State::Failed);
    // The clean-up found the save, so nothing is lost.
    assert_eq!(server.state("saved").await, State::Paused);
}
