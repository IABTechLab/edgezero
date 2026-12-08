//! Naming rule that maps an Axum secret key to its environment variable.
//!
//! Compiled under both the `axum` and `cli` features so the runtime
//! `EnvSecretStore` and the CLI's typed-secret validation share one rule.

const PREFIX: &str = "EDGEZERO__SECRETS__";

/// Environment variable that holds Axum secret `key`.
///
/// The variable is `EDGEZERO__SECRETS__` followed by `key` in ASCII
/// uppercase. Axum's environment-backed secret store shares one namespace,
/// so the store name is not part of the variable.
///
/// # Errors
/// Returns a message naming `key` when it is empty or contains anything
/// other than ASCII letters, digits, and `_`.
#[inline]
pub fn secret_env_var(key: &str) -> Result<String, String> {
    let valid = !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !valid {
        return Err(format!(
            "secret key {key:?} cannot name an Axum environment variable; use one or more ASCII letters, digits, or `_`"
        ));
    }
    Ok(format!("{PREFIX}{}", key.to_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_key_maps_to_prefixed_uppercase_variable() {
        for (key, env) in [
            ("demo_api_token", "EDGEZERO__SECRETS__DEMO_API_TOKEN"),
            ("Api_Key", "EDGEZERO__SECRETS__API_KEY"),
            ("_key_2", "EDGEZERO__SECRETS___KEY_2"),
            ("123", "EDGEZERO__SECRETS__123"),
        ] {
            assert_eq!(secret_env_var(key).expect(key), env, "{key}");
        }
    }

    #[test]
    fn empty_and_non_ascii_identifier_keys_are_rejected() {
        let empty = secret_env_var("").expect_err("empty key");
        assert!(empty.contains("\"\""), "empty key: {empty}");
        for key in ["api-token", "api.token", "api token", "cl\u{e9}"] {
            let err = secret_env_var(key).expect_err(key);
            assert!(err.contains(key), "{key}: {err}");
            assert!(
                err.contains("ASCII letters, digits, or \u{60}_\u{60}"),
                "{key}: {err}"
            );
        }
    }
}
