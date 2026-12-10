//! The bridge retry ladder (design §1 P11; EC §E; T4 §3.2's gated split).
//!
//! The reference's retry semantics split in two:
//!
//! - **403/429 Argus rejections never retry inside the bridge** — the
//!   page's own webmssdk signature (`uifid` + `timestamp` +
//!   `x-secsdk-web-signature`, auto-added by the page hook) is the
//!   strongest signing this app can produce, so retrying it — or changing
//!   channels — cannot improve the answer. The bridge surfaces it as a
//!   terminal step; the caller maps it per the error classification
//!   (P11's 上抛).
//! - **5xx answers and empty-200 bodies share ONE ladder** (同档) — the
//!   transient families: a server error or an anti-bot marker retries
//!   the same request inside the bridge at 1s, 2s, 5s, three retries
//!   total. An exhausted ladder is D7: the whole request degrades to the
//!   direct chain, where the existing `WebSendAnswer`-family judgments
//!   (empty-body soft refresh and friends) take over.
//!
//! Zero I/O discipline: the ladder is a pure state machine over observed
//! `(status, empty-200 marker)` pairs — no clock, no sleep, no task; the
//! T U.19 bridge client drives the delays against its own timer and
//! feeds the observations here.

use std::time::Duration;

/// The transient families' shared retry delays (P11: 1s, 2s, 5s — three
/// retries, one ladder for 5xx and empty-200 alike).
pub const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// What one observed bridge answer means to the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerClass {
    /// A 403/429 answer — the Argus rejection family (P11): terminal
    /// inside the bridge; the page signature is the strongest signing
    /// available, so no retry, no channel change.
    Argus,
    /// A 5xx answer, or a 200 whose body is empty (the anti-bot marker,
    /// EC §E) — the transient family: same-ladder retry.
    Transient,
    /// Every other answer (a 200 with a body, other 4xx, 3xx…) — deliver
    /// to payload normalization ([`super::numbers::normalize_body`]);
    /// the body decides what it means.
    Deliver,
}

/// Classifies one observed bridge answer.
///
/// The empty-200 marker is zero bytes — the same marker the direct chain
/// reads ([`BridgeAnswer::is_empty_200`](super::BridgeAnswer::is_empty_200),
/// aligned with `web_send_soft_refresh`'s `!body.is_empty()` gate). The
/// marker is only meaningful on a 200: a 5xx with an empty body is a 5xx
/// (transient either way), and a 404 with an empty body is a deliverable
/// answer whose body then fails the object gate.
pub fn classify_answer(status: u16, body_is_empty: bool) -> AnswerClass {
    match status {
        403 | 429 => AnswerClass::Argus,
        500..=599 => AnswerClass::Transient,
        200 if body_is_empty => AnswerClass::Transient,
        _ => AnswerClass::Deliver,
    }
}

/// One observed answer's verdict from the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryStep {
    /// A deliverable answer — normalization's input; the ladder state is
    /// untouched (a later transient on the same request still has its
    /// full budget).
    Deliver,
    /// A terminal Argus rejection — the bridge does not retry (P11); the
    /// caller surfaces it per the error classification, never a degrade.
    ArgusTerminal,
    /// A transient answer with budget left — wait the tier's delay, then
    /// fetch the same request again inside the bridge.
    RetryAfter(Duration),
    /// The ladder is exhausted (D7): the whole request degrades to the
    /// direct chain.
    Exhausted,
}

/// The shared-tier retry state machine: one counter per request, consumed
/// by every transient answer — 5xx and empty-200 alike (同档). Pure data:
/// the caller observes an answer, gets the verdict, and drives the delay
/// against its own clock.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetryLadder {
    transients: usize,
}

impl RetryLadder {
    /// A fresh ladder with the full three-tier budget.
    pub fn new() -> Self {
        Self { transients: 0 }
    }

    /// How many transient answers this ladder has consumed.
    pub fn transients(&self) -> usize {
        self.transients
    }

    /// Feeds one observed bridge answer, in arrival order.
    pub fn observe(&mut self, status: u16, body_is_empty: bool) -> RetryStep {
        self.observe_class(classify_answer(status, body_is_empty))
    }

    /// The same feed over an already-classified answer (the T U.19 client
    /// classifies once, feeds twice — the same class drives the trace and
    /// the ladder).
    pub fn observe_class(&mut self, class: AnswerClass) -> RetryStep {
        match class {
            AnswerClass::Argus => RetryStep::ArgusTerminal,
            AnswerClass::Deliver => RetryStep::Deliver,
            AnswerClass::Transient => match RETRY_DELAYS.get(self.transients) {
                Some(&delay) => {
                    self.transients += 1;
                    RetryStep::RetryAfter(delay)
                }
                // The fourth transient (and every one after): the ladder
                // holds its exhausted state — D7's degrade is idempotent.
                None => RetryStep::Exhausted,
            },
        }
    }

