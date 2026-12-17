//! The bridge retry ladder (design §4.7, adapted for Xiaohongshu).
//!
//! Xiaohongshu's retry semantics differ from douyin's in two ways
//! (design §4.7 table):
//!
//! - **406 carrying a page signature = `SignatureRejected` terminal**
//!   (§4.7): the page signature is the strongest signing available, so
//!   retrying is meaningless — this mirrors douyin's Argus 403/429
//!   terminal logic but with Xiaohongshu's 406 as the signature-gate
//!   answer. The 406 is only `SignatureRejected` when the request
//!   **carried** a page signature (i.e. it came through the bridge); a
//!   406 on the wall lane stays the wall's `SignFailure`.
//! - **`sign-fn-missing` / `sign-fn-error` never retry** (§4.4): the
//!   function being absent is not a transient condition — the bridge
//!   cools and the wall lane answers.
//!
//! The shared transient tier (5xx + empty-200) is the same 1s/2s/5s ×3
//! ladder as douyin's (P11 同档).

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
    /// A 406 answer on a page-signed request (§4.7: the page signature
    /// was still rejected — terminal, no retry). Only meaningful on
    /// bridge answers (the request carried a page signature); a 406 on
    /// the wall lane is the wall's own `SignFailure`.
    SignatureRejected,
    /// A 403 or 429 answer — terminal (mirror douyin's Argus family).
    Forbidden,
    /// A 5xx answer, or a 200 whose body is empty (the anti-bot marker)
    /// — the transient family: same-ladder retry.
    Transient,
    /// Every other answer (a 200 with a body, other 4xx, 3xx…) — deliver
    /// to payload normalization ([`super::numbers::normalize_body`]).
    Deliver,
}

/// Classifies one observed bridge answer.
///
/// The 406 is `SignatureRejected` (terminal) — on the bridge lane, a 406
/// means the page signature was rejected (the request carried one). The
/// 403 and 429 are `Forbidden` (terminal, mirror Argus). 5xx and
/// empty-200 are `Transient`. Everything else delivers.
pub fn classify_answer(status: u16, body_is_empty: bool) -> AnswerClass {
    match status {
        406 => AnswerClass::SignatureRejected,
        403 | 429 => AnswerClass::Forbidden,
        500..=599 => AnswerClass::Transient,
        200 if body_is_empty => AnswerClass::Transient,
        _ => AnswerClass::Deliver,
    }
}

/// One observed answer's verdict from the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryStep {
    /// A deliverable answer — normalization's input.
    Deliver,
    /// A terminal rejection (§4.7: 406 with a page signature, or 403/429)
    /// — the bridge does not retry; the caller surfaces `SignFailure`.
    Terminal,
    /// A transient answer with budget left — wait the tier's delay, then
    /// fetch the same request again inside the bridge.
    RetryAfter(Duration),
    /// The ladder is exhausted (X6): the whole request degrades to the
    /// wall lane.
    Exhausted,
}

/// The shared-tier retry state machine: one counter per request, consumed
/// by every transient answer — 5xx and empty-200 alike. Pure data: the
/// caller observes an answer, gets the verdict, and drives the delay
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

    /// The same feed over an already-classified answer.
    pub fn observe_class(&mut self, class: AnswerClass) -> RetryStep {
        match class {
            AnswerClass::SignatureRejected | AnswerClass::Forbidden => RetryStep::Terminal,
            AnswerClass::Deliver => RetryStep::Deliver,
            AnswerClass::Transient => match RETRY_DELAYS.get(self.transients) {
                Some(&delay) => {
                    self.transients += 1;
                    RetryStep::RetryAfter(delay)
                }
                None => RetryStep::Exhausted,
            },
        }
    }

    /// Feeds one observed bridge answer whole.
    pub fn observe_answer(&mut self, answer: &super::BridgeAnswer) -> RetryStep {
        self.observe(answer.status, answer.body.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The delay table is exactly 1s, 2s, 5s.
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

    /// The classification table (§4.7).
    #[test]
    fn answer_classification_table() {
        let table: &[(u16, bool, AnswerClass)] = &[
            // 406 = SignatureRejected (the page signature was rejected).
            (406, false, AnswerClass::SignatureRejected),
            (406, true, AnswerClass::SignatureRejected),
            // 403 / 429 = Forbidden (terminal).
            (403, false, AnswerClass::Forbidden),
            (429, true, AnswerClass::Forbidden),
            // The transient 5xx family.
            (500, false, AnswerClass::Transient),
            (502, true, AnswerClass::Transient),
            (503, true, AnswerClass::Transient),
            (599, false, AnswerClass::Transient),
            // The anti-bot marker: a 200 with an empty body.
            (200, true, AnswerClass::Transient),
            // Everything else delivers.
            (200, false, AnswerClass::Deliver),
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

    /// 406 and 403/429 are terminal — zero retry offered, zero budget
    /// consumed, at any point of the walk.
    #[test]
    fn rejections_are_terminal() {
        let mut ladder = RetryLadder::new();
        assert_eq!(ladder.observe(406, false), RetryStep::Terminal);
        assert_eq!(ladder.observe(403, true), RetryStep::Terminal);
        assert_eq!(ladder.observe(429, false), RetryStep::Terminal);
        assert_eq!(
            ladder.transients(),
            0,
            "a terminal answer consumes no budget"
        );

        // Even mid-walk.
        ladder.observe(500, false);
        ladder.observe(200, true);
        assert_eq!(ladder.transients(), 2);
        assert_eq!(ladder.observe(406, false), RetryStep::Terminal);
        assert_eq!(ladder.transients(), 2, "still no budget consumed");
    }

    /// The transient walk — 1s, 2s, 5s, then exhaustion (X6).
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
        assert_eq!(ladder.observe(503, false), RetryStep::Exhausted);
        assert_eq!(ladder.transients(), 3, "exhaustion holds the counter");
        assert_eq!(
            ladder.observe(500, true),
            RetryStep::Exhausted,
            "exhaustion is sticky"
        );
    }

    /// Both transient families share one ladder (同档).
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
            body: r#"{"code":0}"#.to_owned(),
        };
        assert_eq!(ladder.observe_answer(&answered), RetryStep::Deliver);
        let rejected = super::super::BridgeAnswer {
            status: 406,
            body: String::new(),
        };
        assert_eq!(ladder.observe_answer(&rejected), RetryStep::Terminal);
    }
}
