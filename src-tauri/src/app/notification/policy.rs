//! The notification decision for a finished run (T 4.2 / FR-SH-12).
//!
//! The event mapping of `interaction/feedback-and-progress.md` §2, as one
//! pure function over the `run_finished` payload:
//!
//! | run outcome | system notification | tray badge |
//! |---|---|---|
//! | archived new works (`succeeded ≥ 1`) | yes — "新增 N 条已归档" | gains N |
//! | archived nothing new (all skipped / nothing found) | no (three questions all "no") | unchanged |
//! | works left uncompleted (partial / failed) | yes — reason in one sentence | gains whatever was archived |
//! | cancelled by the user | no (three questions all "no") | gains whatever was archived |
//!
//! and, over all of it, 免打扰: while quiet, an admitted notification is
//! held back — the tray badge is passive and still updates. The notification
//! switch (`notifications.enabled`) is the dispatcher's gate, not a fact
//! about the run, so it is not part of this decision.
//!
//! Every admitted notification carries the three answers that admitted it
//! ([`Notice::questions`]); a refused one is refused *because* its answers
//! are all "no" — the rule of `questions` is the only way a run outcome
//! goes silent here, with one exception stated by the spec: FB-06's
//! conditional merge. A run that failed because the bound account's
//! sign-in expired and archived nothing new is not told again *when the
//! sign-in-expired notification for that account's current expiry was
//! actually sent* — the user already heard about it. Every other run
//! outcome is told as usual, including that same failure when no such
//! notification went out (the run is bound to no account, the notification
//! was held back, or the account is gone).
//!
//! The "what should the user do" answer names where the notification sends
//! them: the task center, or — for a sign-in that expired — the accounts
//! page.

use crate::core::acquisition::state::RunFinished;
use crate::core::acquisition::task::RunState;

use super::questions::{NeedNow, NeedToKnow, NextStep, ThreeQuestions, Verdict};
use super::route::JumpTarget;

/// What one finished run means for the Shell's two notification surfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    /// New entries the user has not seen yet. The production badge reads
    /// the same fact straight from the event (`tray_badge::record_finished`
    /// reads `stats.succeeded`); this field is the decision's own record of
    /// it — the face the tests pin the matrix on. `0` when the run
    /// archived nothing new (全部跳过不打扰).
    pub(crate) new_entries: i64,
    /// The system notification to deliver; `None` when the run goes silent
    /// (three questions all "no") or 免打扰 holds it back.
    pub(crate) notice: Option<Notice>,
}

/// A notification the decision admits, with the answers that admitted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    /// The three answers recorded with the notification.
    pub(crate) questions: ThreeQuestions,
    /// Which notification this is — the facts its copy renders from.
    pub(crate) kind: NoticeKind,
}

/// The facts a notification copy renders from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    /// The run archived new works and nothing was left uncompleted.
    Completed {
        /// Works archived by this run (`stats.succeeded`).
        created: i64,
    },
    /// The run archived new works and left works uncompleted.
    Partial {
        /// Works archived by this run.
        created: i64,
        /// Works the run did not archive and did not skip.
        uncompleted: i64,
    },
    /// Works were left uncompleted and nothing new was archived.
    Failed {
        /// Works the run did not archive and did not skip; `0` for a
        /// run-level block that arrived before any work was discovered.
        uncompleted: i64,
        /// The failure reason's stable `errors.<code>` code, when the run
        /// recorded one.
        reason: Option<String>,
    },
}

/// Works the run neither archived nor skipped — the failed, the rejected,
/// and the ones a block or a cancel froze mid-flight.
fn uncompleted_of(run: &RunFinished) -> i64 {
    run.stats.total_items - run.stats.succeeded - run.stats.skipped
}

/// The failure code of a sign-in that expired mid-run.
pub(crate) const LOGIN_EXPIRED_CODE: &str = "login_expired";

/// Where the user should go for a notification (FR-SH-12-H1's two
/// destinations): a sign-in that expired is fixed on the accounts page;
/// everything else — the archived works, the uncompleted ones, their
/// reasons and retries — is inspected in the task center.
fn jump_target_for(kind: &NoticeKind) -> JumpTarget {
    match kind {
        NoticeKind::Failed {
            reason: Some(code), ..
        } if code == LOGIN_EXPIRED_CODE => JumpTarget::Accounts,
        _ => JumpTarget::TaskCenter,
    }
}

/// Whether the run ended because the bound account's sign-in expired and
/// archived nothing new — the only outcome FB-06's merge may silence.
fn failed_on_an_expired_sign_in(run: &RunFinished) -> bool {
    run.stats.succeeded == 0 && run.failure_code.as_deref() == Some(LOGIN_EXPIRED_CODE)
}

