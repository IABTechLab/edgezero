use std::collections::HashMap;

use serde::de::{self, DeserializeOwned};
use serde_urlencoded::de::Error as UrlencodedError;

/// Normalised view of path parameters captured by the router.
#[derive(Clone, Debug, Default)]
pub struct PathParams {
    inner: HashMap<String, String>,
}

impl PathParams {
    /// Deserializes the parameters as URL-encoded form fields, so boolean, floating-point and
    /// integer fields of up to 64 bits parse from their textual values. `i128`, `u128` and
    /// numbers inside `#[serde(flatten)]` are not supported. Strings come out exactly as captured.
    ///
    /// `T` must be a struct with named fields or a map. An [`Option`], tuple struct or externally
    /// tagged enum around one is rejected.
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
    fn path_params_support_lookup_and_typed_deserialization() {
        #[derive(Debug, Deserialize, PartialEq)]
        struct NumericParams {
            id: u32,
        }

        for (id, number) in [
            ("42", Some(42)),
            ("7", Some(7)),
            ("not-a-number", None),
            ("a%2Fb/c+d&e=f g", None),
        ] {
            let params = params(&[("id", id)]);
            assert_eq!(params.get("id"), Some(id), "{id}: existing parameter");
            assert_eq!(params.get("missing"), None, "{id}: absent parameter");
            let value: StringParams = params
                .deserialize()
                .unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_eq!(
                value,
                StringParams { id: id.into() },
                "{id}: string parameter"
            );
            assert_eq!(
                params.deserialize::<NumericParams>().ok(),
                number.map(|expected| NumericParams { id: expected }),
                "{id}: numeric parameter"
            );
        }
    }
}
