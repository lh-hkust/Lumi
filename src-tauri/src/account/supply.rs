//! The run-session supply (T 3.4 / FR-AC-07 + FR-DL-05/06): the
//! Identity context's two answers to the acquisition engine's account
//! questions — "may this task be created bound to the account?"
//! (J3's creation hard rule) and "may this run use the account's
//! session — and here it is" (A2's execution gate + the
//! `provide_session` supply).
//!
//! # The two lanes
//!
//! * **The creation gate** ([`RunSessionSource::creation_gate`]): J3's
//!   规约 — 绝不带着失效 Session 创建注定失败的任务. It reads the
//!   **persisted** status only: `active` lets the creation through,
//!   every other stored state (expired/aborted/logging_in) refuses
//!   with the status so the UI can prompt the re-login (J3-E). No
//!   probe runs here — the creation decision is a row fact; the
//!   before-use inspection (below) runs moments later when the
//!   first run starts, which for the J3 flow (创建即执行) is the
//!   task-time detection by another name. A session that fell between
//!   the two is caught by the execution gate.
//! * **The execution gate + supply** ([`RunSessionSource::provide_session`]):
//!   the run-start check A2 pins — the bound account already expired
//!   when the task fires (scheduled or manual) → the run blocks
//!   run-level with `login_expired` (ACC-02: 不静默重试), never a
//!   silent retry. Still `active` → the **before-use inspection**
//!   (ACC-01's 任务使用前 detection, [`AccountService::inspect_session`])
//!   runs: `Unverifiable` = 放行 (an unreachable platform must not
//!   block a task whose own request would answer `LoginExpired`
//!   anyway), `Invalidated` = the run blocks. The session that
//!   survives is unsealed (INV-ACC-01: in-memory, per-request), wrapped
//!   in the redacted-Debug [`AdapterSession`], and handed to the
//!   caller — which threads it onto the adapter's per-call `session`
//!   parameter (the `provide_session` contract the context map names).
//!   `last_used_at` is stamped **after** the gate passes (a refused
//!   run is not a use).
//!
//! # Session-safety discipline (INV-ACC-01)
//!
//! The unsealed header exists inside one method call; it never reaches
//! a log line (the [`AdapterSession`] wrapper cannot render — its
//! `Debug` is a redacted marker), never crosses a DTO, and never
//! persists. The lane's log lines carry ids, statuses, and outcomes
//! only.

use async_trait::async_trait;

use crate::account::session::SessionStatus;
use crate::account::store::AccountRecord;
use crate::platform::contract::AdapterSession;

/// The creation gate's answer (J3's hard rule: never bind a task to a
/// session that is not `active`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreationGate {
    /// The persisted status is `active` — the creation proceeds with
    /// the account's record (the platform half of the task's target
    /// resolution).
    Active(AccountRecord),
    /// The persisted status is not `active` (expired / aborted /
    /// logging_in) — refuse the creation; the UI prompts the re-login
    /// (J3-E: 阻止创建 + 提示重新登录).
    Refused {
        /// The account that was asked about.
        account_id: String,
        /// The stored status that refused it.
        status: SessionStatus,
    },
    /// No account row carries the id (deleted between the card render
    /// and the click).
    Missing {
        /// The unknown account id.
        account_id: String,
    },
}

/// The execution gate's answer (A2): one run's session, gated,
/// inspected, and unsealed — or the refusal that blocks it.
#[derive(Debug, Clone)]
pub enum RunSession {
    /// Active, before-use inspected (`Unverifiable` = 放行), unsealed,
    /// `last_used_at` stamped. `AdapterSession`'s `Debug` is a redacted
    /// marker — the credential cannot render (INV-ACC-01).
    Ready {
        /// The account record (identity + status facts only).
        account: AccountRecord,
        /// The unsealed cookie header's anti-corruption view.
        session: AdapterSession,
    },
    /// The bound account's session is not usable at run time — the run
    /// blocks run-level with `login_expired` (ACC-02, FR-AC-07-A2:
    /// 失败原因=登录失效, no silent retry).
    NotUsable {
        /// The account the run was bound to.
        account_id: String,
        /// The status that refused the use.
        status: SessionStatus,
    },
    /// The bound account no longer exists (deleted while bound) — the
    /// run blocks the same way: an account-less session is not usable.
    Missing {
        /// The deleted account's id.
        account_id: String,
    },
}

