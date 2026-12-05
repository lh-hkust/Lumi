//! The session maintenance lane's integration suite (T 3.3 /
//! FR-AC-05/06): the event chain end-to-end — the maintenance
//! primitive's invalidation lands on the broadcast channel **and**
//! crosses the app-side forwarder onto the `session_expired` Tauri
//! event, which is what the Shell (账号页 badge + 任务行 marker)
//! subscribes to (ACC-02's 事件订阅断言: the Shell receives
//! `session_expired`).
//!
//! The mock runtime (`tauri::test`) stands in for the app shell — the
//! same forwarder `init_account_state` starts in production; the
//! in-memory store + the static master key keep the suite off the real
//! database and vault; the scripted probe keeps it off the platform.
//!
//! The N1 / cadence / verdict matrix lives in the maintenance module's
//! own (paused-clock) suite; this file pins the *bridge*: domain event
//! → forwarder → Tauri event, payload shape and all.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::login::complete_login;
use lumicatch_lib::account::maintenance::InspectionOutcome;
use lumicatch_lib::account::probe::{ProbeError, ProbeOutcome, SessionProbe};
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::account::{AccountService, NoAccountBindings, SessionStatus};
use lumicatch_lib::app::spawn_session_expired_forwarder;

/// The suite's probe: every answer is scripted at construction (the
/// maintenance lane asks one question per pass).
struct ScriptedProbe {
    answer: Result<ProbeOutcome, ProbeError>,
}

#[async_trait]
impl SessionProbe for ScriptedProbe {
    async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
        self.answer.clone()
    }
}

fn login_required_probe() -> Arc<ScriptedProbe> {
    Arc::new(ScriptedProbe {
        answer: Ok(ProbeOutcome::LoginRequired),
    })
}

fn valid_probe() -> Arc<ScriptedProbe> {
    Arc::new(ScriptedProbe {
        answer: Ok(ProbeOutcome::Valid),
    })
}

/// One captured `session_expired` payload — the whole shape that may
/// cross the bridge (nothing else: INV-ACC-01's payload contract).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CapturedEvent {
    /// The canary field: `session_expired` carries no status — a
    /// non-empty value here would mean some other event's shape
    /// crossed the bridge.
    status: String,
    account_id: Option<String>,
    platform: Option<String>,
}

/// A mock app whose `session_expired` events land in a shared list —
/// the Shell's listener (the accounts page's subscription), minus the
/// window. The same forwarder the production wiring starts relays into
/// it. Returns the app and the captured-events sink.
fn listening_app(
    service: Arc<AccountService>,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    Arc<Mutex<Vec<CapturedEvent>>>,
) {
    use tauri::Listener;
    let app = tauri::test::mock_app();
    spawn_session_expired_forwarder(app.handle().clone(), service);
    let sink: Arc<Mutex<Vec<CapturedEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let listener_sink = Arc::clone(&sink);
    app.handle().listen("session_expired", move |event| {
        if let Ok(payload) = serde_json::from_str::<serde_json::Value>(event.payload()) {
            listener_sink.lock().expect("the sink").push(CapturedEvent {
                status: payload["status"].as_str().unwrap_or_default().to_owned(),
                account_id: payload["account_id"].as_str().map(str::to_owned),
                platform: payload["platform"].as_str().map(str::to_owned),
            });
        }
    });
    (app, sink)
}

/// Waits (bounded, scheduling-paced) for the listener to have captured
/// `want` events — the forwarder task runs on tauri's runtime, so the
/// delivery needs a scheduling wait, never a timing assertion.
async fn await_captured(sink: &Arc<Mutex<Vec<CapturedEvent>>>, want: usize) {
    for _ in 0..100 {
        if sink.lock().expect("the sink").len() >= want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the listener never captured {want} events");
}

/// The harness: an in-memory service over the static key, one landed
/// account, and the app whose listener stands in for the Shell.
struct Harness {
    service: Arc<AccountService>,
    store: Arc<AccountStore>,
    sink: Arc<Mutex<Vec<CapturedEvent>>>,
    account_id: String,
}

impl Harness {
    fn with_probe(probe: Arc<dyn SessionProbe>) -> Self {
        let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let service = Arc::new(AccountService::with_parts(
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(NoAccountBindings),
            probe,
        ));
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "maintenance-it-a".to_owned()),
            ("ttwid".to_owned(), "maintenance-it-ttwid".to_owned()),
        ]);
        let account_id =
            complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("landing");
        let (_app, sink) = listening_app(Arc::clone(&service));
        Self {
            service,
            store,
            sink,
            account_id,
        }
    }

    fn captured(&self) -> Vec<CapturedEvent> {
        self.sink.lock().expect("the sink").clone()
    }
}

/// 事件订阅断言 (ACC-02): an invalidation the maintenance lane lands
/// crosses the whole chain — the domain event → the forwarder → the
/// `session_expired` Tauri event — and the Shell's listener receives
/// exactly the §3 payload: account_id + platform, nothing else.
#[tokio::test]
async fn the_shell_receives_session_expired_through_the_forwarder() {
    let harness = Harness::with_probe(login_required_probe());
    let account_id = harness.account_id.clone();

    let outcome = harness
        .service
        .inspect_session(&account_id)
        .await
        .expect("the inspection runs");
    assert_eq!(outcome, InspectionOutcome::Invalidated);
    assert_eq!(
        harness
            .store
            .get(&account_id)
            .expect("get")
            .expect("row")
            .status,
        SessionStatus::Expired
    );

    await_captured(&harness.sink, 1).await;
    let captured = harness.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(
        captured[0],
        CapturedEvent {
            status: String::new(),
            account_id: Some(account_id),
            platform: Some("douyin".to_owned()),
        }
    );
}

/// The channel's silence discipline: a passing inspection (A1) and an
/// unverifiable one both land **no** Tauri event — only the
/// invalidation announces (ACC-02's 状态变更立即发事件, and only that
/// change).
#[tokio::test]
async fn passing_and_unverifiable_inspections_emit_nothing() {
    let valid = Harness::with_probe(valid_probe());
    valid
        .service
        .inspect_session(&valid.account_id)
        .await
        .expect("the inspection runs");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(valid.captured().is_empty(), "A1 emits no event");

    let unreachable = Harness::with_probe(Arc::new(ScriptedProbe {
        answer: Err(ProbeError::Network("the mock transport is down".to_owned())),
    }));
    unreachable
        .service
        .inspect_session(&unreachable.account_id)
        .await
        .expect("the inspection runs");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        unreachable.captured().is_empty(),
        "unverifiable emits no event"
    );
}
