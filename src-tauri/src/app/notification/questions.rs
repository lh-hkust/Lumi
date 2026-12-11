//! The notification three questions as a construction-time constraint
//! (T 4.2 / FR-SH-12).
//!
//! `interaction/feedback-and-progress.md` §2 asks the author of every new
//! notification three questions — does the user need to know? do they need
//! to know now? what should they do about it? — and rules that a
//! notification whose three answers are all "no" is not sent. Left to
//! discipline and PR review, that rule decays; this module makes it the
//! type system's job:
//!
//! * [`NotificationRequest`] — the only value the dispatcher accepts — has
//!   private fields and exactly one constructor, [`NotificationBuilder::build`];
//! * `build` exists only on the builder typestate in which all three
//!   questions carry an answer, and each answer has its own method that
//!   exists only on the typestate waiting for that question, in the order
//!   the spec asks them;
//! * the typestate markers cannot be written outside this module, so the
//!   answers cannot be forged by a struct literal.
//!
//! A notification that cannot answer the three questions therefore has no
//! `build` to call — it does not compile (E0599 on the unanswered builder).
//!
//! Answering is a compile-time duty; the all-"no" verdict is a runtime
//! gate, because the answers come from run facts (an all-skipped run answers
//! "no" to all three) — [`ThreeQuestions::verdict`] is that gate, and the
//! dispatcher consults it for every request.

use super::route::JumpTarget;

/// Question 1 — does the user need to know?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NeedToKnow {
    /// Yes: the event changes something the user cares about.
    Yes,
    /// No: nothing in it concerns the user.
    No,
}

/// Question 2 — do they need to know *now*?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NeedNow {
    /// Yes: the moment is the point (it just happened, and it matters now).
    Yes,
    /// No: it could wait, or the user is already looking at it.
    No,
}

/// Question 3 — what should the user do about it?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NextStep {
    /// Yes: the user should go somewhere — the notification carries the
    /// destination its activation navigates to.
    Ask(JumpTarget),
    /// No: nothing is asked of the user.
    Nothing,
}

/// The three answers, recorded alongside the notification they admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThreeQuestions {
    /// Whether the user needs to know.
    pub(crate) need_to_know: NeedToKnow,
    /// Whether the user needs to know now.
    pub(crate) need_now: NeedNow,
    /// What the user should do.
    pub(crate) next_step: NextStep,
}

impl ThreeQuestions {
    /// The spec's rule: all three answers "no" means no notification.
    pub(crate) fn verdict(self) -> Verdict {
        let all_no = self.need_to_know == NeedToKnow::No
            && self.need_now == NeedNow::No
            && self.next_step == NextStep::Nothing;
        if all_no {
            Verdict::Silent
        } else {
            Verdict::Notify
        }
    }
}

/// Whether the three answers admit a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// At least one answer is "yes": the notification may be delivered.
    Notify,
    /// All three answers are "no" (the three-questions rule): do not notify.
    Silent,
}

/// A notification's localized copy — already resolved for the UI language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationText {
    /// The notification title.
    pub(crate) title: String,
    /// The notification body.
    pub(crate) body: String,
}

impl NotificationText {
    /// Copy for a notification.
    pub(crate) fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
        }
    }
}

/// A notification that answered the three questions — the only value the
/// dispatcher delivers. Construct it through [`NotificationBuilder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotificationRequest {
    text: NotificationText,
    questions: ThreeQuestions,
}

impl NotificationRequest {
    /// The localized copy to show.
    pub(crate) fn text(&self) -> &NotificationText {
        &self.text
    }

    /// The answers that admitted this notification.
    pub(crate) fn questions(&self) -> ThreeQuestions {
        self.questions
    }

    /// The three-questions verdict of the recorded answers.
    pub(crate) fn verdict(&self) -> Verdict {
        self.questions.verdict()
    }
}

/// Typestate marker: the question has not been answered yet.
pub(crate) struct Pending;

/// Typestate marker: the question was answered with `T`.
pub(crate) struct Answer<T>(T);

/// The notification under construction. The type parameters record which
/// questions are answered; only `<Answer<NeedToKnow>, Answer<NeedNow>,
/// Answer<NextStep>>` has [`NotificationBuilder::build`].
///
/// Start with [`NotificationBuilder::about`], then answer
/// [`need_to_know`](NotificationBuilder::need_to_know),
/// [`need_now`](NotificationBuilder::need_now) and
/// [`next_step`](NotificationBuilder::next_step), in that order.
pub(crate) struct NotificationBuilder<Q1, Q2, Q3> {
    text: NotificationText,
    need_to_know: Q1,
    need_now: Q2,
    next_step: Q3,
}

