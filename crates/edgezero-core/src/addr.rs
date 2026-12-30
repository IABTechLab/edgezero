//! Shared bind-address resolution for `EdgeZero` dev servers.
//!
//! Centralises the precedence logic (env vars > config > defaults) so that
//! both the Axum adapter and the CLI dev server produce consistent results.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Default bind host: localhost (`127.0.0.1`).
pub const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// Default bind port (`8787`).
pub const DEFAULT_PORT: u16 = 8787;

/// A resolved bind address plus any warnings emitted while falling back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindAddrResolution {
    pub addr: SocketAddr,
    pub warnings: Vec<String>,
}

/// Resolve a bind address from optional environment and config values.
///
/// Precedence (highest wins):
/// 1. `env_host` / `env_port` (typically `EDGEZERO__ADAPTER__HOST` / `EDGEZERO__ADAPTER__PORT`)
/// 2. `config_host` / `config_port` (from manifest or adapter config)
/// 3. Defaults: `127.0.0.1:8787`
///
/// Invalid values produce warnings and fall back to the next precedence level.
#[inline]
#[must_use]
pub fn resolve_bind_addr(
    env_host: Option<&str>,
    env_port: Option<&str>,
    config_host: Option<&str>,
    config_port: Option<u16>,
) -> BindAddrResolution {
    let mut warnings = Vec::new();
    let host = resolve_host(env_host, config_host, &mut warnings);
    let port = resolve_port(env_port, config_port, &mut warnings);

    BindAddrResolution {
        addr: SocketAddr::from((host, port)),
        warnings,
    }
}

fn resolve_host(
    env_host: Option<&str>,
    config_host: Option<&str>,
    warnings: &mut Vec<String>,
) -> IpAddr {
    if let Some(value) = env_host {
        match value.parse() {
            Ok(host) => return host,
            Err(_) => warnings.push(format!(
                "EDGEZERO__ADAPTER__HOST={value:?} is not a valid IP address (hostnames like \"localhost\" are not supported); falling back"
            )),
        }
    }

    if let Some(value) = config_host {
        match value.parse() {
            Ok(host) => return host,
            Err(_) => warnings.push(format!(
                "configured host={value:?} is not a valid IP address (hostnames like \"localhost\" are not supported); falling back"
            )),
        }
    }

    DEFAULT_HOST
}

fn resolve_port(
    env_port: Option<&str>,
    config_port: Option<u16>,
    warnings: &mut Vec<String>,
) -> u16 {
    if let Some(value) = env_port {
        match value.parse::<u16>() {
            Ok(0) => warnings.push(
                "EDGEZERO__ADAPTER__PORT=\"0\" is not supported (would bind to a random OS port); falling back"
                    .to_owned(),
            ),
            Ok(port) => return port,
            Err(_) => warnings.push(format!(
                "EDGEZERO__ADAPTER__PORT={value:?} is not a valid port number; falling back"
            )),
        }
    }

    match config_port {
        Some(0) => warnings.push(
            "configured port=0 is not supported (would bind to a random OS port); falling back"
                .to_owned(),
        ),
        Some(port) => return port,
        None => {}
    }

    DEFAULT_PORT
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_bind_address_with_precedence_and_fallback() {
        let no_warnings: &[&[&str]] = &[];
        let cases = [
            (
                "defaults",
                (None, None, None, None),
                "127.0.0.1:8787",
                no_warnings,
            ),
            (
                "config",
                (None, None, Some("0.0.0.0"), Some(3000)),
                "0.0.0.0:3000",
                &[],
            ),
            (
                "env",
                (Some("0.0.0.0"), Some("4000"), Some("127.0.0.1"), Some(3000)),
                "0.0.0.0:4000",
                &[],
            ),
            (
                "env host only",
                (Some("0.0.0.0"), None, None, Some(5000)),
                "0.0.0.0:5000",
                &[],
            ),
            (
                "env port only",
                (None, Some("9000"), Some("0.0.0.0"), None),
                "0.0.0.0:9000",
                &[],
            ),
            (
                "invalid env host",
                (Some("not-an-ip"), None, Some("0.0.0.0"), None),
                "0.0.0.0:8787",
                &[&["EDGEZERO__ADAPTER__HOST", "not a valid IP address"]],
            ),
            (
                "invalid env port",
                (None, Some("abc"), None, Some(3000)),
                "127.0.0.1:3000",
                &[&["EDGEZERO__ADAPTER__PORT", "not a valid port number"]],
            ),
            (
                "invalid config host",
                (None, None, Some("not-an-ip"), None),
                "127.0.0.1:8787",
                &[&["configured host"]],
            ),
            (
                "zero env port",
                (None, Some("0"), None, Some(3000)),
                "127.0.0.1:3000",
                &[&["port); falling back"]],
            ),
            (
                "zero config port",
                (None, None, None, Some(0)),
                "127.0.0.1:8787",
                &[&["configured port=0"]],
            ),
            (
                "invalid env and config ports",
                (None, Some("abc"), None, Some(0)),
                "127.0.0.1:8787",
                &[&["EDGEZERO__ADAPTER__PORT"], &["configured port=0"]],
            ),
            (
                "IPv6 env host",
                (Some("::1"), None, None, None),
                "[::1]:8787",
                &[],
            ),
            (
                "IPv6 config host",
                (None, None, Some("::"), Some(3000)),
                "[::]:3000",
                &[],
            ),
        ];
        for (case, (env_host, env_port, config_host, config_port), addr, warnings) in cases {
            let resolution = resolve_bind_addr(env_host, env_port, config_host, config_port);
            assert_eq!(resolution.addr.to_string(), addr, "{case}: address");
            assert_eq!(
                resolution.warnings.len(),
                warnings.len(),
                "{case}: warning count"
            );
            for (warning, fragments) in resolution.warnings.iter().zip(warnings) {
                for &fragment in *fragments {
                    assert!(
                        warning.contains(fragment),
                        "{case}: {warning:?} lacks {fragment:?}"
                    );
                }
            }
        }
    }
}