/// The session-supply lane's failure surface (infra faults: store
/// reads, unseal, blocking-pool panics — never a "not active" answer,
/// which is a typed [`RunSession`] variant).
#[derive(Debug, thiserror::Error)]
#[error("the session supply failed: {0}")]
pub struct SupplyError(pub String);

impl From<crate::account::AccountStoreError> for SupplyError {
    fn from(error: crate::account::AccountStoreError) -> Self {
        Self(error.to_string())
    }
}

impl From<crate::account::MaintenanceError> for SupplyError {
    fn from(error: crate::account::MaintenanceError) -> Self {
        Self(error.to_string())
    }
}

/// The account-bound engine's session port (T 3.4): the acquisition
/// context calls it at the two moments ACC-01/J3 name — task creation
/// and run start — and the Identity context answers with the gate
/// verdicts plus (when the gate passes) the unsealed session the
/// adapter's requests carry.
///
/// Production implements this on [`AccountService`] (one probe seam,
/// one store); the automated suites script it (the Session 状态 ×
/// 创建/触发 matrix is driven over the real service with a scripted
/// probe, or over a mock when only the engine's reaction matters).
#[async_trait]
pub trait RunSessionSource: Send + Sync {
    /// J3's creation hard check: the persisted status only (see the
    /// module docs for why no probe runs here).
    async fn creation_gate(&self, account_id: &str) -> Result<CreationGate, SupplyError>;

    /// The execution gate + supply: before-use inspection, unseal,
    /// `last_used_at` stamp (see the module docs).
    async fn provide_session(&self, account_id: &str) -> Result<RunSession, SupplyError>;
}

/// Runs one blocking store read through the pool (the storage
/// convention) and maps its failure onto [`SupplyError`].
async fn blocking_read<T, F>(operation: F) -> Result<T, SupplyError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, crate::account::AccountStoreError> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| SupplyError(error.to_string()))?
        .map_err(SupplyError::from)
}

#[async_trait]
impl RunSessionSource for crate::account::AccountService {
    async fn creation_gate(&self, account_id: &str) -> Result<CreationGate, SupplyError> {
        let store = std::sync::Arc::clone(&self.store);
        let read_id = account_id.to_owned();
        let record = blocking_read(move || store.get(&read_id)).await?;
        Ok(match record {
            Some(record) if record.status == SessionStatus::Active => CreationGate::Active(record),
            Some(record) => CreationGate::Refused {
                account_id: record.account_id,
                status: record.status,
            },
            None => CreationGate::Missing {
                account_id: account_id.to_owned(),
            },
        })
    }