/// Decides what a finished run means for the notification surfaces.
///
/// * `quiet` is the 免打扰 state at decision time;
/// * `expiry_notified` is whether the sign-in-expired notification for the
///   run's bound account and its current expiry was actually sent (FB-06) —
///   `false` when the run is bound to no account.
///
/// Pure: the same payload and the same two facts always decide the same
/// way (the table-driven matrix in the tests pins every terminal state ×
/// new-entries × quiet × expiry-notified combination).
pub(crate) fn decide(run: &RunFinished, quiet: bool, expiry_notified: bool) -> Decision {
    let created = run.stats.succeeded;
    let uncompleted = uncompleted_of(run);
    let admit = |kind| Notice {
        questions: ThreeQuestions {
            // The user asked for this run: its result is theirs to see...
            need_to_know: NeedToKnow::Yes,
            // ...and it is news the moment it lands.
            need_now: NeedNow::Yes,
            // Where the user goes depends on what went wrong.
            next_step: NextStep::Ask(jump_target_for(&kind)),
        },
        kind,
    };

    let kind = match run.state {
        // The user stopped the run themselves: they know, they know now,
        // and nothing is asked of them — all three "no".
        RunState::Cancelled => None,
        // Nothing new landed: no news to break the silence with (全部跳过
        // 不打扰) — all three "no".
        RunState::Succeeded if created == 0 => None,
        RunState::Succeeded => Some(NoticeKind::Completed { created }),
        // FB-06: the user was already told about this sign-in expiry by its
        // own notification — the same news is not repeated as a failure.
        RunState::Partial | RunState::Failed
            if expiry_notified && failed_on_an_expired_sign_in(run) =>
        {
            None
        }
        RunState::Partial | RunState::Failed => {
            if created > 0 {
                Some(NoticeKind::Partial {
                    created,
                    uncompleted,
                })
            } else {
                Some(NoticeKind::Failed {
                    uncompleted,
                    reason: run.failure_code.clone(),
                })
            }
        }
        // `RunFinished::of` never projects a non-terminal record; a payload
        // built by hand still gets the silent answer rather than a panic.
        RunState::Queued | RunState::Running | RunState::Finishing => None,
    };

    let notice = match kind {
        None => None,
        Some(kind) => {
            let notice = admit(kind);
            match (notice.questions.verdict(), quiet) {
                (Verdict::Notify, false) => Some(notice),
                // The three questions said no, or 免打扰 holds it back.
                _ => None,
            }
        }
    };
    Decision {
        new_entries: created,
        notice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::acquisition::task::RunStats;

    /// A finished run with the given terminal facts.
    fn finished(state: RunState, failure_code: Option<&str>, stats: RunStats) -> RunFinished {
        RunFinished {
            run_id: 7,
            task_id: 3,
            state,
            failure_code: failure_code.map(str::to_owned),
            stats,
        }
    }

    /// Statistics for a run that discovered `total` works, of which
    /// `created` were archived, `skipped` were already in the library and
    /// the rest failed.
    fn stats(total: i64, created: i64, skipped: i64) -> RunStats {
        RunStats {
            total_items: total,
            succeeded: created,
            skipped,
            failed: total - created - skipped,
            rejected: 0,
            retries: 0,
        }
    }

    /// One row of the matrix: the run's facts, the quiet state, the
    /// notification the decision admits, and what the tray badge gains.
    type MatrixRow = (
        RunState,
        Option<&'static str>,
        RunStats,
        bool,
        Option<NoticeKind>,
        i64,
    );

    /// The notification condition, as one table: every terminal state ×
    /// new-entries count × 免打扰 state → the system notification sent or
    /// not, and what the tray badge gains (the phase package's matrix). The
    /// rows here are the runs whose sign-in expiry, if any, has not been
    /// told to the user yet; FB-06's merge has its own table below.
    #[test]
    fn notification_matrix_over_terminal_state_new_entries_and_quiet() {
        let cases: Vec<MatrixRow> = vec![
            // Succeeded, new ≥ 1: the completion notification, badge gains N.
            (
                RunState::Succeeded,
                None,
                stats(12, 5, 7),
                false,
                Some(NoticeKind::Completed { created: 5 }),
                5,
            ),
            // ... held back under 免打扰; the badge is passive and still gains N.
            (RunState::Succeeded, None, stats(12, 5, 7), true, None, 5),
            // A single new work is still news.
            (
                RunState::Succeeded,
                None,
                stats(1, 1, 0),
                false,
                Some(NoticeKind::Completed { created: 1 }),
                1,
            ),
            // All skipped: nothing new, no notification (three questions), badge untouched.
            (RunState::Succeeded, None, stats(9, 0, 9), false, None, 0),
            (RunState::Succeeded, None, stats(9, 0, 9), true, None, 0),
            // A run that found nothing at all is just as quiet.
            (RunState::Succeeded, None, stats(0, 0, 0), false, None, 0),
            // Partial with new works: completion plus the uncompleted count.
            (
                RunState::Partial,
                Some("network"),
                stats(10, 6, 2),
                false,
                Some(NoticeKind::Partial {
                    created: 6,
                    uncompleted: 2,
                }),
                6,
            ),
            (
                RunState::Partial,
                Some("network"),
                stats(10, 6, 2),
                true,
                None,
                6,
            ),
            // Partial with nothing new: the failure notification with the reason.
            (
                RunState::Partial,
                Some("login_expired"),
                stats(6, 0, 3),
                false,
                Some(NoticeKind::Failed {
                    uncompleted: 3,
                    reason: Some("login_expired".to_owned()),
                }),
                0,
            ),
            (
                RunState::Partial,
                Some("login_expired"),
                stats(6, 0, 3),
                true,
                None,
                0,
            ),
            // Failed, run-level block before any work: the reason alone.
            (
                RunState::Failed,
                Some("target_not_public"),
                stats(0, 0, 0),
                false,
                Some(NoticeKind::Failed {
                    uncompleted: 0,
                    reason: Some("target_not_public".to_owned()),
                }),
                0,
            ),
            (
                RunState::Failed,
                Some("target_not_public"),
                stats(0, 0, 0),
                true,
                None,
                0,
            ),
            // Failed with every work negative: the count and the reason.
            (
                RunState::Failed,
                Some("network"),
                stats(4, 0, 0),
                false,
                Some(NoticeKind::Failed {
                    uncompleted: 4,
                    reason: Some("network".to_owned()),
                }),
                0,
            ),
            // A block that landed mid-walk after works were archived still
            // counts them for the badge.
            (
                RunState::Failed,
                Some("login_expired"),
                RunStats {
                    total_items: 8,
                    succeeded: 3,
                    skipped: 0,
                    failed: 0,
                    rejected: 0,
                    retries: 0,
                },
                false,
                Some(NoticeKind::Partial {
                    created: 3,
                    uncompleted: 5,
                }),
                3,
            ),
            // Cancelled is the user's own action: never a notification.
            (
                RunState::Cancelled,
                None,
                RunStats {
                    total_items: 8,
                    succeeded: 3,
                    skipped: 0,
                    failed: 0,
                    rejected: 0,
                    retries: 0,
                },
                false,
                None,
                3,
            ),
            (RunState::Cancelled, None, stats(0, 0, 0), true, None, 0),
        ];

        for (state, code, run_stats, quiet, expected_notice, expected_entries) in cases {
            let run = finished(state, code, run_stats);
            let decision = decide(&run, quiet, false);
            assert_eq!(
                decision.notice.map(|notice| notice.kind),
                expected_notice,
                "{state:?} {:?} quiet={quiet}: notification",
                run.stats
            );
            assert_eq!(
                decision.new_entries, expected_entries,
                "{state:?} {:?} quiet={quiet}: badge entries",
                run.stats
            );
        }
    }

    /// A cancelled run that archived works before the cancel still feeds the
    /// badge — the works are in the library whether or not the run ended
    /// by the user's hand — and never feeds a notification.
    #[test]
    fn a_cancelled_run_with_new_works_badges_but_never_notifies() {
        let run = finished(RunState::Cancelled, None, stats(8, 3, 0));
        let decision = decide(&run, false, false);
        assert_eq!(decision.new_entries, 3);
        assert!(decision.notice.is_none());
    }

    /// Every admitted notification carries three "yes" answers, and its
    /// "do this" answer names the right destination (FR-SH-12-H1's two
    /// pages): an expired sign-in sends the user to the accounts page,
    /// everything else to the task center. The dispatcher's three-questions
    /// gate therefore passes exactly the notifications decided here.
    #[test]
    fn every_admitted_notification_answers_yes_and_names_its_destination() {
        let cases = [
            (
                finished(RunState::Succeeded, None, stats(12, 5, 7)),
                JumpTarget::TaskCenter,
            ),
            (
                finished(RunState::Partial, Some("network"), stats(10, 6, 2)),
                JumpTarget::TaskCenter,
            ),
            (
                finished(RunState::Partial, Some("login_expired"), stats(10, 0, 2)),
                JumpTarget::Accounts,
            ),
            (
                finished(RunState::Failed, Some("network"), stats(4, 0, 0)),
                JumpTarget::TaskCenter,
            ),
            (
                finished(RunState::Failed, Some("login_expired"), stats(0, 0, 0)),
                JumpTarget::Accounts,
            ),
            (
                finished(
                    RunState::Failed,
                    Some("account_unavailable"),
                    stats(0, 0, 0),
                ),
                JumpTarget::TaskCenter,
            ),
            (
                finished(RunState::Failed, None, stats(2, 0, 0)),
                JumpTarget::TaskCenter,
            ),
        ];
        for (run, destination) in cases {
            let notice = decide(&run, false, false)
                .notice
                .unwrap_or_else(|| panic!("{:?} must notify", run.state));
            assert_eq!(notice.questions.need_to_know, NeedToKnow::Yes);
            assert_eq!(notice.questions.need_now, NeedNow::Yes);
            assert_eq!(
                notice.questions.next_step,
                NextStep::Ask(destination),
                "{:?} {:?}",
                run.state,
                run.failure_code
            );
            assert_eq!(notice.questions.verdict(), Verdict::Notify);
        }
    }

    /// A payload that claims a non-terminal state decides nothing — it is
    /// not a finished run, whatever built it.
    #[test]
    fn a_non_terminal_payload_decides_nothing() {
        for state in [RunState::Queued, RunState::Running, RunState::Finishing] {
            let decision = decide(&finished(state, None, stats(3, 3, 0)), false, false);
            assert!(decision.notice.is_none(), "{state:?}");
            assert_eq!(
                decision.new_entries, 3,
                "{state:?}: the facts are the facts"
            );
        }
    }

    /// FB-06's merge is conditional — the rows of FR-SH-12-A5, A7 and A8.
    /// A run that failed on an expired sign-in and archived nothing is told
    /// once the sign-in-expired notification already went out for it (A5),
    /// and told as usual when it did not (A8). The merge touches nothing
    /// else: a run with new works still notifies (A7), and so does a failure
    /// for any other reason.
    #[test]
    fn the_merge_with_the_sign_in_expired_notification_is_conditional() {
        type Row = (
            RunState,
            Option<&'static str>,
            RunStats,
            bool,
            Option<NoticeKind>,
        );
        let cases: Vec<Row> = vec![
            // A5: told already — the same failure is not repeated.
            (
                RunState::Failed,
                Some("login_expired"),
                stats(0, 0, 0),
                true,
                None,
            ),
            (
                RunState::Partial,
                Some("login_expired"),
                stats(6, 0, 3),
                true,
                None,
            ),
            // A8: not told (no bound account, or the notification was held
            // back) — the failure notification goes out as usual.
            (
                RunState::Failed,
                Some("login_expired"),
                stats(0, 0, 0),
                false,
                Some(NoticeKind::Failed {
                    uncompleted: 0,
                    reason: Some("login_expired".to_owned()),
                }),
            ),
            (
                RunState::Partial,
                Some("login_expired"),
                stats(6, 0, 3),
                false,
                Some(NoticeKind::Failed {
                    uncompleted: 3,
                    reason: Some("login_expired".to_owned()),
                }),
            ),
            // A7: new works were archived — "收藏部分完成" goes out, told or not.
            (
                RunState::Partial,
                Some("login_expired"),
                stats(10, 6, 2),
                true,
                Some(NoticeKind::Partial {
                    created: 6,
                    uncompleted: 2,
                }),
            ),
            // Another reason is never merged.
            (
                RunState::Failed,
                Some("network"),
                stats(4, 0, 0),
                true,
                Some(NoticeKind::Failed {
                    uncompleted: 4,
                    reason: Some("network".to_owned()),
                }),
            ),
            (
                RunState::Failed,
                Some("account_unavailable"),
                stats(0, 0, 0),
                true,
                Some(NoticeKind::Failed {
                    uncompleted: 0,
                    reason: Some("account_unavailable".to_owned()),
                }),
            ),
            // A completion is never merged.
            (
                RunState::Succeeded,
                None,
                stats(12, 5, 7),
                true,
                Some(NoticeKind::Completed { created: 5 }),
            ),
        ];
        for (state, code, run_stats, told, expected) in cases {
            let run = finished(state, code, run_stats);
            let decision = decide(&run, false, told);
            assert_eq!(
                decision.notice.map(|notice| notice.kind),
                expected,
                "{state:?} {code:?} {:?} expiry-notified={told}",
                run.stats
            );
        }
    }
}
