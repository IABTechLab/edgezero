#![cfg(all(feature = "cloudflare", not(target_arch = "wasm32")))]

#[path = "../src/secret_store.rs"]
#[expect(
    dead_code,
    reason = "the source harness exercises the private bounded-read helper without constructing a worker Env"
)]
mod secret_store;

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use edgezero_core::secret_store::SecretError;
    use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};

    use super::secret_store;

    #[tokio::test]
    async fn bounded_secret_checks_backend_and_value_caps() {
        for (case, backend_cap, value_cap, accepted) in [
            ("exact caps", 5, 5, true),
            ("backend cap exceeded", 4, 5, false),
            ("value cap exceeded", 5, 4, false),
        ] {
            let clock = MonotonicClock::default();
            let result = secret_store::bounded_secret_read(
                async { Ok(Some(Bytes::from_static(b"value"))) },
                &clock,
                Deadline::after(Duration::from_secs(1)),
                backend_cap,
                value_cap,
            )
            .await;
            if accepted {
                let value = result.expect(case);
                assert_eq!(value.backend_bytes, 5, "{case}: backend bytes");
                assert_eq!(
                    value.value,
                    Some(Bytes::from_static(b"value")),
                    "{case}: value"
                );
            } else {
                assert!(
                    matches!(result.expect_err(case), SecretError::ValueTooLarge),
                    "{case}"
                );
            }
        }
    }

    #[tokio::test]
    async fn bounded_secret_checks_deadline_before_polling_host_call() {
        let polled = Cell::new(false);
        let clock = MonotonicClock::default();
        let error = secret_store::bounded_secret_read(
            async {
                polled.set(true);
                Ok(None)
            },
            &clock,
            Deadline::after(Duration::ZERO),
            1,
            1,
        )
        .await
        .expect_err("expired deadline must fail");

        assert!(matches!(error, SecretError::DeadlineExceeded));
        assert!(!polled.get(), "expired reads must not poll the host call");
    }

    #[tokio::test]
    async fn bounded_secret_deadline_overrides_late_host_result() {
        for (case, outcome) in [
            ("provider success", Ok(None)),
            ("provider error", Err(SecretError::Unavailable)),
        ] {
            let start = MonotonicInstant::now();
            let terminal = start.checked_add(Duration::from_secs(1)).expect(case);
            let now = Arc::new(Mutex::new(start));
            let clock_now = Arc::clone(&now);
            let clock = MonotonicClock::new(move || *clock_now.lock().expect("clock lock"));
            let result = secret_store::bounded_secret_read(
                async {
                    *now.lock().expect(case) = terminal;
                    outcome
                },
                &clock,
                Deadline::at_instant(terminal),
                1,
                1,
            )
            .await;
            assert!(
                matches!(result.expect_err(case), SecretError::DeadlineExceeded),
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn bounded_secret_read_uses_injected_clock() {
        let process_now = MonotonicInstant::now();
        let injected_now = process_now
            .checked_sub(Duration::from_mins(1))
            .expect("injected instant");
        let clock = MonotonicClock::new(move || injected_now);
        let deadline = Deadline::at_instant(
            injected_now
                .checked_add(Duration::from_secs(1))
                .expect("deadline instant"),
        );

        let result = secret_store::bounded_secret_read(
            async { Ok(Some(Bytes::from_static(b"value"))) },
            &clock,
            deadline,
            5,
            5,
        )
        .await
        .expect("the application clock is still before its deadline");

        assert_eq!(result.value, Some(Bytes::from_static(b"value")));
    }
}