    async fn provide_session(&self, account_id: &str) -> Result<RunSession, SupplyError> {
        // 1. The persisted-status gate (A2): anything but `active`
        //    blocks the run — expired/aborted/logging_in are all "the
        //    session is not usable now".
        let store = std::sync::Arc::clone(&self.store);
        let gate_id = account_id.to_owned();
        let record = blocking_read(move || store.get(&gate_id)).await?;
        let mut record = match record {
            Some(record) => record,
            None => {
                return Ok(RunSession::Missing {
                    account_id: account_id.to_owned(),
                })
            }
        };
        if record.status != SessionStatus::Active {
            tracing::info!(
                account_id = %record.account_id,
                status = record.status.code(),
                "the bound account's session is not active; the run blocks (ACC-02)"
            );
            return Ok(RunSession::NotUsable {
                account_id: record.account_id,
                status: record.status,
            });
        }

        // 2. The before-use inspection (ACC-01 任务使用前): `Unverifiable`
        //    = 放行 (module docs). A negative answer (invalidated, or
        //    the row moved under the inspection — including the
        //    stale-verdict guard's "the row stands" case) is settled by
        //    a **fresh read**: whatever the concurrent writer left on
        //    the row is the truth this run gates on. A recovery racing
        //    the inspection lets the run proceed on the *recovered*
        //    cookies — the unseal below reads them off the row.
        let account_id = record.account_id.clone();
        if !matches!(
            self.inspect_session(&account_id).await?,
            crate::account::InspectionOutcome::StillActive
                | crate::account::InspectionOutcome::Unverifiable
        ) {
            let store = std::sync::Arc::clone(&self.store);
            let recheck_id = account_id.clone();
            let fresh = blocking_read(move || store.get(&recheck_id)).await?;
            match fresh {
                Some(fresh) if fresh.status == SessionStatus::Active => {
                    tracing::debug!(
                        account_id = %fresh.account_id,
                        "the row recovered under the before-use inspection; the run proceeds on the fresh record"
                    );
                    record = fresh;
                }
                Some(fresh) => {
                    return Ok(RunSession::NotUsable {
                        account_id: fresh.account_id,
                        status: fresh.status,
                    });
                }
                None => return Ok(RunSession::Missing { account_id }),
            }
        }

        // 3. The unseal + supply: the sealed set comes off the row and
        //    opens under the row's own key (in-memory, INV-ACC-01);
        //    the header rides the redacted-Debug wrapper from here on.
        let service = self.clone_parts();
        let unseal_id = record.account_id.clone();
        let header = tokio::task::spawn_blocking(move || -> Result<Option<String>, SupplyError> {
            let Some(sealed) = service.store.sealed_cookies(&unseal_id)? else {
                return Ok(None);
            };
            let record = service.store.get(&unseal_id)?.ok_or_else(|| {
                SupplyError(format!("the account {unseal_id} vanished mid-supply"))
            })?;
            let header = service
                .cipher
                .open(&unseal_id, &record.platform, &sealed)
                .map_err(|error| SupplyError(error.to_string()))?;
            Ok(Some(header))
        })
        .await
        .map_err(|error| SupplyError(error.to_string()))??;
        let Some(header) = header else {
            // A row that holds no sealed set cannot supply a session —
            // a corrupt-state refusal, same blocking lane.
            return Ok(RunSession::NotUsable {
                account_id: record.account_id,
                status: SessionStatus::Expired,
            });
        };

        // 4. The use stamp (T 3.1's reserved column, this lane's
        //    writer): only now — the gate passed and the session is
        //    on its way to a run.
        let used_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let service = self.clone_parts();
        let stamp_id = record.account_id.clone();
        let stamped = blocking_read(move || service.store.touch_used(&stamp_id, &used_at)).await?;
        if !stamped {
            tracing::debug!(
                account_id = %record.account_id,
                "the use stamp found no row (the account moved on)"
            );
        }

        // Ids and facts only — the header itself never reaches a log
        // line (the wrapper's redacted `Debug` is the guard).
        tracing::info!(
            account_id = %record.account_id,
            platform = %record.platform,
            "the bound session passed the execution gate; supplying to the run"
        );
        Ok(RunSession::Ready {
            account: record,
            session: AdapterSession::new(header),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::cookies::KeyCookies;
    use crate::account::probe::{ProbeError, ProbeOutcome};
    use crate::account::{AccountBindings, AccountStore, NoAccountBindings};
    use async_trait::async_trait;
    use std::sync::Arc;

    /// A scripted probe whose answer a closure computes — the
    /// stale-verdict scenario needs the probe to move the row *while*
    /// it "is in flight".
    struct ScriptedProbe<F: Fn() + Send + Sync> {
        before_answer: F,
        answer: Result<ProbeOutcome, ProbeError>,
    }

    #[async_trait]
    impl<F: Fn() + Send + Sync> crate::account::SessionProbe for ScriptedProbe<F> {
        async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
            (self.before_answer)();
            self.answer.clone()
        }
    }

    /// One landed active account (the harness's seed).
    fn landed_service() -> (
        Arc<crate::account::AccountService>,
        String,
        Arc<AccountStore>,
    ) {
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(
            crate::account::AccountCipher::new(&crate::account::StaticKeyProvider::zero())
                .expect("cipher"),
        );
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "supply-it-session".to_owned()),
            ("ttwid".to_owned(), "supply-it-ttwid".to_owned()),
        ]);
        let account_id = uuid::Uuid::new_v4().to_string();
        let sealed = cipher
            .seal(&account_id, "douyin", &cookies.to_cookie_header())
            .expect("seal");
        store
            .insert_active(
                &crate::account::NewAccount {
                    account_id: account_id.clone(),
                    platform: "douyin".to_owned(),
                    label: "supply-it".to_owned(),
                    created_at: "2026-12-05T08:00:00Z".to_owned(),
                },
                &sealed,
            )
            .expect("insert");
        let service = Arc::new(crate::account::AccountService::with_parts(
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(NoAccountBindings) as Arc<dyn AccountBindings>,
            Arc::new(crate::account::DouyinSessionProbe::new()),
        ));
        (service, account_id, store)
    }

    /// The creation gate's matrix: `active` answers the record; every
    /// other persisted state refuses with the status; an unknown id
    /// answers Missing (J3's hard rule — the account-side half of the
    /// engine suite's matrix).
    #[tokio::test]
    async fn creation_gate_reads_the_persisted_status() {
        let (service, account_id, store) = landed_service();
        match service.creation_gate(&account_id).await.expect("gate") {
            CreationGate::Active(record) => {
                assert_eq!(record.account_id, account_id);
                assert_eq!(record.status, SessionStatus::Active);
            }
            other => panic!("the active row must gate through, got {other:?}"),
        }
        // The only machine-reachable falling edge: expired.
        service
            .apply_session_event(
                &account_id,
                crate::account::SessionEvent::SessionInvalidated,
            )
            .expect("the expiry edge");
        match service.creation_gate(&account_id).await.expect("gate") {
            CreationGate::Refused { status, .. } => assert_eq!(status, SessionStatus::Expired),
            other => panic!("the expired row must refuse, got {other:?}"),
        }
        match service.creation_gate("acc-unknown").await.expect("gate") {
            CreationGate::Missing { .. } => {}
            other => panic!("the unknown id must answer Missing, got {other:?}"),
        }
        let _ = store;
    }

    /// The execution gate + supply: the before-use inspection runs
    /// (probe answered Valid), the session equals the sealed header,
    /// and the use stamp lands (T 3.1's reserved column, this lane's
    /// writer).
    #[tokio::test]
    async fn provide_session_supplies_the_stored_header_and_stamps_the_use() {
        let (service, account_id, store) = landed_service();
        match service
            .provide_session(&account_id)
            .await
            .expect("the supply")
        {
            RunSession::Ready { account, session } => {
                assert_eq!(account.account_id, account_id);
                let sealed = store
                    .sealed_cookies(&account_id)
                    .expect("sealed")
                    .expect("the set");
                let header = service
                    .cipher
                    .open(&account_id, "douyin", &sealed)
                    .expect("unseal");
                assert_eq!(session.as_cookie_header(), header);
            }
            other => panic!("the active row must supply, got {other:?}"),
        }
        let record = store.get(&account_id).expect("get").expect("row");
        assert!(record.last_used_at.is_some(), "the use stamp landed");
        // The wrapper cannot render the credential (the structural
        // guard the red line leans on).
        let session = AdapterSession::new("sessionid=x");
        assert_eq!(format!("{session:?}"), "AdapterSession([redacted])");
    }

    /// The stale-verdict guard (T 3.3 挂账, landed with T 3.4): an
    /// invalidating verdict whose row was validated *after* the probe
    /// began refuses to stomp — the fresher login stands, and the
    /// supply that triggered the inspection still proceeds (Ready).
    /// The mid-flight stamp is written a couple of seconds ahead of
    /// the wall clock: the guard's comparison basis is the audit
    /// triple's RFC3339-Secs stamps, so a same-second stamp is the
    /// documented ≤1s residual window (equal, verdict proceeds) —
    /// the strictly-newer case is what the guard owns.
    #[tokio::test]
    async fn the_stale_verdict_guard_keeps_a_fresher_login() {
        let (service, account_id, store) = landed_service();
        // The row "recovers" (stamps its validation) while the probe is
        // in flight — the probe then answers LoginRequired anyway (it
        // judged the OLD cookie copy it read at the start).
        let stamping_store = Arc::clone(&store);
        let stamping_id = account_id.clone();
        let probe: Arc<dyn crate::account::SessionProbe> = Arc::new(ScriptedProbe {
            before_answer: move || {
                let stamp = (chrono::Utc::now() + chrono::Duration::seconds(2))
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                stamping_store
                    .touch_validated(&stamping_id, &stamp)
                    .expect("the concurrent validation stamps");
            },
            answer: Ok(crate::account::ProbeOutcome::LoginRequired),
        });
        let gated = Arc::new(crate::account::AccountService::with_parts(
            Arc::clone(&store),
            Arc::clone(&service.cipher),
            Arc::new(NoAccountBindings) as Arc<dyn AccountBindings>,
            probe,
        ));
        // The verdict is stale: the row keeps its active status (no
        // transition, no event), and the supply proceeds on it.
        match gated.provide_session(&account_id).await.expect("supply") {
            RunSession::Ready { .. } => {}
            other => panic!("the fresher login must stand, got {other:?}"),
        }
        assert_eq!(
            store.get(&account_id).expect("get").expect("row").status,
            SessionStatus::Active,
            "the stale verdict did not stomp the recovered row"
        );
    }
}
