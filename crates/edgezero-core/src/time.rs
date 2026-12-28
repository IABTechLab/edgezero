use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::error::{BudgetSource, EdgeError};
use crate::outbound::{BudgetInputs, OutboundRequest};

/// Hard clamp on any caller-supplied duration, so construction cannot panic.
pub const DEADLINE_FAR_FUTURE: Duration = Duration::from_hours(168);
/// Budget applied when a request sets neither a timeout nor a deadline.
pub const DEFAULT_NO_DEADLINE_BUDGET: Duration = Duration::from_secs(30);

/// An absolute, copyable monotonic deadline. A deadline at or before now is expired.
#[derive(Debug, Clone, Copy)]
pub struct Deadline(MonotonicInstant);

/// Effective timeout selected for one outbound dispatch.
#[derive(Clone, Copy, Debug)]
pub struct DispatchBudget {
    pub cause: BudgetSource,
    pub deadline: Deadline,
    pub duration: Duration,
}

/// Portable monotonic clock instant used by `EdgeZero` timing APIs.
pub type MonotonicInstant = web_time::Instant;

/// Cloneable monotonic clock source shared by one application and its admitted requests.
#[derive(Clone)]
pub struct MonotonicClock {
    now: Arc<dyn Fn() -> MonotonicInstant + Send + Sync>,
}

impl MonotonicClock {
    /// Returns a deadline anchored to this clock and clamped to the portable maximum.
    #[must_use]
    #[inline]
    pub fn deadline_after(&self, duration: Duration) -> Deadline {
        let now = self.now();
        let clamped = duration.min(DEADLINE_FAR_FUTURE);
        Deadline(now.checked_add(clamped).unwrap_or(now))
    }

    #[must_use]
    #[inline]
    pub fn new<Now>(now: Now) -> Self
    where
        Now: Fn() -> MonotonicInstant + Send + Sync + 'static,
    {
        Self { now: Arc::new(now) }
    }

    #[must_use]
    #[inline]
    pub fn now(&self) -> MonotonicInstant {
        (self.now)()
    }
}

impl Default for MonotonicClock {
    #[inline]
    fn default() -> Self {
        Self::new(MonotonicInstant::now)
    }
}

impl fmt::Debug for MonotonicClock {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonotonicClock").finish_non_exhaustive()
    }
}

impl Deadline {
    /// Returns a deadline anchored to the process-default clock; never panics.
    ///
    /// Use [`MonotonicClock::deadline_after`] when work is paired with an injected clock.
    #[inline]
    #[must_use]
    pub fn after(duration: Duration) -> Self {
        let now = MonotonicInstant::now();
        let clamped = duration.min(DEADLINE_FAR_FUTURE);
        Deadline(now.checked_add(clamped).unwrap_or(now))
    }

    /// Constructs a deadline from an absolute instant.
    #[inline]
    #[must_use]
    pub fn at_instant(instant: MonotonicInstant) -> Self {
        Deadline(instant)
    }

    /// Returns the absolute deadline instant.
    #[inline]
    #[must_use]
    pub fn instant(&self) -> MonotonicInstant {
        self.0
    }

    /// Returns `true` once the deadline instant is at or before the process-default clock.
    #[inline]
    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.is_expired_at(MonotonicInstant::now())
    }

    /// Returns `true` when this deadline is at or before the supplied clock snapshot.
    #[inline]
    #[must_use]
    pub fn is_expired_at(&self, now: MonotonicInstant) -> bool {
        self.remaining_at(now).is_none()
    }

    /// Returns process-default-clock time remaining, or `None` once reached or passed.
    #[inline]
    #[must_use]
    pub fn remaining(&self) -> Option<Duration> {
        self.remaining_at(MonotonicInstant::now())
    }

    /// Returns time remaining at an explicit clock snapshot, or `None` at/past expiry.
    #[inline]
    #[must_use]
    pub fn remaining_at(&self, now: MonotonicInstant) -> Option<Duration> {
        self.0
            .checked_duration_since(now)
            .filter(|remaining| !remaining.is_zero())
    }
}