impl NotificationBuilder<Pending, Pending, Pending> {
    /// Starts a notification with its copy. No question is answered yet —
    /// nothing can be delivered from this typestate.
    pub(crate) fn about(text: NotificationText) -> Self {
        Self {
            text,
            need_to_know: Pending,
            need_now: Pending,
            next_step: Pending,
        }
    }

    /// Answers question 1: does the user need to know?
    pub(crate) fn need_to_know(
        self,
        answer: NeedToKnow,
    ) -> NotificationBuilder<Answer<NeedToKnow>, Pending, Pending> {
        NotificationBuilder {
            text: self.text,
            need_to_know: Answer(answer),
            need_now: Pending,
            next_step: Pending,
        }
    }
}

impl NotificationBuilder<Answer<NeedToKnow>, Pending, Pending> {
    /// Answers question 2: do they need to know now?
    pub(crate) fn need_now(
        self,
        answer: NeedNow,
    ) -> NotificationBuilder<Answer<NeedToKnow>, Answer<NeedNow>, Pending> {
        NotificationBuilder {
            text: self.text,
            need_to_know: self.need_to_know,
            need_now: Answer(answer),
            next_step: Pending,
        }
    }
}

impl NotificationBuilder<Answer<NeedToKnow>, Answer<NeedNow>, Pending> {
    /// Answers question 3: what should the user do about it?
    pub(crate) fn next_step(
        self,
        answer: NextStep,
    ) -> NotificationBuilder<Answer<NeedToKnow>, Answer<NeedNow>, Answer<NextStep>> {
        NotificationBuilder {
            text: self.text,
            need_to_know: self.need_to_know,
            need_now: self.need_now,
            next_step: Answer(answer),
        }
    }
}

impl NotificationBuilder<Answer<NeedToKnow>, Answer<NeedNow>, Answer<NextStep>> {
    /// Completes the notification — its only constructor. All three
    /// questions are answered by construction; whether they admit delivery
    /// is the request's [`verdict`](NotificationRequest::verdict).
    pub(crate) fn build(self) -> NotificationRequest {
        NotificationRequest {
            text: self.text,
            questions: ThreeQuestions {
                need_to_know: self.need_to_know.0,
                need_now: self.need_now.0,
                next_step: self.next_step.0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text() -> NotificationText {
        NotificationText::new("title", "body")
    }

    /// The three answers ride the request in the order they were given,
    /// together with the copy — the completed shape the dispatcher reads.
    #[test]
    fn answered_in_order_the_builder_completes_a_request() {
        let request = NotificationBuilder::about(text())
            .need_to_know(NeedToKnow::Yes)
            .need_now(NeedNow::Yes)
            .next_step(NextStep::Ask(JumpTarget::TaskCenter))
            .build();
        assert_eq!(request.text(), &text());
        assert_eq!(
            request.questions(),
            ThreeQuestions {
                need_to_know: NeedToKnow::Yes,
                need_now: NeedNow::Yes,
                next_step: NextStep::Ask(JumpTarget::TaskCenter),
            }
        );
        assert_eq!(request.verdict(), Verdict::Notify);
    }

    /// The rule, exhaustively: of the eight answer combinations only
    /// all-"no" is silent — every other combination admits the notification.
    #[test]
    fn only_the_all_no_answers_are_silent() {
        let needs = [NeedToKnow::Yes, NeedToKnow::No];
        let nows = [NeedNow::Yes, NeedNow::No];
        let steps = [NextStep::Ask(JumpTarget::Accounts), NextStep::Nothing];
        for need_to_know in needs {
            for need_now in nows {
                for next_step in steps {
                    let request = NotificationBuilder::about(text())
                        .need_to_know(need_to_know)
                        .need_now(need_now)
                        .next_step(next_step)
                        .build();
                    let all_no = need_to_know == NeedToKnow::No
                        && need_now == NeedNow::No
                        && next_step == NextStep::Nothing;
                    assert_eq!(
                        request.verdict(),
                        if all_no {
                            Verdict::Silent
                        } else {
                            Verdict::Notify
                        },
                        "{need_to_know:?} / {need_now:?} / {next_step:?}"
                    );
                }
            }
        }
    }

    /// An all-"no" request is still a well-formed value (the author must be
    /// able to express "no"); the verdict is what keeps it from being sent.
    #[test]
    fn an_all_no_request_carries_the_silent_verdict() {
        let request = NotificationBuilder::about(text())
            .need_to_know(NeedToKnow::No)
            .need_now(NeedNow::No)
            .next_step(NextStep::Nothing)
            .build();
        assert_eq!(request.verdict(), Verdict::Silent);
        assert_eq!(request.text(), &text());
    }
}
