use std::collections::HashMap;

use serde::de::{self, DeserializeOwned};
use serde_urlencoded::de::Error as UrlencodedError;

/// Normalised view of path parameters captured by the router.
#[derive(Clone, Debug, Default)]
pub struct PathParams {
    inner: HashMap<String, String>,
}

impl PathParams {
    /// Deserializes the parameters as URL-encoded form fields, so numeric and boolean
    /// fields parse from their textual values. Values come out exactly as captured.
    ///
    /// # Errors
    /// Returns [`serde_urlencoded::de::Error`] if the path parameters cannot be deserialized
    /// into `T`.
    #[inline]
    pub fn deserialize<T>(&self) -> Result<T, UrlencodedError>
    where
        T: DeserializeOwned,
    {
        let encoded = serde_urlencoded::to_string(&self.inner).map_err(de::Error::custom)?;
        serde_urlencoded::from_str(&encoded)
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.inner.get(key).map(String::as_str)
    }

    #[must_use]
    #[inline]
    pub fn new(inner: HashMap<String, String>) -> Self {
        Self { inner }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct StringParams {
        id: String,
    }

    fn params(map: &[(&str, &str)]) -> PathParams {
        let inner = map
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        PathParams::new(inner)
    }

    #[test]
    fn deserialize_converts_to_target_type() {
        let params = params(&[("id", "42")]);
        let parsed: StringParams = params.deserialize().expect("params");
        assert_eq!(parsed, StringParams { id: "42".into() });
    }

    #[test]
    fn deserialize_parses_numeric_fields() {
        #[derive(Debug, Deserialize, PartialEq)]
        struct NumericParams {
            id: u64,
            post_id: u64,
        }

        let params = params(&[("id", "42"), ("post_id", "7")]);
        let parsed: NumericParams = params.deserialize().expect("numeric params");
        assert_eq!(parsed, NumericParams { id: 42, post_id: 7 });
    }

    #[test]
    fn deserialize_preserves_values_verbatim() {
        let raw = "a%2Fb/c+d&e=f g";
        let params = params(&[("id", raw)]);
        let parsed: StringParams = params.deserialize().expect("params");
        assert_eq!(parsed, StringParams { id: raw.into() });
    }

    #[test]
    fn deserialize_propagates_errors() {
        #[expect(dead_code, reason = "field exercised only via Deserialize")]
        #[derive(Debug, Deserialize)]
        struct NumericParams {
            id: u32,
        }

        let params = params(&[("id", "not-a-number")]);
        params
            .deserialize::<NumericParams>()
            .expect_err("`id` is not a number");
    }

    #[test]
    fn get_returns_expected_value() {
        let params = params(&[("id", "7")]);
        assert_eq!(params.get("id"), Some("7"));
        assert_eq!(params.get("missing"), None);
    }
}
