//! `#[serde(alias = "...")]` on a `#[app_config(nested)]` field must
//! error — the secret walk descends by the Rust field name only, so a
//! child stored under the alias would leave its secrets unresolved.

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Child {
    #[secret]
    api_key: String,
}

#[derive(serde::Deserialize, validator::Validate, edgezero_core::AppConfig)]
struct Config {
    #[serde(alias = "old_child")]
    #[app_config(nested)]
    child: Child,
}

fn main() {}
