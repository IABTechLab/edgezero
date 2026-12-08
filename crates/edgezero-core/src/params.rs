use std::collections::HashMap;

use serde::de::DeserializeOwned;

/// Normalised view of path parameters captured by the router.
#[derive(Clone, Debug, Default)]
pub struct PathParams {
    inner: HashMap<String, String>,
}

impl PathParams {
    /// # Errors
    /// Returns [`serde_json::Error`] if the path parameters cannot be deserialized into `T`.
    #[inline]
    pub fn deserialize<T>(&self) -> Result<T, serde_json::Error>
    where
        T: DeserializeOwned,
    {
        let value = serde_json::to_value(&self.inner)?;
        serde_json::from_value(value)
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
    fn path_params_support_lookup_and_typed_deserialization() {
        #[expect(dead_code, reason = "field exercised only via Deserialize")]
        #[derive(Debug, Deserialize)]
        struct NumericParams {
            id: u32,
        }

        for id in ["42", "7", "not-a-number"] {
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
            assert!(
                params.deserialize::<NumericParams>().is_err(),
                "{id}: a string parameter does not deserialize as a number",
            );
        }
    }
}