    /// Feeds one observed bridge answer whole (the status and the empty-200
    /// marker read off it).
    pub fn observe_answer(&mut self, answer: &super::BridgeAnswer) -> RetryStep {
        self.observe(answer.status, answer.body.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U18A-A4: the delay table is exactly 1s, 2s, 5s.
    #[test]
    fn delays_are_one_two_five_seconds() {
        assert_eq!(
            RETRY_DELAYS,
            [
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(5)
            ]
        );
    }

    /// U18A-A4 (classification table): 403/429 are Argus regardless of
    /// body; 5xx and empty-200 are transient; everything else delivers.
    #[test]
    fn answer_classification_table() {
        let table: &[(u16, bool, AnswerClass)] = &[
            // The Argus family — body shape irrelevant.
            (403, false, AnswerClass::Argus),
            (403, true, AnswerClass::Argus),
            (429, false, AnswerClass::Argus),
            (429, true, AnswerClass::Argus),
            // The transient 5xx family.
            (500, false, AnswerClass::Transient),
            (500, true, AnswerClass::Transient),
            (502, false, AnswerClass::Transient),
            (503, true, AnswerClass::Transient),
            (599, false, AnswerClass::Transient),
            // The anti-bot marker: a 200 with an empty body.
            (200, true, AnswerClass::Transient),
            // Everything else delivers — including a 200 with a body…
            (200, false, AnswerClass::Deliver),
            // …and the unlisted statuses, whose bodies then face the
            // object gate on their own.
            (400, false, AnswerClass::Deliver),
            (404, true, AnswerClass::Deliver),
            (301, false, AnswerClass::Deliver),
        ];
        for &(status, empty, expected) in table {
            assert_eq!(
                classify_answer(status, empty),
                expected,
                "status {status} (empty body: {empty})"
            );
        }
    }

    /// U18A-A4: Argus rejections are terminal — zero retry offered, zero
    /// ladder state consumed, at any point of the walk.
    #[test]
    fn argus_rejections_are_terminal() {
        let mut ladder = RetryLadder::new();
        assert_eq!(ladder.observe(403, false), RetryStep::ArgusTerminal);
        assert_eq!(ladder.observe(429, true), RetryStep::ArgusTerminal);
        assert_eq!(ladder.transients(), 0, "an Argus answer consumes no budget");

        // Even mid-walk, after transients spent budget.
        ladder.observe(500, false);
        ladder.observe(200, true);
        assert_eq!(ladder.transients(), 2);
        assert_eq!(ladder.observe(403, false), RetryStep::ArgusTerminal);
        assert_eq!(ladder.transients(), 2, "still no budget consumed");
    }

    /// U18A-A4: the transient walk — 1s, 2s, 5s, then exhaustion (D7);
    /// delivering an answer consumes nothing.
    #[test]
    fn ladder_walks_the_tiers_then_exhausts() {
        let mut ladder = RetryLadder::new();
        assert_eq!(
            ladder.observe(500, false),
            RetryStep::RetryAfter(Duration::from_secs(1))
        );
        assert_eq!(ladder.transients(), 1);
        assert_eq!(
            ladder.observe(500, true),
            RetryStep::RetryAfter(Duration::from_secs(2))
        );
        assert_eq!(ladder.transients(), 2);
        assert_eq!(
            ladder.observe(200, true),
            RetryStep::RetryAfter(Duration::from_secs(5))
        );
        assert_eq!(ladder.transients(), 3);
        // The fourth transient: the ladder is exhausted — D7's degrade.
        assert_eq!(ladder.observe(503, false), RetryStep::Exhausted);
        assert_eq!(ladder.transients(), 3, "exhaustion holds the counter");
        assert_eq!(
            ladder.observe(500, true),
            RetryStep::Exhausted,
            "exhaustion is sticky"
        );
    }

    /// U18A-A4 (同档): 5xx and empty-200 answers share one ladder —
    /// interleaved families draw from the same three tiers.
    #[test]
    fn both_transient_families_share_one_ladder() {
        let mut ladder = RetryLadder::new();
        assert_eq!(
            ladder.observe(502, false),
            RetryStep::RetryAfter(Duration::from_secs(1))
        );
        assert_eq!(
            ladder.observe(200, true),
            RetryStep::RetryAfter(Duration::from_secs(2))
        );
        assert_eq!(
            ladder.observe(599, true),
            RetryStep::RetryAfter(Duration::from_secs(5))
        );
        assert_eq!(ladder.observe(200, true), RetryStep::Exhausted);

        // A delivered answer mid-walk leaves the budget alone.
        let mut interleaved = RetryLadder::new();
        assert_eq!(
            interleaved.observe(500, false),
            RetryStep::RetryAfter(Duration::from_secs(1))
        );
        assert_eq!(interleaved.observe(200, false), RetryStep::Deliver);
        assert_eq!(
            interleaved.observe(200, true),
            RetryStep::RetryAfter(Duration::from_secs(2)),
            "a deliverable consumed no budget"
        );
        assert_eq!(interleaved.transients(), 2);
    }

    /// The answer-shaped feed reads the marker off the answer itself.
    #[test]
    fn observe_answer_reads_the_empty_marker() {
        let mut ladder = RetryLadder::new();
        let empty_200 = super::super::BridgeAnswer {
            status: 200,
            body: String::new(),
        };
        assert_eq!(
            ladder.observe_answer(&empty_200),
            RetryStep::RetryAfter(Duration::from_secs(1))
        );
        let answered = super::super::BridgeAnswer {
            status: 200,
            body: r#"{"status_code":0}"#.to_owned(),
        };
        assert_eq!(ladder.observe_answer(&answered), RetryStep::Deliver);
        let rejected = super::super::BridgeAnswer {
            status: 403,
            body: String::new(),
        };
        assert_eq!(ladder.observe_answer(&rejected), RetryStep::ArgusTerminal);
    }
}