impl DispatchBudget {
    /// Whether a terminal observation retains an earlier request-owned expiry across cutoff.
    /// A cutoff-attributed phase timeout never triggers this exception; equal deadlines lose.
    #[must_use]
    #[inline]
    pub fn own_deadline_expired_before(
        self,
        observation_cutoff: Deadline,
        observed_at: MonotonicInstant,
    ) -> bool {
        self.cause != BudgetSource::BatchCutoff
            && self.deadline.instant() < observation_cutoff.instant()
            && self.deadline.is_expired_at(observed_at)
    }
}

/// Computes one effective outbound deadline from a shared monotonic snapshot.
///
/// # Errors
/// Returns [`EdgeError::GatewayTimeout`] when the selected budget is already exhausted.
#[inline]
pub fn dispatch_budget(
    request: &OutboundRequest,
    now: MonotonicInstant,
    observation_cutoff: Option<Deadline>,
) -> Result<DispatchBudget, EdgeError> {
    dispatch_budget_inputs(request.budget_inputs(), now, observation_cutoff, None)
}

pub(crate) fn dispatch_budget_inputs(
    inputs: BudgetInputs,
    now: MonotonicInstant,
    observation_cutoff: Option<Deadline>,
    original_chain_deadline: Option<Deadline>,
) -> Result<DispatchBudget, EdgeError> {
    let deadline_from_duration = |duration: Duration| {
        let bounded_duration = duration.min(DEADLINE_FAR_FUTURE);
        Deadline::at_instant(now.checked_add(bounded_duration).unwrap_or(now))
    };

    let from_timeout = inputs.timeout.map(deadline_from_duration);
    let from_caller = inputs.deadline.map(|deadline| {
        let far = now.checked_add(DEADLINE_FAR_FUTURE).unwrap_or(now);
        Deadline::at_instant(deadline.instant().min(far))
    });
    let from_observation_cutoff = observation_cutoff.map(|deadline| {
        let far = now.checked_add(DEADLINE_FAR_FUTURE).unwrap_or(now);
        Deadline::at_instant(deadline.instant().min(far))
    });
    let from_chain = original_chain_deadline.map(|deadline| {
        let far = now.checked_add(DEADLINE_FAR_FUTURE).unwrap_or(now);
        Deadline::at_instant(deadline.instant().min(far))
    });
    let from_default = (inputs.timeout.is_none() && inputs.deadline.is_none())
        .then(|| deadline_from_duration(DEFAULT_NO_DEADLINE_BUDGET));

    let (cause, deadline) = [
        from_observation_cutoff.map(|deadline| (BudgetSource::BatchCutoff, deadline)),
        from_timeout.map(|deadline| (BudgetSource::PerCallTimeout, deadline)),
        from_caller.map(|deadline| (BudgetSource::RequestDeadline, deadline)),
        from_chain.map(|deadline| (BudgetSource::RequestDeadline, deadline)),
        from_default.map(|deadline| (BudgetSource::Default, deadline)),
    ]
    .into_iter()
    .flatten()
    .min_by_key(|(_, deadline)| deadline.instant())
    .ok_or_else(|| {
        EdgeError::internal(anyhow::anyhow!(
            "dispatch_budget: no deadline candidate; invariant violated"
        ))
    })?;

    let duration = deadline.instant().saturating_duration_since(now);
    if duration.is_zero() {
        return Err(EdgeError::gateway_timeout_caused(
            "effective budget is zero",
            cause,
        ));
    }
    Ok(DispatchBudget {
        cause,
        deadline,
        duration,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn earlier_own_deadline_cutoff_rule_is_shared() {
        let start = MonotonicInstant::now();
        let at = |millis| {
            start
                .checked_add(Duration::from_millis(millis))
                .expect("fixture time")
        };
        let observation_cutoff = Deadline::at_instant(at(100));
        for (cause, expiry_ms, observed_ms, expected) in [
            (BudgetSource::BatchCutoff, 90, 120, false),
            (BudgetSource::PerCallTimeout, 90, 89, false),
            (BudgetSource::PerCallTimeout, 90, 90, true),
            (BudgetSource::RequestDeadline, 90, 100, true),
            (BudgetSource::Default, 90, 200, true),
            (BudgetSource::RequestDeadline, 100, 100, false),
            (BudgetSource::RequestDeadline, 110, 120, false),
            (BudgetSource::RequestDeadline, 90, 99, true),
        ] {
            let budget = DispatchBudget {
                cause,
                deadline: Deadline::at_instant(at(expiry_ms)),
                duration: Duration::from_millis(expiry_ms),
            };
            assert_eq!(
                budget.own_deadline_expired_before(observation_cutoff, at(observed_ms)),
                expected,
                "{cause:?}, expiry={expiry_ms}, observation={observed_ms}",
            );
        }
    }

    #[test]
    fn monotonic_clock_uses_the_injected_source() {
        let start = MonotonicInstant::now();
        let now = Arc::new(Mutex::new(start));
        let observed_now = Arc::clone(&now);
        let clock = MonotonicClock::new(move || *observed_now.lock().expect("clock lock"));

        assert_eq!(clock.now(), start);
        let advanced = start
            .checked_add(Duration::from_secs(2))
            .expect("advanced instant");
        *now.lock().expect("clock lock") = advanced;
        assert_eq!(clock.now(), advanced);
        assert_eq!(clock.clone().now(), advanced);

        for (case, duration, expected) in [
            ("finite", Duration::from_secs(2), Duration::from_secs(2)),
            ("clamped", Duration::MAX, DEADLINE_FAR_FUTURE),
        ] {
            assert_eq!(
                clock.deadline_after(duration).instant(),
                advanced.checked_add(expected).expect("fixture deadline"),
                "{case}: deadline relative to the injected clock",
            );
        }
    }

    #[test]
    fn deadline_remaining_uses_strict_future_cutoff() {
        let base = MonotonicInstant::now();
        let later = base
            .checked_add(Duration::from_mins(1))
            .expect("fixture time");
        for (case, deadline_at, now, remaining) in [
            ("past", base, later, None),
            ("equal", base, base, None),
            ("future", later, base, Some(Duration::from_mins(1))),
        ] {
            let deadline = Deadline::at_instant(deadline_at);
            assert_eq!(
                deadline.is_expired_at(now),
                remaining.is_none(),
                "{case}: expired"
            );
            assert_eq!(deadline.remaining_at(now), remaining, "{case}: remaining");
        }
    }

    #[test]
    fn public_remaining_and_is_expired_smoke() {
        for (case, duration, expected) in [
            ("ordinary", Duration::from_hours(1), Duration::from_hours(1)),
            ("clamped", Duration::MAX, DEADLINE_FAR_FUTURE),
        ] {
            let before = MonotonicInstant::now();
            let deadline = Deadline::after(duration);
            let after = MonotonicInstant::now();
            let lower = before.checked_add(expected).expect("lower bound");
            let upper = after.checked_add(expected).expect("upper bound");
            assert!(deadline.instant() >= lower, "{case}: deadline below bound");
            assert!(deadline.instant() <= upper, "{case}: deadline above bound");
            assert!(!deadline.is_expired(), "{case}: unexpired deadline");
            assert!(deadline.remaining().is_some(), "{case}: time remains");
        }

        let now_deadline = Deadline::after(Duration::ZERO);
        assert!(now_deadline.is_expired());
        assert_eq!(now_deadline.remaining(), None);
    }

    #[test]
    fn instant_round_trips() {
        let base = MonotonicInstant::now()
            .checked_add(Duration::from_secs(10))
            .expect("no overflow");
        assert_eq!(Deadline::at_instant(base).instant(), base);
    }
}
