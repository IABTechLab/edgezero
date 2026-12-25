//! Pure paging logic for [`crate::SpinKvStore::list_keys_page`].
//!
//! Spin's `key_value::Store::get_keys()` returns **all** keys in the store
//! with no prefix, cursor, or limit support. The Spin adapter materialises
//! the full key list and pages it client-side here.
//!
//! Splitting this out from the wasm-only `SpinKvStore` lets the paging
//! invariants (prefix filtering, sort order, cursor advance, `max_list_keys`
//! cap) be unit-tested on the host without a Spin runtime.

use edgezero_core::key_value_store::{KvError, KvPage};

// The wasm32 `SpinKvStore` is the only production consumer; host builds only
// compile this module for its tests.
#[cfg_attr(
    not(any(test, all(feature = "spin", target_arch = "wasm32"))),
    expect(
        dead_code,
        reason = "wasm32-only consumer; host build compiles for tests"
    )
)]
/// Slice the result of `Store::get_keys()` into a single [`KvPage`].
///
/// - Filters by `prefix`; an empty prefix matches every key.
/// - Sorts matched keys lexicographically before paging.
/// - Returns [`KvError::LimitExceeded`] when the matched-key count exceeds
///   `max_list_keys`. `max_list_keys = 0` disables the cap.
/// - `cursor` is the last key of the previous page; only keys strictly greater
///   than it are emitted. The cursor is opaque to callers (the
///   [`crate::SpinKvStore`] wraps it in [`edgezero_core::key_value_store`]'s
///   prefix-stamped envelope at the trait boundary).
/// - The returned [`KvPage::cursor`] is the last key on this page when more
///   matches remain, `None` otherwise.
pub(crate) fn paginate_keys(
    all_keys: Vec<String>,
    prefix: &str,
    cursor: Option<&str>,
    limit: usize,
    max_list_keys: usize,
) -> Result<KvPage, KvError> {
    let mut matched: Vec<String> = if prefix.is_empty() {
        all_keys
    } else {
        all_keys
            .into_iter()
            .filter(|key| key.starts_with(prefix))
            .collect()
    };

    if max_list_keys > 0 && matched.len() > max_list_keys {
        return Err(KvError::LimitExceeded {
            message: format!(
                "{} keys match prefix {prefix:?}, exceeding max_list_keys={max_list_keys}",
                matched.len()
            ),
        });
    }

    matched.sort();

    let start_idx = match cursor {
        Some(after) => matched.partition_point(|key| key.as_str() <= after),
        None => 0,
    };
    let page_end = start_idx.saturating_add(limit).min(matched.len());
    let keys: Vec<String> = matched.get(start_idx..page_end).unwrap_or(&[]).to_vec();

    let has_more = page_end < matched.len();
    let next_cursor = if has_more { keys.last().cloned() } else { None };

    Ok(KvPage {
        keys,
        cursor: next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn paginates_sorted_matching_keys() {
        for (case, input, prefix, cursor, limit, cap, expected, next) in [
            (
                "empty prefix",
                &["b", "a", "c"][..],
                "",
                None,
                10,
                100,
                &["a", "b", "c"][..],
                None,
            ),
            (
                "prefix filter",
                &["user:42", "post:1", "user:1"][..],
                "user:",
                None,
                10,
                100,
                &["user:1", "user:42"][..],
                None,
            ),
            (
                "first page",
                &["a", "b", "c", "d"][..],
                "",
                None,
                2,
                100,
                &["a", "b"][..],
                Some("b"),
            ),
            (
                "resumed page",
                &["a", "b", "c", "d"][..],
                "",
                Some("b"),
                2,
                100,
                &["c", "d"][..],
                None,
            ),
            (
                "last page below limit",
                &["a", "b"][..],
                "",
                None,
                10,
                100,
                &["a", "b"][..],
                None,
            ),
            (
                "zero disables cap",
                &["a", "b", "c"][..],
                "",
                None,
                10,
                0,
                &["a", "b", "c"][..],
                None,
            ),
            (
                "cap counts only matching keys",
                &["user:1", "post:1", "post:2"][..],
                "post:",
                None,
                10,
                2,
                &["post:1", "post:2"][..],
                None,
            ),
            (
                "cursor beyond end",
                &["a", "b"][..],
                "",
                Some("zzz"),
                10,
                100,
                &[][..],
                None,
            ),
        ] {
            let page = paginate_keys(keys(input), prefix, cursor, limit, cap).expect(case);
            assert_eq!(page.keys, expected, "{case}: keys");
            assert_eq!(page.cursor.as_deref(), next, "{case}: cursor");
        }
    }

    #[test]
    fn cap_exceeded_returns_limit_exceeded() {
        for (case, input, prefix, count) in [
            ("all keys", &["a", "b", "c", "d"][..], "", "4 keys"),
            (
                "matching keys",
                &["user:1", "user:2", "user:3", "post:99"][..],
                "user:",
                "3 keys",
            ),
        ] {
            let err = paginate_keys(keys(input), prefix, None, 10, 2).expect_err(case);
            let KvError::LimitExceeded { message } = err else {
                panic!("{case}: {err:?}");
            };
            assert!(message.contains("max_list_keys=2"), "{case}: {message}");
            assert!(message.contains(count), "{case}: {message}");
        }
    }
}
